//! Reads Go.

use std::borrow::Cow;

use tree_sitter::Node;

use super::{Field, Kind, Link, Reader, Receiver, Source, Taken, TypeName};

/// What ends the life of a variable.
const SCOPES: [&str; 12] = [
    "block",
    "if_statement",
    "for_statement",
    "expression_switch_statement",
    "type_switch_statement",
    "expression_case",
    "type_case",
    "default_case",
    "communication_case",
    "func_literal",
    "function_declaration",
    "method_declaration",
];

impl<'a> Reader<'a> {
    pub(super) fn enter_go(&mut self, node: Node<'_>, above: &[Node<'_>]) -> bool {
        match node.kind() {
            "import_declaration" => {
                self.go_imports(node);
                return false;
            }
            "function_declaration" => {
                self.open(node, node, Kind::Function, Vec::new());
                self.go_result(node);
            }
            "method_declaration" => {
                let receiver = node.child_by_field_name("receiver");
                let receiver = receiver.and_then(|list| list.named_child(0));
                let owner = receiver.and_then(|own| self.go_type(own.child_by_field_name("type")?));
                match owner {
                    Some(owner) => {
                        self.open_owned(node, owner);
                        self.open(node, node, Kind::Function, Vec::new());
                        self.go_result(node);
                    }
                    None => self.open_unnamed(node),
                }
            }
            "type_spec" | "type_alias" => self.go_type_spec(node),
            "method_elem" => {
                self.open(node, node, Kind::Function, Vec::new());
                self.go_result(node);
            }
            "func_literal" => self.open_unnamed(node),
            "const_spec" | "var_spec" => self.go_values(node, above),
            "parameter_declaration"
            | "variadic_parameter_declaration"
            | "type_parameter_declaration" => {
                let kind = node.child_by_field_name("type");
                let kind = kind.filter(|_| node.kind() == "parameter_declaration");
                let source = kind.and_then(|kind| self.go_type(kind));
                let source = source.map_or(Source::Unknown, Source::Type);
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    self.declare(name, source, node, above, &SCOPES[9..]);
                }
            }
            "short_var_declaration" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                self.go_variables(node, left, right, above);
            }
            "range_clause" | "receive_statement" => {
                self.go_variables(node, node.child_by_field_name("left"), None, above);
            }
            "type_switch_statement" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    let mut cursor = alias.walk();
                    for name in alias.named_children(&mut cursor) {
                        self.declare(name, Source::Unknown, alias, &[node], &SCOPES);
                    }
                }
            }
            "identifier" | "type_identifier" | "field_identifier" => self.go_mention(node, above),
            _ => {}
        }
        true
    }

    fn go_imports(&mut self, node: Node<'_>) {
        let mut waiting = vec![node];
        while let Some(part) = waiting.pop() {
            if part.kind() != "import_spec" {
                let mut cursor = part.walk();
                waiting.extend(part.named_children(&mut cursor));
                continue;
            }
            let Some(path) = part.child_by_field_name("path") else {
                continue;
            };
            let path = self.unquoted(path);
            let name = part.child_by_field_name("name");
            let name = name.map_or_else(|| package_name(path), |name| self.text(name));
            let is_all = name == ".";
            self.outline.links.push(Link {
                module: Some(Cow::Borrowed(path)),
                taken: if is_all { Taken::All } else { Taken::Module },
                local: (!is_all && name != "_").then_some(name),
                exported: None,
                line: part.start_position().row,
            });
        }
    }

    fn go_result(&mut self, node: Node<'_>) {
        let result = node.child_by_field_name("result");
        // Of several results the first one matters, the others are errors and flags.
        let result = result.and_then(|result| match result.kind() {
            "parameter_list" => result.named_child(0)?.child_by_field_name("type"),
            _ => Some(result),
        });
        let result = result.and_then(|result| self.go_type(result));
        if let Some(own) = self.opened(node) {
            own.result = result;
        }
    }

    fn go_type_spec(&mut self, node: Node<'_>) {
        self.open(node, node, Kind::Class, Vec::new());
        let Some(name) = self.opened(node).map(|own| own.name) else {
            return;
        };
        let content = node.child_by_field_name("type");
        let list = content
            .filter(|content| content.kind() == "struct_type")
            .and_then(|content| content.named_child(0));
        let Some(list) = list else { return };
        let mut parents = Vec::new();
        let mut cursor = list.walk();
        for field in list.named_children(&mut cursor) {
            let kind = field.child_by_field_name("type");
            let Some(kind) = kind.and_then(|kind| self.go_type(kind)) else {
                continue;
            };
            let mut cursor = field.walk();
            let mut names = field.children_by_field_name("name", &mut cursor).peekable();
            if names.peek().is_none() {
                parents.push(kind);
                self.go_field(name, kind.name, kind);
            }
            for own in names {
                self.go_field(name, self.text(own), kind);
            }
        }
        if let Some(own) = self.opened(node) {
            own.parents = parents;
        }
    }

    fn go_field(&mut self, owner: &'a str, name: &'a str, kind: TypeName<'a>) {
        self.outline.fields.push(Field { owner, name, kind });
    }

    fn go_values(&mut self, node: Node<'_>, above: &[Node<'_>]) {
        let mut cursor = node.walk();
        let names: Vec<Node<'_>> = node.children_by_field_name("name", &mut cursor).collect();
        if self.frames.is_empty() {
            let outer = |name| (self.text(name), name.start_byte());
            let outer: Vec<_> = names.into_iter().map(outer).collect();
            for (name, at) in outer {
                self.labels.insert(at);
                // The others of one declaration stand on the same lines.
                self.frames.clear();
                self.open_named(node, node, name, Kind::Value, Vec::new());
            }
            return;
        }
        let kind = node.child_by_field_name("type");
        let source = match kind {
            Some(kind) => self.go_type(kind).map_or(Source::Unknown, Source::Type),
            None => {
                let values = node.child_by_field_name("value");
                let value = values.and_then(|values| values.named_child(0));
                value.map_or(Source::Unknown, |value| self.go_source(value))
            }
        };
        for (index, name) in names.into_iter().enumerate() {
            let is_known = index == 0 || kind.is_some();
            let source = if is_known { source } else { Source::Unknown };
            self.declare(name, source, node, above, &SCOPES);
        }
    }

    fn go_variables(
        &mut self,
        node: Node<'_>,
        left: Option<Node<'_>>,
        right: Option<Node<'_>>,
        above: &[Node<'_>],
    ) {
        let Some(left) = left else { return };
        let mut cursor = left.walk();
        let names: Vec<Node<'_>> = left.named_children(&mut cursor).collect();
        let mut values: Vec<Node<'_>> = Vec::new();
        if let Some(right) = right {
            let mut cursor = right.walk();
            values.extend(right.named_children(&mut cursor));
        }
        for (index, name) in names.into_iter().enumerate() {
            if name.kind() == "identifier" {
                let value = values.get(index).copied();
                let source = value.map_or(Source::Unknown, |value| self.go_source(value));
                self.declare(name, source, node, above, &SCOPES);
            }
        }
    }

    fn go_type(&self, node: Node<'_>) -> Option<TypeName<'a>> {
        let mut node = node;
        loop {
            node = match node.kind() {
                "type_identifier" => {
                    return Some(TypeName {
                        module: None,
                        name: self.text(node),
                    });
                }
                "qualified_type" => {
                    return Some(TypeName {
                        module: Some(self.text(node.child_by_field_name("package")?)),
                        name: self.text(node.child_by_field_name("name")?),
                    });
                }
                "pointer_type" | "parenthesized_type" => node.named_child(0)?,
                "generic_type" => node.child_by_field_name("type")?,
                _ => return None,
            };
        }
    }

    fn go_source(&self, value: Node<'_>) -> Source<'a> {
        let known = match value.kind() {
            "unary_expression" if self.text(value).starts_with('&') => {
                let operand = value.child_by_field_name("operand");
                let operand = operand.filter(|own| own.kind() == "composite_literal");
                operand.and_then(|own| own.child_by_field_name("type"))
            }
            "composite_literal" | "type_assertion_expression" => value.child_by_field_name("type"),
            "call_expression" => {
                let Some(function) = value.child_by_field_name("function") else {
                    return Source::Unknown;
                };
                let (receiver, name) = match function.kind() {
                    "identifier" => (Receiver::Nothing, Some(function)),
                    "selector_expression" => (
                        self.go_receiver(function),
                        function.child_by_field_name("field"),
                    ),
                    _ => return Source::Unknown,
                };
                return name.map_or(Source::Unknown, |name| Source::Call {
                    receiver,
                    name: self.text(name),
                    is_tried: false,
                });
            }
            _ => None,
        };
        let known = known.and_then(|kind| self.go_type(kind));
        known.map_or(Source::Unknown, Source::Type)
    }

    /// What stands before the last dot of a selector.
    fn go_receiver(&self, selector: Node<'_>) -> Receiver<'a> {
        let Some(operand) = selector.child_by_field_name("operand") else {
            return Receiver::Unknown;
        };
        match operand.kind() {
            "identifier" => Receiver::Named(self.text(operand)),
            "selector_expression" => {
                let first = operand.child_by_field_name("operand");
                let first = first.filter(|first| first.kind() == "identifier");
                match (first, operand.child_by_field_name("field")) {
                    (Some(first), Some(field)) => {
                        Receiver::Member(self.text(first), self.text(field))
                    }
                    _ => Receiver::Unknown,
                }
            }
            _ => Receiver::Unknown,
        }
    }

    fn go_mention(&mut self, node: Node<'_>, above: &[Node<'_>]) {
        let Some(parent) = above.last() else { return };
        let is_type = node.kind() == "type_identifier";
        let receiver = match parent.kind() {
            "selector_expression" if node.kind() == "field_identifier" => self.go_receiver(*parent),
            "qualified_type" => {
                let package = parent.child_by_field_name("package");
                package.map_or(Receiver::Unknown, |own| Receiver::Named(self.text(own)))
            }
            // The name of a field in `Cart{total: 1}`.
            "literal_element" => {
                let around = above.iter().rev().nth(1);
                let key = around.filter(|around| around.kind() == "keyed_element");
                if key.is_some_and(|around| around.child(0).as_ref() == Some(parent)) {
                    return;
                }
                Receiver::Nothing
            }
            "function_declaration" | "type_spec" | "type_alias"
                if parent.child_by_field_name("name") == Some(node) =>
            {
                return;
            }
            _ if node.kind() == "field_identifier" => return,
            _ => Receiver::Nothing,
        };
        let mut around = above.iter().rev().take(2);
        let is_made = around.any(|own| own.kind() == "composite_literal");
        self.note(node, receiver, is_type && !is_made);
    }
}

/// The name that a package most likely has, which is not in its path.
fn package_name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let is_version = last
        .strip_prefix('v')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|own| own.is_ascii_digit()));
    match parts.next() {
        Some(before) if is_version => before,
        _ => last,
    }
}

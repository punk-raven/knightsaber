//! Reads Java.

use std::borrow::Cow;

use tree_sitter::Node;

use super::{Field, Kind, Link, Reader, Receiver, Source, Taken, TypeName};

/// What ends the life of a variable.
const SCOPES: [&str; 11] = [
    "block",
    "constructor_body",
    "switch_block_statement_group",
    "switch_rule",
    "for_statement",
    "enhanced_for_statement",
    "catch_clause",
    "try_with_resources_statement",
    "lambda_expression",
    "constructor_declaration",
    "method_declaration",
];

impl<'a> Reader<'a> {
    pub(super) fn enter_java(&mut self, node: Node<'_>, above: &[Node<'_>]) -> bool {
        match node.kind() {
            "package_declaration" => return false,
            "import_declaration" => {
                self.java_import(node);
                return false;
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration" => self.java_class(node),
            // Its methods belong to a class without a name.
            "object_creation_expression" | "enum_constant" => {
                let mut cursor = node.walk();
                let mut parts = node.named_children(&mut cursor);
                if parts.any(|own| own.kind() == "class_body") {
                    self.open_unnamed(node);
                }
            }
            "method_declaration" => {
                self.open(node, node, Kind::Function, Vec::new());
                let result = node.child_by_field_name("type");
                let result = result.and_then(|result| self.java_type(result));
                if let Some(own) = self.opened(node) {
                    own.result = result;
                }
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                self.open_named(node, node, "constructor", Kind::Function, Vec::new());
                if let Some(name) = node.child_by_field_name("name") {
                    self.labels.insert(name.start_byte());
                }
            }
            "field_declaration" => self.java_fields(node),
            "local_variable_declaration" => {
                let mut cursor = node.walk();
                for own in node.children_by_field_name("declarator", &mut cursor) {
                    let source = self.java_variable(node, own.child_by_field_name("value"));
                    if let Some(name) = own.child_by_field_name("name") {
                        self.declare(name, source, own, above, &SCOPES);
                    }
                }
            }
            "formal_parameter" | "resource" => {
                let source = self.java_variable(node, node.child_by_field_name("value"));
                if let Some(name) = node.child_by_field_name("name") {
                    self.declare(name, source, node, above, &SCOPES);
                }
            }
            "enhanced_for_statement" => {
                let source = self.java_variable(node, None);
                if let Some(name) = node.child_by_field_name("name") {
                    self.declare(name, source, name, &[node], &SCOPES);
                }
            }
            "spread_parameter" | "catch_formal_parameter" | "type_pattern" => {
                self.java_unknown(node, node, above);
            }
            "instanceof_expression" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let kind = node.child_by_field_name("right");
                    let kind = kind.and_then(|kind| self.java_type(kind));
                    let source = kind.map_or(Source::Unknown, Source::Type);
                    self.declare(name, source, node, above, &SCOPES);
                }
            }
            "record_pattern_component" => self.java_unknown(node, node, above),
            "lambda_expression" => {
                if let Some(list) = node.child_by_field_name("parameters")
                    && list.kind() != "formal_parameters"
                {
                    self.java_unknown(list, list, &[node]);
                }
            }
            "type_parameter" => {
                if let Some(around) = above.iter().rev().nth(1).copied() {
                    let mut cursor = node.walk();
                    let mut parts = node.named_children(&mut cursor);
                    if let Some(name) = parts.find(|own| own.kind() == "type_identifier") {
                        self.declare(name, Source::Unknown, node, &[around], &[around.kind()]);
                    }
                }
            }
            "identifier" | "type_identifier" => self.java_mention(node, above),
            _ => {}
        }
        true
    }

    fn java_import(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let (mut path, mut is_static, mut is_all) = (None, false, false);
        for part in node.children(&mut cursor) {
            match part.kind() {
                "static" => is_static = true,
                "asterisk" => is_all = true,
                "scoped_identifier" | "identifier" => path = Some(self.text(part)),
                _ => {}
            }
        }
        let Some(path) = path else { return };
        let link = |module, taken, local| Link {
            module: Some(Cow::Borrowed(module)),
            taken,
            local,
            exported: None,
            line: node.start_position().row,
        };
        if is_all {
            // The members of a class are no types of a package.
            if !is_static {
                self.outline.links.push(link(path, Taken::All, None));
            }
        } else if let Some((module, name)) = path.rsplit_once('.') {
            let taken = Taken::Name(name);
            self.outline.links.push(link(module, taken, Some(name)));
        }
    }

    fn java_class(&mut self, node: Node<'_>) {
        let mut names = Vec::new();
        let mut cursor = node.walk();
        let lists = node.named_children(&mut cursor).filter(|own| {
            matches!(
                own.kind(),
                "superclass" | "super_interfaces" | "extends_interfaces"
            )
        });
        for list in lists {
            let mut cursor = list.walk();
            for own in list.named_children(&mut cursor) {
                if own.kind() == "type_list" {
                    let mut cursor = own.walk();
                    let all = own.named_children(&mut cursor);
                    names.extend(all.filter_map(|own| self.java_type(own)));
                } else {
                    names.extend(self.java_type(own));
                }
            }
        }
        self.open(node, node, Kind::Class, Vec::new());
        let Some(own) = self.opened(node) else { return };
        own.parents = names;
        let owner = own.name;
        // The parts of a record stand where a method has its parameters.
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut cursor = list.walk();
            for part in list.named_children(&mut cursor) {
                let kind = part.child_by_field_name("type");
                let kind = kind.and_then(|kind| self.java_type(kind));
                if let (Some(name), Some(kind)) = (part.child_by_field_name("name"), kind) {
                    let name = self.text(name);
                    self.outline.fields.push(Field { owner, name, kind });
                }
            }
        }
    }

    fn java_fields(&mut self, node: Node<'_>) {
        let class = self.frames.last().and_then(|frame| frame.definition);
        let class = class.map(|at| &self.outline.definitions[at]);
        let owner = class.filter(|own| own.kind == Kind::Class);
        let owner = owner.map(|own| own.name);
        let kind = node.child_by_field_name("type");
        let kind = kind.and_then(|kind| self.java_type(kind));
        let mut cursor = node.walk();
        for own in node.children_by_field_name("declarator", &mut cursor) {
            let Some(name) = own.child_by_field_name("name") else {
                continue;
            };
            self.labels.insert(name.start_byte());
            if let (Some(owner), Some(kind)) = (owner, kind) {
                let name = self.text(name);
                self.outline.fields.push(Field { owner, name, kind });
            }
        }
    }

    /// What a declaration says about its variable.
    fn java_variable(&self, node: Node<'_>, value: Option<Node<'_>>) -> Source<'a> {
        let kind = node.child_by_field_name("type");
        let Some(kind) = kind.and_then(|kind| self.java_type(kind)) else {
            return Source::Unknown;
        };
        if kind.name != "var" {
            return Source::Type(kind);
        }
        let Some(value) = value else {
            return Source::Unknown;
        };
        match value.kind() {
            "object_creation_expression" | "cast_expression" => {
                let kind = value.child_by_field_name("type");
                let kind = kind.and_then(|kind| self.java_type(kind));
                kind.map_or(Source::Unknown, Source::Type)
            }
            "method_invocation" => {
                let name = value.child_by_field_name("name");
                name.map_or(Source::Unknown, |name| Source::Call {
                    receiver: self.java_receiver(value.child_by_field_name("object")),
                    name: self.text(name),
                    is_tried: false,
                })
            }
            _ => Source::Unknown,
        }
    }

    /// Declares every name inside of `node`.
    fn java_unknown(&mut self, node: Node<'_>, declaration: Node<'_>, above: &[Node<'_>]) {
        if node.kind() == "identifier" {
            self.declare(node, Source::Unknown, declaration, above, &SCOPES);
            return;
        }
        let mut waiting = vec![node];
        while let Some(part) = waiting.pop() {
            let mut cursor = part.walk();
            for own in part.named_children(&mut cursor) {
                match own.kind() {
                    "identifier" => {
                        self.declare(own, Source::Unknown, declaration, above, &SCOPES);
                    }
                    "variable_declarator" => waiting.push(own),
                    _ => {}
                }
            }
        }
    }

    fn java_type(&self, node: Node<'_>) -> Option<TypeName<'a>> {
        let name = match node.kind() {
            "type_identifier" => node,
            "generic_type" => node
                .named_child(0)
                .filter(|own| own.kind() == "type_identifier")?,
            _ => return None,
        };
        Some(TypeName {
            module: None,
            name: self.text(name),
        })
    }

    fn java_receiver(&self, object: Option<Node<'_>>) -> Receiver<'a> {
        let Some(object) = object else {
            // Inside of a class without a name it can be one of its own methods.
            let is_hidden = self.frames.iter().any(|frame| {
                let own = frame.definition.map(|at| &self.outline.definitions[at]);
                own.is_none()
            });
            return if is_hidden {
                Receiver::Unknown
            } else {
                Receiver::Own
            };
        };
        match object.kind() {
            "this" | "super" => Receiver::Own,
            "identifier" => Receiver::Named(self.text(object)),
            "field_access" => {
                let first = object.child_by_field_name("object");
                let first = first.filter(|own| matches!(own.kind(), "this" | "identifier"));
                match (first, object.child_by_field_name("field")) {
                    (Some(first), Some(field)) => {
                        Receiver::Member(self.text(first), self.text(field))
                    }
                    _ => Receiver::Unknown,
                }
            }
            _ => Receiver::Unknown,
        }
    }

    fn java_mention(&mut self, node: Node<'_>, above: &[Node<'_>]) {
        let Some(parent) = above.last() else { return };
        let is_field = |field: &str| parent.child_by_field_name(field) == Some(node);
        let is_type = node.kind() == "type_identifier";
        let receiver = match parent.kind() {
            "method_invocation" if is_field("name") => {
                self.java_receiver(parent.child_by_field_name("object"))
            }
            "method_reference" if parent.child(0) != Some(node) => {
                self.java_receiver(parent.child(0))
            }
            "field_access" if is_field("field") => return,
            "scoped_identifier" => return,
            // Of `Cart.Line`, only the first name can be looked up.
            "scoped_type_identifier" if parent.child(0) != Some(node) => return,
            "element_value_pair" if is_field("key") => return,
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration"
            | "annotation_type_element_declaration"
            | "method_declaration"
            | "enum_constant"
                if is_field("name") =>
            {
                return;
            }
            // Only types can be named without anything before them.
            _ if is_type || self.text(node).starts_with(char::is_uppercase) => Receiver::Nothing,
            _ => return,
        };
        let is_made = parent.kind() == "object_creation_expression";
        self.note(node, receiver, is_type && !is_made);
    }
}

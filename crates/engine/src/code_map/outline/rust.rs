//! Reads Rust.

use std::borrow::Cow;

use tree_sitter::Node;

use super::{Field, Kind, Link, Reader, Receiver, Source, Taken, TypeName};

/// What ends the life of a variable.
const SCOPES: [&str; 7] = [
    "block",
    "match_arm",
    "if_expression",
    "while_expression",
    "for_expression",
    "closure_expression",
    "function_item",
];
/// Their methods are those of what they hold, except for a few that every type can have.
const HOLDERS: [&str; 3] = ["Arc", "Box", "Rc"];

impl<'a> Reader<'a> {
    pub(super) fn enter_rust(&mut self, node: Node<'_>, above: &[Node<'_>]) -> bool {
        match node.kind() {
            "attribute_item" | "inner_attribute_item" | "macro_definition" => return false,
            "use_declaration" => {
                self.rust_uses(node);
                return false;
            }
            "mod_item" => {
                // Names inside of a module within a file mean other things than around it.
                if node.child_by_field_name("body").is_none()
                    && let Some(name) = node.child_by_field_name("name")
                {
                    let name = self.text(name);
                    self.outline.links.push(Link {
                        module: Some(Cow::Owned(format!("self::{name}"))),
                        taken: Taken::Module,
                        local: Some(name),
                        exported: is_public(node).then_some(name),
                        line: node.start_position().row,
                    });
                }
                return false;
            }
            "struct_item" | "enum_item" | "union_item" | "trait_item" => {
                self.open(node, node, Kind::Class, Vec::new());
                self.rust_fields(node);
            }
            "type_item" | "const_item" | "static_item" => {
                self.open(node, node, Kind::Value, Vec::new());
            }
            "impl_item" => {
                let owner = node.child_by_field_name("type");
                let owner = owner.and_then(|own| self.rust_type(own));
                match owner.filter(|own| own.module.is_none()) {
                    Some(owner) => self.open_owned(node, owner),
                    None => self.open_unnamed(node),
                }
            }
            "function_item" | "function_signature_item" => self.rust_function(node, above),
            "closure_expression" => {
                self.open_unnamed(node);
                if let Some(list) = node.child_by_field_name("parameters") {
                    let mut cursor = list.walk();
                    for own in list.named_children(&mut cursor) {
                        if own.kind() != "parameter" {
                            self.rust_pattern(own, Source::Unknown, own, &[node]);
                        }
                    }
                }
            }
            "parameter" => {
                let kind = node.child_by_field_name("type");
                let kind = kind.and_then(|kind| self.rust_type(kind));
                let source = kind.map_or(Source::Unknown, Source::Type);
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.rust_pattern(pattern, source, node, above);
                }
            }
            "let_declaration" => {
                let source = match node.child_by_field_name("type") {
                    Some(kind) => self.rust_type(kind).map_or(Source::Unknown, Source::Type),
                    None => node
                        .child_by_field_name("value")
                        .map_or(Source::Unknown, |value| self.rust_source(value)),
                };
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.rust_pattern(pattern, source, node, above);
                }
            }
            "let_condition" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.rust_pattern(pattern, Source::Unknown, node, above);
                }
            }
            "for_expression" | "match_arm" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.rust_pattern(pattern, Source::Unknown, pattern, &[node]);
                }
            }
            "type_parameter" => {
                if let (Some(name), Some(around)) = (
                    node.child_by_field_name("name"),
                    above.iter().rev().nth(1).copied(),
                ) {
                    self.declare(name, Source::Unknown, node, &[around], &[around.kind()]);
                }
            }
            "identifier" | "type_identifier" | "field_identifier" => {
                self.rust_mention(node, above);
            }
            _ => {}
        }
        true
    }

    fn rust_function(&mut self, node: Node<'_>, above: &[Node<'_>]) {
        self.open(node, node, Kind::Function, Vec::new());
        // The function stands in the list of its `impl`.
        let block = above.iter().rev().nth(1);
        let of = block.filter(|block| block.kind() == "impl_item");
        let of = of.and_then(|block| self.rust_type(block.child_by_field_name("trait")?));
        let result = node.child_by_field_name("return_type");
        let success = result.and_then(|result| {
            let name = result.child_by_field_name("type")?;
            let is_wrapped = result.kind() == "generic_type"
                && matches!(
                    self.text(name).rsplit("::").next(),
                    Some("Result" | "Option")
                );
            let held = result.child_by_field_name("type_arguments")?;
            is_wrapped.then(|| self.rust_type(held.named_child(0)?))?
        });
        let result = result.and_then(|result| self.rust_type(result));
        if let Some(own) = self.opened(node) {
            own.parents.extend(of);
            own.result = result;
            own.success = success;
        }
    }

    fn rust_fields(&mut self, node: Node<'_>) {
        let owner = self.opened(node).map(|own| own.name);
        let list = node.child_by_field_name("body");
        let list = list.filter(|list| list.kind() == "field_declaration_list");
        let (Some(owner), Some(list)) = (owner, list) else {
            return;
        };
        let mut cursor = list.walk();
        for field in list.named_children(&mut cursor) {
            let kind = field.child_by_field_name("type");
            let kind = kind.and_then(|kind| self.rust_type(kind));
            if let (Some(name), Some(kind)) = (field.child_by_field_name("name"), kind) {
                let name = self.text(name);
                self.outline.fields.push(Field { owner, name, kind });
            }
        }
    }

    /// Notes the names that a pattern gives to what it takes apart.
    fn rust_pattern(
        &mut self,
        pattern: Node<'_>,
        source: Source<'a>,
        declaration: Node<'_>,
        above: &[Node<'_>],
    ) {
        if pattern.kind() == "identifier" {
            self.declare(pattern, source, declaration, above, &SCOPES);
            return;
        }
        let mut waiting = vec![pattern];
        while let Some(part) = waiting.pop() {
            match part.kind() {
                // A constant can stand in a pattern, and has a large first letter.
                "identifier" if self.text(part).starts_with(char::is_uppercase) => {}
                "identifier" | "shorthand_field_identifier" => {
                    self.declare(part, Source::Unknown, declaration, above, &SCOPES);
                }
                "scoped_identifier" | "scoped_type_identifier" => {}
                _ => {
                    let condition = part.child_by_field_name("condition");
                    let mut cursor = part.walk();
                    let parts = part.named_children(&mut cursor);
                    waiting.extend(parts.filter(|own| Some(*own) != condition));
                }
            }
        }
    }

    /// The type whose methods something of this type has.
    fn rust_type(&self, node: Node<'_>) -> Option<TypeName<'a>> {
        let mut node = node;
        loop {
            node = match node.kind() {
                "type_identifier" if self.text(node) == "Self" => return self.own_type(),
                "type_identifier" => {
                    return Some(TypeName {
                        module: None,
                        name: self.text(node),
                    });
                }
                "scoped_type_identifier" => {
                    return Some(TypeName {
                        module: Some(self.text(node.child_by_field_name("path")?)),
                        name: self.text(node.child_by_field_name("name")?),
                    });
                }
                "generic_type" => {
                    let name = node.child_by_field_name("type")?;
                    if HOLDERS.contains(&self.text(name)) {
                        node.child_by_field_name("type_arguments")?.named_child(0)?
                    } else {
                        name
                    }
                }
                "reference_type" | "pointer_type" => node.child_by_field_name("type")?,
                "dynamic_type" | "abstract_type" => node.child_by_field_name("trait")?,
                _ => return None,
            };
        }
    }

    /// What `Self` means here.
    fn own_type(&self) -> Option<TypeName<'a>> {
        self.frames.iter().rev().find_map(|frame| {
            let definition = frame.definition.map(|at| &self.outline.definitions[at]);
            let class = definition.filter(|own| own.kind == Kind::Class);
            frame.owner.or(class.map(|own| TypeName {
                module: None,
                name: own.name,
            }))
        })
    }

    fn rust_source(&self, value: Node<'_>) -> Source<'a> {
        let (mut value, mut was_tried) = (value, false);
        loop {
            let inner = match value.kind() {
                "try_expression" if !was_tried => {
                    was_tried = true;
                    value.named_child(0)
                }
                "await_expression" => value.named_child(0),
                "reference_expression" => value.child_by_field_name("value"),
                "struct_expression" if !was_tried => {
                    let kind = value.child_by_field_name("name");
                    let kind = kind.and_then(|kind| self.rust_type(kind));
                    return kind.map_or(Source::Unknown, Source::Type);
                }
                "call_expression" => return self.rust_call(value, was_tried),
                _ => None,
            };
            match inner {
                Some(inner) => value = inner,
                None => return Source::Unknown,
            }
        }
    }

    fn rust_call(&self, call: Node<'_>, is_tried: bool) -> Source<'a> {
        let function = call.child_by_field_name("function");
        let function = function.and_then(|own| match own.kind() {
            "generic_function" => own.child_by_field_name("function"),
            _ => Some(own),
        });
        let Some(function) = function else {
            return Source::Unknown;
        };
        let (receiver, name) = match function.kind() {
            "identifier" => (Receiver::Nothing, Some(function)),
            "scoped_identifier" => (
                self.rust_path(function),
                function.child_by_field_name("name"),
            ),
            "field_expression" => (
                self.rust_receiver(function),
                function.child_by_field_name("field"),
            ),
            _ => return Source::Unknown,
        };
        name.map_or(Source::Unknown, |name| Source::Call {
            receiver,
            name: self.text(name),
            is_tried,
        })
    }

    /// What stands before the last `::`.
    fn rust_path(&self, scoped: Node<'_>) -> Receiver<'a> {
        let path = scoped.child_by_field_name("path");
        path.map_or(Receiver::Unknown, |path| as_path(self.text(path)))
    }

    /// What stands before the last dot.
    fn rust_receiver(&self, member: Node<'_>) -> Receiver<'a> {
        let Some(value) = member.child_by_field_name("value") else {
            return Receiver::Unknown;
        };
        match value.kind() {
            "self" => Receiver::Own,
            "identifier" => Receiver::Named(self.text(value)),
            "field_expression" => {
                let first = value.child_by_field_name("value");
                let first = first.filter(|own| matches!(own.kind(), "self" | "identifier"));
                match (first, value.child_by_field_name("field")) {
                    (Some(first), Some(field)) => {
                        Receiver::Member(self.text(first), self.text(field))
                    }
                    _ => Receiver::Unknown,
                }
            }
            _ => Receiver::Unknown,
        }
    }

    fn rust_mention(&mut self, node: Node<'_>, above: &[Node<'_>]) {
        let Some(parent) = above.last() else { return };
        let around = above.iter().rev().nth(1);
        let is_name = || parent.child_by_field_name("name") == Some(node);
        let is_type = node.kind() == "type_identifier";
        let receiver = match parent.kind() {
            "scoped_identifier" | "scoped_type_identifier" if is_name() => self.rust_path(*parent),
            "field_expression" if node.kind() == "field_identifier" => {
                // A field can have the name of a method.
                let is_called = around.is_some_and(|around| {
                    matches!(around.kind(), "call_expression" | "generic_function")
                        && around.child(0).as_ref() == Some(parent)
                });
                if !is_called {
                    return;
                }
                self.rust_receiver(*parent)
            }
            // The parser does not know what a macro makes of its input.
            "token_tree" => self.rust_receiver_in_macro(node),
            // Macros have names of their own.
            "macro_invocation" => return,
            "function_item"
            | "function_signature_item"
            | "struct_item"
            | "enum_item"
            | "enum_variant"
            | "union_item"
            | "trait_item"
            | "type_item"
            | "const_item"
            | "static_item"
            | "associated_type"
            | "type_binding"
            | "const_parameter"
                if is_name() =>
            {
                return;
            }
            _ if node.kind() == "field_identifier" => return,
            _ => Receiver::Nothing,
        };
        let is_made = matches!(parent.kind(), "struct_expression");
        self.note(node, receiver, is_type && !is_made);
    }

    fn rust_receiver_in_macro(&self, node: Node<'_>) -> Receiver<'a> {
        let is_word = |own: char| own.is_alphanumeric() || own == '_';
        let last_word = |text: &'a str| {
            let rest = text.trim_end_matches(is_word);
            (rest, &text[rest.len()..])
        };
        let before = self.content.get(..node.start_byte()).unwrap_or_default();
        let before = before.trim_end();
        if let Some(path) = before.strip_suffix("::") {
            let rest = path.trim_end_matches(|own| is_word(own) || own == ':');
            return as_path(&path[rest.len()..]);
        }
        let Some(value) = before.strip_suffix('.').filter(|own| !own.ends_with('.')) else {
            return Receiver::Nothing;
        };
        let after = self.content.get(node.end_byte()..).unwrap_or_default();
        let (rest, name) = last_word(value);
        if name.is_empty() || !after.starts_with(['(', ':']) {
            return Receiver::Unknown;
        }
        match rest.strip_suffix('.') {
            None if name == "self" => Receiver::Own,
            None if rest.ends_with(':') => Receiver::Unknown,
            None => Receiver::Named(name),
            Some(owner) => match last_word(owner) {
                (rest, owner) if !owner.is_empty() && !rest.ends_with(['.', ':']) => {
                    Receiver::Member(owner, name)
                }
                _ => Receiver::Unknown,
            },
        }
    }

    /// Reads all that one `use` brings in, also from lists within lists.
    fn rust_uses(&mut self, node: Node<'_>) {
        let line = node.start_position().row;
        let is_public = is_public(node);
        let join = |path: &str, more: &str| match (path, more) {
            ("", more) => more.to_owned(),
            (path, "") => path.to_owned(),
            (path, more) => format!("{path}::{more}"),
        };
        let argument = node.child_by_field_name("argument");
        let mut waiting: Vec<(String, Node<'_>)> = Vec::new();
        waiting.extend(argument.map(|own| (String::new(), own)));
        while let Some((path, part)) = waiting.pop() {
            let text = |field: &str| part.child_by_field_name(field).map(|own| self.text(own));
            let (whole, local) = match part.kind() {
                "use_list" => {
                    let mut cursor = part.walk();
                    let parts = part.named_children(&mut cursor);
                    waiting.extend(parts.map(|own| (path.clone(), own)));
                    continue;
                }
                "scoped_use_list" => {
                    let path = join(&path, text("path").unwrap_or_default());
                    waiting.extend(part.child_by_field_name("list").map(|list| (path, list)));
                    continue;
                }
                "use_wildcard" => {
                    let more = part.named_child(0).map(|own| self.text(own));
                    self.outline.links.push(Link {
                        module: Some(Cow::Owned(join(&path, more.unwrap_or_default()))),
                        taken: Taken::All,
                        local: None,
                        exported: is_public.then_some("*"),
                        line: part.start_position().row,
                    });
                    continue;
                }
                "use_as_clause" => (text("path"), text("alias")),
                "identifier" | "self" | "scoped_identifier" => (Some(self.text(part)), None),
                _ => continue,
            };
            let Some(whole) = whole else { continue };
            // `use shop::{self}` brings in the module.
            let is_module = whole == "self" && !path.is_empty();
            let (before, name) = whole.rsplit_once("::").unwrap_or(("", whole));
            let own = path.rsplit("::").next().unwrap_or_default().len();
            let link = if is_module {
                let place = self.content.get(node.byte_range()).unwrap_or_default();
                let word = &path[path.len() - own..];
                let found = place.find(word).map(|at| &place[at..at + word.len()]);
                Link {
                    module: Some(Cow::Owned(path)),
                    taken: Taken::Module,
                    local: local.or(found),
                    exported: None,
                    line,
                }
            } else {
                let module = join(&path, before);
                Link {
                    // Without a path it is a crate or a module.
                    taken: if module.is_empty() {
                        Taken::Module
                    } else {
                        Taken::Name(name)
                    },
                    module: Some(Cow::Owned(if module.is_empty() {
                        name.to_owned()
                    } else {
                        module
                    })),
                    local: Some(local.unwrap_or(name)),
                    exported: is_public.then(|| local.unwrap_or(name)),
                    line: part.start_position().row,
                }
            };
            self.outline.links.push(link);
        }
    }
}

/// A path without types in `<>`, which say nothing about the place.
fn as_path(path: &str) -> Receiver<'_> {
    let path = path.split("::<").next().unwrap_or(path);
    if path.is_empty() || path.contains(['<', ' ', '\n']) {
        return Receiver::Unknown;
    }
    Receiver::Path(path)
}

fn is_public(node: Node<'_>) -> bool {
    node.child(0)
        .is_some_and(|own| own.kind() == "visibility_modifier")
}

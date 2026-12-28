//! Measures how much a reader has to keep in mind for each function of a file. The rules are written
//! down for people in `docs/reviews.md`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::time::Instant;

use tree_sitter::Node;

use super::outline::{PARTS_PER_LOOK, parse};

/// The numbers of one function.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Numbers {
    pub complexity: u32,
    pub nesting: u32,
    pub parameters: u32,
    /// Statements in the longest block.
    pub block: u32,
}

/// A parameter that a call can fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Parameter<'a> {
    /// Empty when it has no name of its own, such as one that is taken apart.
    pub name: &'a str,
    /// As the code writes it, or empty.
    pub kind: &'a str,
    pub default: &'a str,
    /// Whether a call can give it without its name.
    pub is_positional: bool,
}

/// A function with a name.
#[derive(Debug)]
pub(super) struct Function<'a> {
    /// The same in both versions of a file.
    pub key: u64,
    /// The class or function around it, or empty.
    pub owner: &'a str,
    pub name: &'a str,
    /// Its bytes, and those of its name when it stands inside.
    pub at: Range<usize>,
    pub name_at: Range<usize>,
    /// Its first line, counted from 0.
    pub line: usize,
    pub numbers: Numbers,
    pub parameters: Vec<Parameter<'a>>,
    /// The type of what it returns, as the code writes it, or empty.
    pub result: &'a str,
    /// Something in it cannot be read, so its numbers mean nothing.
    pub has_errors: bool,
}

/// All that is known about one version of a file.
#[derive(Debug, Default)]
pub(super) struct Measured<'a> {
    pub functions: Vec<Function<'a>>,
    pub has_errors: bool,
}

/// Returns nothing when the file cannot be parsed, or not in time. Only for Python, TypeScript and
/// JavaScript.
pub(super) fn measure<'a>(path: &str, content: &'a str, deadline: Instant) -> Option<Measured<'a>> {
    let tree = parse(path, content, deadline)?;
    let root = tree.root_node();
    let mut walk = Walk {
        content,
        functions: Vec::new(),
        waiting: vec![Part::of(root)],
    };
    for count in 1_usize.. {
        let Some(part) = walk.waiting.pop() else {
            break;
        };
        if count.is_multiple_of(PARTS_PER_LOOK) && Instant::now() > deadline {
            return None;
        }
        walk.look_at(&part);
    }
    Some(Measured {
        functions: walk.functions,
        has_errors: root.has_error(),
    })
}

/// A piece of code that is still to be looked at, with what is around it.
#[derive(Clone)]
struct Part<'t, 'a> {
    node: Node<'t>,
    /// How many structures of the function are around it.
    level: u32,
    /// The function it counts for.
    function: Option<usize>,
    /// The key and the name of the closest class or function with a name.
    scope: (u64, &'a str),
    /// What the code around it calls it.
    name: Option<Name<'a>>,
    /// The `if` of an `else if`.
    is_else_if: bool,
    /// The logical operator that it is an operand of.
    operator: &'a str,
}

type Name<'a> = (&'a str, Range<usize>);

impl<'t> Part<'t, '_> {
    fn of(node: Node<'t>) -> Self {
        Self {
            node,
            level: 0,
            function: None,
            scope: (0, ""),
            name: None,
            is_else_if: false,
            operator: "",
        }
    }
}

struct Walk<'t, 'a> {
    content: &'a str,
    functions: Vec<Function<'a>>,
    /// Without recursion, because the nesting can be as deep as the file is long.
    waiting: Vec<Part<'t, 'a>>,
}

impl<'t, 'a> Walk<'t, 'a> {
    fn look_at(&mut self, part: &Part<'t, 'a>) {
        let node = part.node;
        let deeper = part.level + 1;
        self.count_block(part);
        match node.kind() {
            "function_definition"
            | "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
            | "lambda" => self.function(part),
            "class_definition" | "class_declaration" | "abstract_class_declaration" | "class" => {
                let name = self.name_of(part);
                let scope = name.map_or(part.scope, |(name, _)| (key(part.scope.0, name), name));
                self.inside(part, |_, own| {
                    (own.level, own.function, own.scope) = (0, None, scope);
                });
            }
            "if_statement" => {
                if part.is_else_if {
                    self.add(part, 1);
                } else {
                    self.structure(part);
                }
                self.deeper_in(part, "consequence");
            }
            "elif_clause" => {
                self.add(part, 1);
                self.deeper_in(part, "consequence");
            }
            "else_clause" => {
                let mut cursor = node.walk();
                let mut only = node
                    .named_children(&mut cursor)
                    .filter(|own| !own.is_extra());
                if only.next().is_some_and(|own| own.kind() == "if_statement") {
                    self.inside(part, |_, own| own.is_else_if = true);
                } else {
                    self.add(part, 1);
                    self.inside(part, |_, own| own.level = deeper);
                }
            }
            "for_statement" | "for_in_statement" | "while_statement" | "do_statement"
            | "switch_statement" | "match_statement" | "catch_clause" => {
                self.structure(part);
                self.deeper_in(part, "body");
            }
            "except_clause" => {
                self.structure(part);
                self.inside(part, |_, own| {
                    own.level += u32::from(own.node.kind() == "block");
                });
            }
            "ternary_expression" => {
                self.structure(part);
                self.inside(part, |field, own| {
                    own.level += u32::from(field != "condition");
                });
            }
            "conditional_expression" => {
                self.structure(part);
                // `one if condition else other`
                let mut cursor = node.walk();
                let mut parts = node
                    .named_children(&mut cursor)
                    .filter(|own| !own.is_extra());
                let condition = parts.nth(1).map(|own| own.id());
                self.inside(part, |_, own| {
                    own.level += u32::from(Some(own.node.id()) != condition);
                });
            }
            "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => {
                self.structure(part);
                let mut cursor = node.walk();
                let loops = node.named_children(&mut cursor);
                let loops = loops.filter(|own| own.kind() == "for_in_clause").count();
                self.add(part, u32::try_from(loops).unwrap_or(u32::MAX).max(1) - 1);
                self.inside(part, |_, own| own.level = deeper);
            }
            // In a comprehension, or behind a `case`.
            "if_clause" => {
                self.add(part, 1);
                self.inside(part, |_, _| {});
            }
            // The `else` of a `try` goes straight on.
            "try_statement" => {
                let mut cursor = node.walk();
                for own in node.named_children(&mut cursor) {
                    let is_else = own.kind() == "else_clause";
                    let own = Part {
                        node: own,
                        ..self.below(part)
                    };
                    if is_else {
                        self.inside(&own, |_, _| {});
                    } else {
                        self.waiting.push(own);
                    }
                }
            }
            "boolean_operator" | "binary_expression" => self.logical(part),
            "parenthesized_expression" => {
                let operator = part.operator;
                self.inside(part, |_, own| own.operator = operator);
            }
            "break_statement" | "continue_statement" => {
                let is_jump = node.child_by_field_name("label").is_some();
                self.add(part, u32::from(is_jump));
            }
            "variable_declarator" | "public_field_definition" => self.named(part, "name", "value"),
            "pair" => self.named(part, "key", "value"),
            "assignment" | "assignment_expression" => self.named(part, "left", "right"),
            "export_statement" => {
                let mut cursor = node.walk();
                let is_default = node
                    .children(&mut cursor)
                    .any(|own| own.kind() == "default");
                let name = is_default.then_some(("default", 0..0));
                self.inside(part, |_, own| own.name.clone_from(&name));
            }
            // Outside of functions, `const Page = memo(() => ...)` gives the function its name.
            "call_expression" | "arguments" if part.function.is_none() => {
                self.inside(part, |_, own| own.name.clone_from(&part.name));
            }
            _ => self.inside(part, |_, _| {}),
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        self.content.get(node.byte_range()).unwrap_or_default()
    }

    fn below(&self, part: &Part<'t, 'a>) -> Part<'t, 'a> {
        Part {
            name: None,
            is_else_if: false,
            operator: "",
            ..*part
        }
    }

    /// Goes on with what is inside. `change` gets the name of its field and what is around it.
    fn inside(&mut self, part: &Part<'t, 'a>, change: impl Fn(&str, &mut Part<'t, 'a>)) {
        let mut cursor = part.node.walk();
        let mut goes_on = cursor.goto_first_child();
        while goes_on {
            if cursor.node().is_named() && !cursor.node().is_extra() {
                let mut own = Part {
                    node: cursor.node(),
                    ..self.below(part)
                };
                change(cursor.field_name().unwrap_or_default(), &mut own);
                self.waiting.push(own);
            }
            goes_on = cursor.goto_next_sibling();
        }
    }

    fn deeper_in(&mut self, part: &Part<'t, 'a>, deeper: &str) {
        self.inside(part, |field, own| own.level += u32::from(field == deeper));
    }

    fn add(&mut self, part: &Part<'_, '_>, points: u32) {
        if let Some(own) = part.function.and_then(|at| self.functions.get_mut(at)) {
            let complexity = &mut own.numbers.complexity;
            *complexity = complexity.saturating_add(points);
        }
    }

    fn structure(&mut self, part: &Part<'_, '_>) {
        self.add(part, part.level.saturating_add(1));
        self.nest(part);
    }

    fn nest(&mut self, part: &Part<'_, '_>) {
        if let Some(own) = part.function.and_then(|at| self.functions.get_mut(at)) {
            own.numbers.nesting = own.numbers.nesting.max(part.level + 1);
        }
    }

    fn logical(&mut self, part: &Part<'t, 'a>) {
        let operator = part.node.child_by_field_name("operator");
        let operator = operator.map_or("", |own| self.text(own));
        let is_logical = matches!(operator, "and" | "or" | "&&" | "||");
        let operator = if is_logical { operator } else { "" };
        self.add(part, u32::from(is_logical && operator != part.operator));
        self.inside(part, |_, own| own.operator = operator);
    }

    /// Hands the name on to a value that is a function.
    fn named(&mut self, part: &Part<'t, 'a>, name: &str, value: &str) {
        let name = part.node.child_by_field_name(name);
        // `exports.total = ...`
        let name = name.map(|own| own.child_by_field_name("property").unwrap_or(own));
        let name = name
            .and_then(|own| self.as_name(own))
            .map(|name| (name, 0..0));
        self.inside(part, |field, own| {
            if field == value {
                own.name.clone_from(&name);
            }
        });
    }

    /// Leaves out names that are worked out while the code runs, or that hold odd characters.
    fn as_name(&self, node: Node<'_>) -> Option<&'a str> {
        let name = self.text(node).trim_matches(['"', '\'']);
        let is_usual = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '-');
        (!name.is_empty() && name.chars().all(is_usual)).then_some(name)
    }

    fn name_of(&self, part: &Part<'t, 'a>) -> Option<Name<'a>> {
        let own = part.node.child_by_field_name("name");
        let own = own.and_then(|own| Some((self.as_name(own)?, own.byte_range())));
        own.or_else(|| part.name.clone())
    }

    /// A function with a name is measured by itself. Any other counts for the one around it.
    fn function(&mut self, part: &Part<'t, 'a>) {
        let node = part.node;
        let Some((name, name_at)) = self.name_of(part) else {
            self.nest(part);
            let level = part.level + u32::from(part.function.is_some());
            self.inside(part, |_, own| own.level = level);
            return;
        };
        let parameters = self.parameters(node);
        let key = key(part.scope.0, name);
        let result = node.child_by_field_name("return_type");
        self.functions.push(Function {
            key,
            owner: part.scope.1,
            name,
            at: node.byte_range(),
            name_at,
            line: node.start_position().row,
            numbers: Numbers {
                parameters: u32::try_from(parameters.len()).unwrap_or(u32::MAX),
                ..Numbers::default()
            },
            parameters,
            result: result.map_or("", |own| self.text(own)),
            has_errors: node.has_error(),
        });
        let function = Some(self.functions.len() - 1);
        self.inside(part, |_, own| {
            (own.level, own.function, own.scope) = (0, function, (key, name));
        });
    }

    /// Leaves out the object of a method, and signs that only separate others.
    fn parameters(&self, function: Node<'_>) -> Vec<Parameter<'a>> {
        let mut found = Vec::new();
        let Some(list) = function.child_by_field_name("parameters") else {
            let only = function.child_by_field_name("parameter");
            found.extend(only.map(|own| self.parameter(own, true)));
            return found;
        };
        let mut is_positional = true;
        let mut cursor = list.walk();
        for own in list
            .named_children(&mut cursor)
            .filter(|own| !own.is_extra())
        {
            match own.kind() {
                "keyword_separator" => is_positional = false,
                "positional_separator" | "decorator" => {}
                _ => {
                    let parameter = self.parameter(own, is_positional);
                    let is_object = match parameter.name {
                        "self" | "cls" => found.is_empty(),
                        name => name == "this",
                    };
                    // `*args` takes everything that comes without a name.
                    let inner = own
                        .named_child(0)
                        .filter(|_| own.kind() == "typed_parameter");
                    if inner.unwrap_or(own).kind() == "list_splat_pattern" {
                        is_positional = false;
                    }
                    if !is_object {
                        found.push(parameter);
                    }
                }
            }
        }
        found
    }

    fn parameter(&self, node: Node<'_>, is_positional: bool) -> Parameter<'a> {
        let name = ["pattern", "name"].into_iter();
        let mut name = name.filter_map(|field| node.child_by_field_name(field));
        let name = name.next().or_else(|| match node.kind() {
            "typed_parameter" => node.named_child(0),
            _ => Some(node),
        });
        let name = name.filter(|own| matches!(own.kind(), "identifier" | "this"));
        let text = |field| {
            let own = node.child_by_field_name(field);
            own.map_or("", |own| self.text(own))
        };
        Parameter {
            name: name.map_or("", |own| self.text(own)),
            kind: text("type"),
            default: text("value"),
            is_positional: is_positional && name.is_some(),
        }
    }

    fn count_block(&mut self, part: &Part<'_, '_>) {
        let Some(function) = part.function.and_then(|at| self.functions.get_mut(at)) else {
            return;
        };
        let node = part.node;
        let is_case = matches!(node.kind(), "switch_case" | "switch_default");
        if !is_case && !matches!(node.kind(), "block" | "statement_block") {
            return;
        }
        let mut cursor = node.walk();
        let mut count = 0_u32;
        let mut goes_on = cursor.goto_first_child();
        while goes_on {
            let own = cursor.node();
            let is_inside = !is_case || cursor.field_name() == Some("body");
            count += u32::from(is_inside && is_statement(own));
            goes_on = cursor.goto_next_sibling();
        }
        function.numbers.block = function.numbers.block.max(count);
    }
}

/// Whether a reader meets this as one step of a block. Functions and classes with a name are
/// measured by themselves, and a text alone only describes something.
fn is_statement(node: Node<'_>) -> bool {
    if !node.is_named() || node.is_extra() {
        return false;
    }
    let only = || {
        node.named_child(0)
            .filter(|_| node.named_child_count() == 1)
    };
    match node.kind() {
        "function_definition"
        | "decorated_definition"
        | "class_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "class_declaration"
        | "case_clause"
        | "empty_statement" => false,
        "expression_statement" | "lexical_declaration" | "variable_declaration" => only()
            .is_none_or(|own| {
                let value = own.child_by_field_name("value");
                let value = value.or_else(|| own.child_by_field_name("right"));
                own.kind() != "string" && !value.is_some_and(|own| is_function(own.kind()))
            }),
        _ => true,
    }
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "generator_function" | "lambda"
    )
}

fn key(around: u64, name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (around, name).hash(&mut hasher);
    hasher.finish()
}

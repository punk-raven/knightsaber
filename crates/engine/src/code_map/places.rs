//! Finds the places where code has the form that a rule of the pack "Readable code" is about. Whether
//! such a place breaks the rule is up to a model. Where there is none, the rule cannot be broken, so
//! no model has to be asked, and none can make something up.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use tree_sitter::Node;

use super::nodes::{is_comment, is_docstring, lines, nodes, text};
use super::numbers::{is_for_tests, measure_tree};
use super::outline::{Family, parse};
use super::readability::added_lines;
use super::{MAX_LOOK, MAX_TIME};
use crate::knowledge::blocking;
use crate::review::ChangedFile;

pub(super) const NUMBER: &str = "readable/magic-number";
pub(super) const STRING: &str = "readable/magic-string";
pub(super) const BOOLEAN: &str = "readable/unnamed-boolean";
pub(super) const CHAIN: &str = "readable/long-condition-chain";
pub(super) const HIDDEN: &str = "readable/hidden-condition";
pub(super) const GUARD: &str = "readable/missing-guard-clause";
pub(super) const CHECK: &str = "readable/lost-check";
pub(super) const INTERFACE: &str = "readable/awkward-interface";
/// The rules that are only about places of a certain form.
const RULES: [&str; 8] = [
    NUMBER, STRING, BOOLEAN, CHAIN, HIDDEN, GUARD, CHECK, INTERFACE,
];

/// Branches that make a chain, and uses of one text that decide something.
const MIN_BRANCHES: usize = 3;
const MIN_USES: usize = 2;
/// Calls that all do the same around one function.
const MIN_CALLS: usize = 2;
/// Texts that everybody knows.
const KNOWN_TEXTS: [&str; 3] = ["", "utf-8", "__main__"];
const CHECKS: [&str; 7] = [
    "validate", "check", "verify", "ensure", "assert", "is", "has",
];

/// The places in the added lines of one file, for each rule. Lines are counted from 0.
type InFile = BTreeMap<&'static str, Vec<Range<usize>>>;

/// The places in all files that could be read. A file that is not here can hold any.
#[derive(Debug, Default)]
pub(crate) struct Places(HashMap<String, InFile>);

impl Places {
    /// Does not hold up other work.
    pub async fn look_up(files: impl Iterator<Item = &ChangedFile>) -> Self {
        let files = files.filter(|file| Family::of(&file.diff.path).is_some());
        let files: Vec<ChangedFile> = files.cloned().collect();
        if files.is_empty() {
            return Self::default();
        }
        blocking(move || Self::of(files.iter())).await
    }

    pub fn of<'f>(files: impl Iterator<Item = &'f ChangedFile>) -> Self {
        let deadline = Instant::now() + MAX_TIME;
        let found = files.filter_map(|file| {
            let path = &file.diff.path;
            let deadline = deadline.min(Instant::now() + MAX_LOOK);
            let own = in_file(path, file.content.as_deref()?, deadline)?;
            let added = added_lines(&file.diff);
            let mut by_rule = InFile::new();
            for (rule, lines) in own {
                if lines.clone().any(|line| added.contains(&line)) {
                    by_rule.entry(rule).or_default().push(lines);
                }
            }
            Some((path.clone(), by_rule))
        });
        Self(found.collect())
    }

    /// Whether added lines of the file can break the rule.
    pub fn allow(&self, rule: &str, path: &str) -> bool {
        let own = self.0.get(path).filter(|_| RULES.contains(&rule));
        own.is_none_or(|own| own.contains_key(rule))
    }

    /// Whether the rule can be broken in these lines, which are counted from 1.
    pub fn allow_at(&self, rule: &str, path: &str, start: u32, end: u32) -> bool {
        let Some(own) = self.0.get(path).filter(|_| RULES.contains(&rule)) else {
            return true;
        };
        let quoted = (start as usize).saturating_sub(1)..end as usize;
        let mut own = own.get(rule).into_iter().flatten();
        own.any(|own| own.start < quoted.end && quoted.start < own.end)
    }

    /// The first lines of the places, counted from 1.
    pub fn lines_of(&self, rule: &str, path: &str) -> Vec<usize> {
        let own = self.0.get(path).and_then(|own| own.get(rule));
        let mut lines: Vec<usize> = own.into_iter().flatten().map(|own| own.start + 1).collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }
}

/// Every place in a file. `None` when it cannot be read, or has a syntax error, behind which anything
/// can be.
fn in_file(
    path: &str,
    content: &str,
    deadline: Instant,
) -> Option<Vec<(&'static str, Range<usize>)>> {
    let tree = parse(path, content, deadline)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let measured = measure_tree(&tree, content, deadline)?;
    let mut look = Look {
        content,
        found: Vec::new(),
        texts: HashMap::new(),
        calls: HashMap::new(),
    };
    let mut end_of_tests = 0;
    for node in nodes(root) {
        if node.start_byte() < end_of_tests {
            continue;
        }
        if node.kind() == "mod_item" && is_for_tests(node, content) {
            end_of_tests = node.end_byte();
            continue;
        }
        look.at(node);
    }
    let mut found = look.found;
    let often = look.texts.into_values().filter(|own| own.len() >= MIN_USES);
    found.extend(often.flatten().map(|lines| (STRING, lines)));
    let often = look
        .calls
        .into_values()
        .filter(|own| own.len() >= MIN_CALLS);
    found.extend(often.flatten().map(|lines| (INTERFACE, lines)));
    for own in &measured.functions {
        let is_check = CHECKS.contains(&first_word(own.name).as_str());
        if is_check && says_little(own.result) {
            let text = content.get(own.at.clone()).unwrap_or_default();
            found.push((CHECK, own.line..own.line + text.lines().count()));
        }
    }
    Some(found)
}

/// `is` for `isValid` and `is_valid`.
fn first_word(name: &str) -> String {
    let name = name.trim_start_matches('_');
    let mut end = name.len();
    for (at, c) in name.char_indices().skip(1) {
        if !c.is_lowercase() {
            end = at;
            break;
        }
    }
    name[..end].to_lowercase()
}

/// Whether a type only says yes, no or nothing.
fn says_little(result: &str) -> bool {
    let result: String = result.split_whitespace().collect();
    let result = result.trim_start_matches([':', '-', '>']);
    result.starts_with("Result<(),")
        || matches!(
            result,
            "" | "None"
                | "bool"
                | "boolean"
                | "void"
                | "()"
                | "error"
                | "undefined"
                | "Option<()>"
                | "Result<()>"
                | "Promise<void>"
                | "Promise<boolean>"
                | "io::Result<()>"
                | "Boolean"
                | "Void"
        )
}

struct Look<'a> {
    content: &'a str,
    found: Vec<(&'static str, Range<usize>)>,
    /// Where each text decides something.
    texts: HashMap<&'a str, Vec<Range<usize>>>,
    /// Calls of a function, by its name and by what every caller does around it.
    calls: HashMap<(&'a str, String), Vec<Range<usize>>>,
}

impl<'a> Look<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        text(node, self.content)
    }

    fn at(&mut self, node: Node<'_>) {
        if !node.is_named() {
            return;
        }
        let kind = node.kind();
        match kind {
            "true" | "false" | "boolean_literal" if is_unnamed(node) => {
                self.found.push((BOOLEAN, lines(node)));
            }
            "if_statement" | "if_expression" => self.condition(node),
            "expression_statement" => {
                let own = node.named_child(0);
                let own = own.filter(|own| self.is_logical(*own));
                self.found.extend(own.map(|_| (HIDDEN, lines(node))));
            }
            "call" | "call_expression" | "method_invocation" => self.call(node),
            "function_definition"
            | "function_declaration"
            | "function_item"
            | "method_definition"
            | "method_declaration"
            | "arrow_function"
            | "function_expression" => self.refusal(node),
            _ if is_number(kind) => {
                if !is_usual_number(self.text(node)) && !self.has_name(node) {
                    self.found.push((NUMBER, lines(node)));
                }
            }
            _ if is_string(kind) => {
                let own = bare_text(self.text(node));
                let is_short = own.chars().count() < 2 || KNOWN_TEXTS.contains(&own);
                if !is_short && !has_holes(node) && !is_docstring(node) && self.decides(node) {
                    self.texts.entry(own).or_default().push(lines(node));
                }
            }
            _ => {}
        }
    }

    fn is_logical(&self, node: Node<'_>) -> bool {
        let operator = node.child_by_field_name("operator");
        let operator = operator.map_or("", |own| self.text(own));
        matches!(operator, "and" | "or" | "&&" | "||" | "??")
    }

    /// Whether the code around a number gives it a name or shows what it is.
    fn has_name(&self, number: Node<'_>) -> bool {
        let mut inner = number;
        while let Some(node) = inner.parent() {
            match node.kind() {
                "subscript"
                | "subscript_expression"
                | "index_expression"
                | "array_access"
                | "slice"
                | "slice_expression" => {
                    // The number itself, and not one that is part of a sum.
                    return inner == number || inner.kind().starts_with("unary");
                }
                "default_parameter"
                | "typed_default_parameter"
                | "required_parameter"
                | "optional_parameter"
                | "enum_assignment"
                | "enum_variant"
                | "enum_constant"
                | "const_spec"
                | "const_item"
                | "static_item" => return true,
                "field_declaration" | "public_field_definition" => return true,
                "function_definition"
                | "function_declaration"
                | "function_item"
                | "method_definition"
                | "method_declaration"
                | "arrow_function"
                | "function_expression"
                | "func_literal"
                | "closure_expression"
                | "lambda"
                | "lambda_expression"
                | "constructor_declaration" => return false,
                // Outside of functions, a value has the name that it is given.
                "assignment" | "variable_declarator" | "var_spec" => {
                    if node
                        .parent()
                        .is_some_and(|own| own.kind() == "field_declaration")
                    {
                        return true;
                    }
                    let mut around = std::iter::successors(node.parent(), Node::parent);
                    return around.all(|own| {
                        matches!(
                            own.kind(),
                            "module"
                                | "program"
                                | "source_file"
                                | "expression_statement"
                                | "lexical_declaration"
                                | "variable_declaration"
                                | "var_declaration"
                                | "var_spec_list"
                                | "export_statement"
                                | "block"
                                | "class_definition"
                        )
                    });
                }
                _ => {}
            }
            inner = node;
        }
        false
    }

    /// Whether code goes one way or the other because of this text.
    fn decides(&self, string: Node<'_>) -> bool {
        let mut inner = string;
        let mut is_among_others = false;
        while let Some(node) = inner.parent() {
            match node.kind() {
                "comparison_operator" | "binary_expression" => {
                    let mut cursor = node.walk();
                    let mut signs = node
                        .children(&mut cursor)
                        .filter(|own| !own.is_named())
                        .map(|own| self.text(own));
                    return signs.any(|own| {
                        matches!(
                            own,
                            "==" | "!=" | "===" | "!==" | "in" | "not in" | "not" | "<>"
                        )
                    });
                }
                "subscript" | "subscript_expression" | "index_expression" => return true,
                "case_pattern" | "case_clause" | "switch_case" | "expression_case"
                | "switch_label" | "match_pattern" | "pattern" | "let_condition" => {
                    // What stands behind the pattern is no part of it.
                    let field = |name| node.child_by_field_name(name);
                    let results = [field("body"), field("consequence"), field("guard")];
                    return !results.into_iter().flatten().any(|own| own == inner)
                        && !inner.kind().ends_with("statement");
                }
                "arguments" | "argument_list" => {
                    let Some(call) = node.parent() else {
                        return false;
                    };
                    let name = self.called(call);
                    let last = name.rsplit(['.', ':']).next().unwrap_or_default();
                    if last.starts_with(char::is_uppercase) {
                        inner = call;
                        continue;
                    }
                    let is_first = node.named_child(0) == Some(inner);
                    return match last {
                        "get" => is_first && is_key(bare_text(self.text(string))),
                        "equals" | "equalsIgnoreCase" => is_first,
                        _ => false,
                    };
                }
                "member_expression" | "field_access" | "field_expression" if is_among_others => {
                    let Some(call) = node.parent() else {
                        return false;
                    };
                    let name = self.called(call);
                    return name.ends_with(".includes") || name.ends_with(".contains");
                }
                "member_expression" | "method_invocation" => {
                    let name = self.called(node);
                    return name.ends_with(".equals") || name.ends_with(".equalsIgnoreCase");
                }
                "array" | "tuple" | "list" | "set" | "array_expression" | "expression_list"
                | "tuple_expression" => is_among_others = true,
                "parenthesized_expression"
                | "reference_expression"
                | "or_pattern"
                | "tuple_pattern"
                | "tuple_struct_pattern"
                | "union_pattern"
                | "list_pattern"
                | "literal_pattern"
                | "class_pattern" => {}
                _ => return false,
            }
            inner = node;
        }
        false
    }

    /// The name by which a call calls its function.
    fn called(&self, call: Node<'_>) -> &'a str {
        if call.kind() == "method_invocation" {
            let start = call.start_byte();
            let end = call.child_by_field_name("name");
            let end = end.map_or(start, |own| own.end_byte());
            return self.content.get(start..end).unwrap_or_default();
        }
        let own = ["function", "constructor", "type"].into_iter();
        let mut own = own.filter_map(|field| call.child_by_field_name(field));
        own.next().map_or("", |own| self.text(own))
    }

    /// Looks at an `if` as the start of a chain, and as the whole rest of a function or loop.
    fn condition(&mut self, node: Node<'_>) {
        let is_else_if = node
            .parent()
            .is_some_and(|own| own.kind() == "else_clause" || own.kind() == node.kind());
        if is_else_if {
            return;
        }
        if !statement_before(node).is_some_and(|own| is_if(own)) {
            self.chain(node);
        }
        self.guard(node);
    }

    fn chain(&mut self, first: Node<'_>) {
        // What all branches so far compare, and where they began.
        let mut same: HashSet<&str> = HashSet::new();
        let mut run: Vec<Range<usize>> = Vec::new();
        let mut end = |run: &mut Vec<Range<usize>>| {
            if let (true, [first, .., last]) = (run.len() >= MIN_BRANCHES, &run[..]) {
                self.found.push((CHAIN, first.start..last.end));
            }
            run.clear();
        };
        let mut next = Some(first);
        while let Some(own) = next.filter(|own| is_if(*own)) {
            for (condition, lines) in branches(unwrapped(own)) {
                let compared = compared(condition, self.content);
                let still: HashSet<&str> = same.intersection(&compared).copied().collect();
                if run.is_empty() || still.is_empty() {
                    end(&mut run);
                    same = compared;
                } else {
                    same = still;
                }
                if !same.is_empty() {
                    run.push(lines);
                }
            }
            next = statement_after(own);
        }
        end(&mut run);
    }

    fn guard(&mut self, node: Node<'_>) {
        if node.child_by_field_name("alternative").is_some() {
            return;
        }
        let Some(body) = node.child_by_field_name("consequence") else {
            return;
        };
        let inner = statements(body);
        let is_large = inner.len() > 1 || inner.first().is_some_and(|own| is_if(*own));
        // Only a plain value can follow, which is what the function gives back otherwise.
        let after = statement_after(node);
        let is_last = after.is_none_or(|own| {
            let is_plain = !nodes(own)
                .any(|own| own.kind().contains("call") || own.kind() == "method_invocation");
            is_plain && !is_if(own) && statement_after(own).is_none()
        });
        if is_large && is_last && is_whole_body(node) {
            self.found.push((GUARD, lines(node)));
        }
    }

    /// Looks for a function that only refuses some values, and then gives back what it got or
    /// nothing new.
    fn refusal(&mut self, function: Node<'_>) {
        let Some(body) = function.child_by_field_name("body") else {
            return;
        };
        let mut own = statements(body);
        own.retain(|own| !own.named_child(0).is_some_and(is_docstring));
        let count = own.iter().take_while(|own| only_refuses(**own)).count();
        let is_plain = match own.get(count..) {
            Some([]) => count > 0,
            Some([last]) if count > 0 => self.is_nothing_new(*last),
            // Each arm refuses or accepts.
            Some([last]) => {
                let is_match = nodes(*last)
                    .take(2)
                    .any(|own| own.kind() == "match_expression");
                is_match
                    && ["Err(", "None"]
                        .iter()
                        .any(|own| self.text(*last).contains(own))
            }
            _ => false,
        };
        if is_plain {
            self.found.push((CHECK, lines(function)));
        }
    }

    /// Whether a statement gives back only a name, yes, no or nothing.
    fn is_nothing_new(&self, last: Node<'_>) -> bool {
        let mut parts = nodes(last).filter(|own| own.is_named() && own.child_count() == 0);
        let is_plain = parts.all(|own| {
            own.kind().ends_with("identifier")
                || matches!(
                    own.kind(),
                    "true" | "false" | "none" | "null" | "nil" | "undefined" | "return_statement"
                )
        });
        let text = self.text(last);
        let text = text
            .trim_start_matches("return")
            .trim_matches([' ', ';', '\n']);
        // `Ok(value)` gives back the same value, while `Email(value)` gives it a type.
        let inner = ["Ok(", "Some("]
            .iter()
            .find_map(|start| text.strip_prefix(start));
        let has_call = inner
            .unwrap_or(text)
            .trim_end_matches(')')
            .contains(['(', '.', '{']);
        (is_plain || last.kind() == "boolean_literal") && !has_call
    }

    fn call(&mut self, node: Node<'_>) {
        let name = self.called(node);
        let is_path = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$');
        if name.is_empty() || !name.chars().all(is_path) {
            return;
        }
        let mut around: HashSet<String> = HashSet::new();
        if let Some(list) = node.child_by_field_name("arguments") {
            let mut cursor = list.walk();
            let own = list.named_children(&mut cursor);
            for (at, own) in own.filter(|own| !is_comment(*own)).enumerate() {
                if matches!(own.kind(), "call" | "call_expression" | "method_invocation") {
                    let inner = self.called(own);
                    // `name.strip()` converts the same way whatever the name is.
                    let inner = inner.rsplit_once('.').map_or(inner, |(_, last)| last);
                    around.insert(format!("{at} {inner}"));
                }
            }
        }
        let mut inner = node;
        while let Some(outer) = inner.parent() {
            let is_part = match outer.kind() {
                "parenthesized_expression"
                | "await"
                | "await_expression"
                | "try_expression"
                | "arguments"
                | "argument_list" => {
                    inner = outer;
                    continue;
                }
                "attribute"
                | "member_expression"
                | "field_expression"
                | "selector_expression"
                | "field_access"
                | "binary_operator"
                | "binary_expression"
                | "subscript"
                | "subscript_expression"
                | "index_expression"
                | "array_access" => true,
                "call" | "call_expression" | "method_invocation" => {
                    let name = self.called(outer);
                    let last = name.rsplit(['.', ':']).next().unwrap_or_default();
                    // Something like `Ok(...)` only wraps it.
                    !last.starts_with(char::is_uppercase)
                }
                _ => false,
            };
            if !is_part {
                break;
            }
            let (before, after) = (
                outer.start_byte()..node.start_byte(),
                node.end_byte()..outer.end_byte(),
            );
            let part = |range| self.content.get(range).unwrap_or_default();
            around.insert(format!("{}_{}", part(before), part(after)));
            inner = outer;
        }
        for own in around {
            self.calls.entry((name, own)).or_default().push(lines(node));
        }
    }
}

/// Whether a statement is an `if` that only ends the function.
fn only_refuses(node: Node<'_>) -> bool {
    let node = unwrapped(node);
    let body = node.child_by_field_name("consequence");
    let Some(body) = body.filter(|_| is_if(node)) else {
        return false;
    };
    let has_other = node.child_by_field_name("alternative").is_some();
    let ends = |own: &Node<'_>| {
        let inner = own
            .named_child(0)
            .filter(|_| own.kind() == "expression_statement");
        matches!(
            inner.unwrap_or(*own).kind(),
            "raise_statement"
                | "throw_statement"
                | "return_statement"
                | "return_expression"
                | "macro_invocation"
        )
    };
    let own = statements(body);
    !has_other && own.len() == 1 && own.iter().all(ends)
}

fn is_number(kind: &str) -> bool {
    matches!(
        kind,
        "integer"
            | "float"
            | "number"
            | "int_literal"
            | "float_literal"
            | "integer_literal"
            | "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal"
            | "imaginary_literal"
    )
}

/// Whether a number is 0, 1 or 2, however it is written.
fn is_usual_number(text: &str) -> bool {
    let text = text.replace('_', "").to_lowercase();
    let radix = [("0x", 16), ("0b", 2), ("0o", 8)];
    for (start, radix) in radix {
        if let Some(digits) = text.strip_prefix(start) {
            // The suffix of a type can only be told from digits by its first letter.
            let digits = digits
                .split(['u', 'i', 'n', 'l'])
                .next()
                .unwrap_or_default();
            return u128::from_str_radix(digits, radix).is_ok_and(|own| own <= 2);
        }
    }
    let types = ["f32", "f64", "f", "d", "l", "n", "j"];
    let text = text.split(['u', 'i']).next().unwrap_or_default();
    let own = types.iter().find_map(|end| text.strip_suffix(end));
    let value = own.unwrap_or(text).parse::<f64>();
    value.is_ok_and(|own| [0.0, 1.0, 2.0].contains(&own))
}

fn is_string(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "template_string"
            | "string_literal"
            | "interpreted_string_literal"
            | "raw_string_literal"
    )
}

fn has_holes(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|own| matches!(own.kind(), "interpolation" | "template_substitution"))
}

/// The text without its quotes and what stands before them.
fn bare_text(text: &str) -> &str {
    let own = text.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '#');
    let own = own.trim_end_matches('#');
    let is_text = own.starts_with(['"', '\'', '`']);
    if is_text {
        own.trim_matches(['"', '\'', '`'])
    } else {
        text
    }
}

fn is_key(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Whether a call gives this value beside others, and without a name.
fn is_unnamed(node: Node<'_>) -> bool {
    let list = node.parent();
    let list = list.filter(|own| matches!(own.kind(), "arguments" | "argument_list"));
    list.is_some_and(|list| {
        let mut cursor = list.walk();
        let own = list.named_children(&mut cursor);
        own.filter(|own| !is_comment(*own)).count() > 1
    })
}

/// In Rust, a statement stands around an `if`.
fn unwrapped(node: Node<'_>) -> Node<'_> {
    let inner = node
        .named_child(0)
        .filter(|own| node.kind() == "expression_statement" && own.kind() == "if_expression");
    inner.unwrap_or(node)
}

fn wrapped(node: Node<'_>) -> Node<'_> {
    let outer = node.parent();
    let outer = outer.filter(|own| own.kind() == "expression_statement");
    outer.unwrap_or(node)
}

fn is_if(node: Node<'_>) -> bool {
    matches!(unwrapped(node).kind(), "if_statement" | "if_expression")
}

fn statement_after(node: Node<'_>) -> Option<Node<'_>> {
    let mut next = wrapped(node).next_named_sibling();
    while let Some(own) = next.filter(|own| is_comment(*own)) {
        next = own.next_named_sibling();
    }
    next
}

fn statement_before(node: Node<'_>) -> Option<Node<'_>> {
    let mut before = wrapped(node).prev_named_sibling();
    while let Some(own) = before.filter(|own| is_comment(*own)) {
        before = own.prev_named_sibling();
    }
    before
}

/// What stands in a block, or the only statement that needs none.
fn statements(body: Node<'_>) -> Vec<Node<'_>> {
    let is_block = matches!(body.kind(), "block" | "statement_block" | "statement_list");
    if !is_block {
        return vec![body];
    }
    let mut cursor = body.walk();
    let own = body.named_children(&mut cursor);
    let own: Vec<_> = own.filter(|own| !is_comment(*own)).collect();
    match own[..] {
        [only] if only.kind() == "statement_list" => statements(only),
        _ => own,
    }
}

/// Whether a statement stands directly in a function or a loop.
fn is_whole_body(node: Node<'_>) -> bool {
    let mut around = wrapped(node).parent();
    while let Some(own) = around.filter(|own| {
        matches!(
            own.kind(),
            "block" | "statement_block" | "statement_list" | "constructor_body"
        )
    }) {
        around = own.parent();
    }
    around.is_some_and(|own| {
        let kind = own.kind();
        [
            "function",
            "method",
            "constructor",
            "lambda",
            "closure",
            "for_",
            "while_",
            "loop_",
        ]
        .iter()
        .any(|start| kind.starts_with(start))
            || matches!(
                kind,
                "arrow_function"
                    | "func_literal"
                    | "enhanced_for_statement"
                    | "generator_function_declaration"
                    | "do_statement"
            )
    })
}

/// The condition of each branch, with the lines of the branch.
fn branches(first: Node<'_>) -> Vec<(Node<'_>, Range<usize>)> {
    let mut found = Vec::new();
    let mut waiting = vec![first];
    while let Some(node) = waiting.pop() {
        if let Some(condition) = node.child_by_field_name("condition") {
            let end = node.child_by_field_name("consequence");
            let end = end.map_or(lines(node).end, |own| lines(own).end);
            found.push((condition, lines(node).start..end));
        }
        let mut cursor = node.walk();
        let others: Vec<_> = node
            .children_by_field_name("alternative", &mut cursor)
            .collect();
        for other in others.into_iter().rev() {
            match other.kind() {
                "elif_clause" | "if_statement" | "if_expression" => waiting.push(other),
                "else_clause" => waiting.extend(
                    other
                        .named_child(0)
                        .filter(|own| is_if(*own))
                        .map(unwrapped),
                ),
                _ => {}
            }
        }
    }
    found
}

/// What a condition compares with something for being the same.
fn compared<'a>(condition: Node<'_>, content: &'a str) -> HashSet<&'a str> {
    let mut found = HashSet::new();
    for node in nodes(condition) {
        let mut cursor = node.walk();
        let parts: Vec<_> = node.children(&mut cursor).collect();
        let is_wanted = match node.kind() {
            "comparison_operator" | "binary_expression" => {
                let mut signs = parts.iter().filter(|own| !own.is_named());
                signs.any(|own| matches!(text(*own, content), "==" | "===" | "in" | "is"))
            }
            "let_condition" => true,
            "method_invocation" => {
                let name = node.child_by_field_name("name");
                let name = name.map(|own| text(own, content));
                if matches!(name, Some("equals" | "equalsIgnoreCase")) {
                    let own = node.child_by_field_name("object");
                    found.extend(own.map(|own| text(own, content)));
                    let own = node.child_by_field_name("arguments");
                    found.extend(
                        own.and_then(|own| own.named_child(0))
                            .map(|own| text(own, content)),
                    );
                }
                false
            }
            _ => false,
        };
        if is_wanted {
            let own = parts.iter().filter(|own| own.is_named());
            found.extend(own.map(|own| text(*own, content)));
        }
    }
    found
}

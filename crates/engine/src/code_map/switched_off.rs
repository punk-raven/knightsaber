//! Marks that a change adds to keep a linter, a type checker or a compiler quiet.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use super::nodes::{is_comment, lines, nodes, text};

/// A longer list of rules is cut.
const MAX_CHARS: usize = 80;

/// What each tool documents for its own marks.
static MARK: LazyLock<Regex> = LazyLock::new(|| {
    let marks = [
        // Ruff and Flake8, mypy, Pyright, Pylint, Bandit and gosec
        r"(?i:noqa)\b(?::\s*[A-Z]+[0-9]+(?:[,\s]+[A-Z]+[0-9]+)*)?",
        r"type:\s*ignore(?:\[[\w\-, ]+\])?",
        r"pyright:\s*ignore(?:\[[\w\-, ]+\])?",
        r"pylint:\s*disable(?:-next)?=[\w\-, ]+",
        r"nosec\b(?:[: ]+[BG][0-9]+(?:[, ]+[BG][0-9]+)*)?",
        // ESLint, TypeScript, Biome
        r"eslint-disable(?:-next-line|-line)?\b(?:\s+[@\w/\-]+(?:,\s*[@\w/\-]+)*)?",
        r"@ts-(?:ignore|expect-error|nocheck)\b",
        r"biome-ignore(?:-all|-start)?\s+[\w/]+",
        // golangci-lint and staticcheck
        r"nolint\b(?::[\w\-,]+)?",
        r"lint:(?:file-)?ignore\s+[\w,*]+",
        // SonarQube and Checkstyle
        r"NOSONAR\b",
        r"CHECKSTYLE:OFF\b",
    ];
    // Only where a tool looks for it, so that a sentence about one does not count.
    let text = format!(r"^[/#*\s]*(?:\S.*[#]\s*)?({})", marks.join("|"));
    Regex::new(&text).expect("the pattern for marks is valid")
});

/// A check that a change switches off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchedOff {
    pub path: String,
    /// Counted from 1.
    pub line: usize,
    /// As the code writes it, such as `noqa: E501`.
    pub mark: String,
}

/// The marks on some lines, with their line. Both are counted from 0.
fn marks(root: Node<'_>, content: &str, on: &HashSet<usize>) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for node in nodes(root) {
        let line = node.start_position().row;
        if is_comment(node) {
            let own = (line..).zip(text(node, content).lines());
            for (at, line) in own.filter(|(at, _)| on.contains(at)) {
                let mark = MARK.captures(line).and_then(|own| own.get(1));
                found.extend(mark.map(|own| (at, short(own.as_str()))));
            }
        } else if lines(node).any(|line| on.contains(&line)) && is_attribute(node, content) {
            found.push((line, short(text(node, content))));
        }
    }
    found
}

fn is_attribute(node: Node<'_>, content: &str) -> bool {
    match node.kind() {
        "attribute_item" | "inner_attribute_item" => {
            let own = text(node, content).trim_start_matches(['#', '!', '[', ' ']);
            let name = own.split(|c: char| !c.is_alphanumeric()).next();
            matches!(name, Some("allow" | "expect"))
        }
        "annotation" => {
            let name = node.child_by_field_name("name");
            name.is_some_and(|own| text(own, content) == "SuppressWarnings")
        }
        _ => false,
    }
}

fn short(mark: &str) -> String {
    let mark = mark.split_whitespace().collect::<Vec<_>>().join(" ");
    match mark.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{}...", &mark[..end]),
        None => mark,
    }
}

/// The marks that are only in the new version. One that moves to another line is not new.
pub(super) fn new_marks(
    path: &str,
    old: (Node<'_>, &str, &HashSet<usize>),
    new: (Node<'_>, &str, &HashSet<usize>),
) -> Vec<SwitchedOff> {
    let mut known: HashMap<String, usize> = HashMap::new();
    let (root, content, removed) = old;
    for (_, mark) in marks(root, content, removed) {
        *known.entry(mark).or_default() += 1;
    }
    let (root, content, added) = new;
    let mut found = marks(root, content, added);
    found.retain(|(_, mark)| match known.get_mut(mark) {
        Some(left) if *left > 0 => {
            *left -= 1;
            false
        }
        _ => true,
    });
    let found = found.into_iter().map(|(line, mark)| SwitchedOff {
        path: path.to_owned(),
        line: line + 1,
        mark,
    });
    found.collect()
}

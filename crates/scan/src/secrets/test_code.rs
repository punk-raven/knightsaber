//! Tells which lines of a changed Rust file are only there for its tests.
//!
//! A diff shows only parts of a file, and the code is not parsed. In doubt a line counts as a part
//! of the product, so that a secret in it is reported.

use knightsaber_core::diff::{Hunk, LineKind};

const ATTRIBUTE: &str = "#[cfg(test)]";

/// How a line begins that starts another item.
const ITEMS: [&str; 16] = [
    "#[", "pub ", "pub(", "fn ", "impl ", "impl<", "mod ", "struct ", "enum ", "trait ", "type ",
    "use ", "const ", "static ", "async ", "unsafe ",
];

/// Goes through the hunks of one file in their order.
#[derive(Default)]
pub(super) struct TestCode<'a> {
    /// The first line of a test module whose end was not shown.
    open_module: Option<&'a str>,
}

/// An item that only tests see.
struct Item<'a> {
    indent: usize,
    /// Its first line after the attributes and comments.
    head: Option<&'a str>,
    /// Whether it ends with a line that begins with a brace.
    is_block: bool,
}

impl<'a> TestCode<'a> {
    /// Says for each line of the next hunk whether it is part of a test. Removed ones never are.
    pub fn lines_of(&mut self, hunk: &'a Hunk) -> Vec<bool> {
        let mut is_test = vec![false; hunk.lines.len()];
        // Git names the last line before the hunk that is not indented.
        let section = hunk.section.as_str();
        let is_inside = begins_tests(section) || self.open_module == Some(section);
        let mut item = is_inside.then_some(Item {
            indent: 0,
            head: Some(section),
            is_block: true,
        });
        let lines = hunk.lines.iter().enumerate();
        let mut lines = lines
            .filter(|(_, line)| line.kind != LineKind::Removed && !line.text.trim().is_empty())
            .map(|(index, line)| (index, line.text.as_str()))
            .peekable();
        while let Some((index, line)) = lines.next() {
            let next = lines.peek().map(|(_, next)| *next);
            let mut current = item
                .take()
                .filter(|item| !item.is_over_before(line))
                .or_else(|| Item::beginning(line));
            is_test[index] = current.is_some();
            if current
                .as_mut()
                .is_some_and(|item| item.ends_with(line, next))
            {
                current = None;
            }
            item = current;
        }
        let head = item.filter(|item| item.is_block).and_then(|item| item.head);
        if let Some(head) = head.filter(|head| head.contains("mod ")) {
            self.open_module = Some(head);
        }
        is_test
    }
}

impl<'a> Item<'a> {
    fn beginning(line: &str) -> Option<Self> {
        let code = line.trim_start();
        (code.starts_with(ATTRIBUTE) || begins_tests(code)).then(|| Self {
            indent: indent(line),
            head: None,
            is_block: false,
        })
    }

    /// Whether the line can no longer belong to it, although its end was not recognized.
    fn is_over_before(&self, line: &str) -> bool {
        let code = line.trim_start();
        indent(line) < self.indent
            || self.head.is_some()
                && indent(line) == self.indent
                && ITEMS.iter().any(|start| code.starts_with(start))
    }

    /// Reads the next line, and says whether it is the last one.
    fn ends_with(&mut self, line: &'a str, next: Option<&str>) -> bool {
        if indent(line) > self.indent {
            return false;
        }
        let code = line.trim();
        let code = code.strip_prefix(ATTRIBUTE).unwrap_or(code);
        let code = code.split(" //").next().unwrap_or(code).trim();
        if self.head.is_none() {
            // The attributes and comments before it. The first can end on a line of its own.
            if code.is_empty() || ["#", "//", ")"].iter().any(|start| code.starts_with(start)) {
                return false;
            }
            self.head = Some(code);
        }
        if self.is_block {
            // Text over several lines can have a brace there too.
            let is_in_text =
                code.contains('"') || next.is_some_and(|next| next.trim_start().starts_with('"'));
            return code.starts_with('}') && !is_in_text;
        }
        self.is_block = code.ends_with('{') && !code.contains('"');
        code.ends_with([';', ',', '}'])
    }
}

/// The usual name is enough, because the attribute above it is not always shown.
fn begins_tests(line: &str) -> bool {
    line.starts_with("mod tests ")
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

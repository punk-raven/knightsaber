//! Cuts the part of a file that is needed to judge one line: the whole function, route or small
//! file around it.

use std::ops::Range;

/// More than most functions have, and little enough to show many of them.
pub(super) const MAX_LINES: usize = 40;
const LINES_BEFORE: usize = 12;
const MAX_HEADERS: usize = 3;

/// Lines of one file, counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Excerpt {
    /// First lines of the blocks that begin above, such as the head of a long function.
    pub headers: Vec<usize>,
    pub lines: Range<usize>,
}

/// Uses only the indentation, which code of every language and configuration has.
pub(super) fn around(lines: &[&str], at: usize) -> Excerpt {
    if lines.len() <= MAX_LINES {
        return Excerpt {
            headers: Vec::new(),
            lines: 0..lines.len(),
        };
    }
    let mut block = block_at(lines, at);
    let mut chosen = None;
    let mut headers = Vec::new();
    loop {
        if block.len() <= MAX_LINES {
            chosen = Some(block.clone());
        }
        let Some(parent) = parent_of(lines, block.start) else {
            break;
        };
        // What a wider block shows does not have to be named above it.
        let wider = block_at(lines, parent);
        if wider.len() > MAX_LINES {
            headers.push(parent);
        }
        block = wider.start..wider.end.max(block.end);
    }
    let lines = chosen.unwrap_or_else(|| {
        let start = at.saturating_sub(LINES_BEFORE);
        start..(start + MAX_LINES).min(lines.len())
    });
    headers.retain(|header| *header < lines.start);
    headers.truncate(MAX_HEADERS);
    headers.reverse();
    Excerpt { headers, lines }
}

pub(crate) fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// The nearest line above that is indented less.
fn parent_of(lines: &[&str], at: usize) -> Option<usize> {
    let own = indent_of(lines[at]);
    if own == 0 {
        return None;
    }
    (0..at)
        .rev()
        .find(|&above| !is_blank(lines[above]) && indent_of(lines[above]) < own)
}

/// The line with everything that is indented below it, and what is attached above it.
pub(crate) fn block_at(lines: &[&str], at: usize) -> Range<usize> {
    let own = indent_of(lines[at]);
    let is_beside = |line: &str| !is_blank(line) && indent_of(line) == own;
    let mut start = at;
    // The end of a head that takes several lines belongs to where the head begins.
    while start > 0 && closes(lines[start]) {
        let opens = |&above: &usize| !is_blank(lines[above]) && indent_of(lines[above]) <= own;
        let Some(above) = (0..start).rev().find(opens) else {
            break;
        };
        if indent_of(lines[above]) < own {
            break;
        }
        start = above;
    }
    while start > 0 && is_beside(lines[start - 1]) && is_attached(lines[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    // The line can itself be attached to the definition below it.
    let mut is_attached_line = is_attached(lines[at]);
    while end < lines.len() {
        let line = lines[end];
        if is_blank(line) || indent_of(line) > own || closes(line) {
            end += 1;
        } else if is_beside(line) && is_attached_line {
            is_attached_line = is_attached(line);
            end += 1;
        } else {
            break;
        }
    }
    while end > at + 1 && is_blank(lines[end - 1]) {
        end -= 1;
    }
    start..end
}

/// The whole function around a line, or the block itself when it stands in none.
pub(super) fn function_at(lines: &[&str], at: usize) -> Range<usize> {
    let mut outermost = at;
    let mut above = at;
    while let Some(parent) = parent_of(lines, above) {
        if !holds_functions(lines[parent]) {
            outermost = parent;
        }
        above = parent;
    }
    let block = block_at(lines, outermost);
    // The head of a function can end on a line of its own, which closes it like a body.
    block.start.min(at)..block.end.max(at + 1)
}

/// Whether the block below this line is made of functions, like a class.
fn holds_functions(line: &str) -> bool {
    const KINDS: [&str; 8] = [
        "class",
        "impl",
        "mod",
        "module",
        "namespace",
        "trait",
        "interface",
        "object",
    ];
    let is_in_word = |own: char| own.is_alphanumeric() || own == '_';
    let mut head = line.trim_start();
    // `pub(crate)` or `@Route("/a")` can come before it.
    if let Some((first, rest)) = head.split_once('(')
        && !first.contains(char::is_whitespace)
        && let Some((_, after)) = rest.split_once(')')
    {
        head = after;
    }
    // Neither the name of a function nor what it takes says what the block is.
    if let Some((before, _)) = head.split_once('(') {
        head = before.trim_end_matches(is_in_word);
    }
    // Words like `export default abstract` or `pub` come before it.
    let words = head.split(|own| !is_in_word(own));
    let mut words = words.filter(|word| !word.is_empty()).take(4);
    words.any(|word| KINDS.contains(&word))
}

/// Decorators, attributes and comments belong to what follows them.
fn is_attached(line: &str) -> bool {
    let line = line.trim_start();
    ["@", "#", "//", "/*", "*"]
        .iter()
        .any(|start| line.starts_with(start))
}

/// Ends or continues the block above, although it is not indented.
fn closes(line: &str) -> bool {
    line.trim_start().starts_with([')', ']', '}'])
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn text(before: usize, middle: &str, after: usize) -> String {
        format!(
            "{}{middle}{}",
            "x = 1\n".repeat(before),
            "y = 2\n".repeat(after)
        )
    }

    fn shown(text: &str, needle: &str) -> (Vec<String>, String) {
        let lines: Vec<&str> = text.lines().collect();
        let at = lines.iter().position(|line| line.contains(needle)).unwrap();
        let excerpt = around(&lines, at);
        let headers = excerpt.headers.iter().map(|&line| lines[line].to_owned());
        (headers.collect(), lines[excerpt.lines].join("\n"))
    }

    #[test]
    fn a_route_is_shown_with_its_decorators_and_its_body() {
        let route = "# Lists orders.\n@router.get(\"/orders\")\n@limited\ndef orders(\n    db,\n):\n    \
                     one()\n\n    return db.all()\n";
        let text = text(50, route, 50);
        for needle in ["@router", "def orders", "db.all"] {
            assert_eq!(
                shown(&text, needle),
                (vec![], route.trim_end().into()),
                "{needle}"
            );
        }
    }

    #[test]
    fn a_long_function_is_named_above_the_part_that_is_shown() {
        let body = "    step()\n".repeat(60);
        let text = text(3, &format!("def long():\n{body}    needle()\n{body}"), 3);
        let (headers, part) = shown(&text, "needle");
        assert_eq!(headers, ["def long():"]);
        assert!(part.contains("needle()") && part.lines().count() <= MAX_LINES);
    }

    #[test]
    fn only_what_is_made_of_functions_is_not_a_function() {
        for (head, is_function) in [
            ("def handle(object, db):", true),
            ("def object(self):", true),
            ("function render(module) {", true),
            ("render(module) {", true),
            ("func Print(v interface{}) {", true),
            ("func Load() interface{} {", true),
            ("class Orders(object):", false),
            ("export default abstract class Orders {", false),
            ("pub(crate) mod orders {", false),
            ("@Route(\"/a\") public class Orders {", false),
            ("data class Order(val id: Int) {", false),
            ("impl<T> Orders<T> {", false),
            ("companion object {", false),
        ] {
            let lines = [head, "    check(db)", "    db.save()", "}"];
            assert_eq!(function_at(&lines, 2).start == 0, is_function, "{head}");
        }
    }

    #[test]
    fn a_small_file_is_shown_whole() {
        let file = "FROM base:1@sha256:abc\nRUN make\nCMD run";
        assert_eq!(shown(file, "FROM"), (vec![], file.into()));
    }

    proptest! {
        #[test]
        fn the_line_itself_is_always_shown(
            lines in prop::collection::vec(" {0,6}(|a|@b|\\}|# c)", 1..120), at: prop::sample::Index,
        ) {
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            let at = at.index(lines.len());
            let excerpt = around(&lines, at);
            prop_assert!(excerpt.lines.contains(&at));
            prop_assert!(excerpt.lines.len() <= MAX_LINES && excerpt.lines.end <= lines.len());
            prop_assert!(excerpt.headers.iter().all(|header| *header < excerpt.lines.start));
        }
    }
}

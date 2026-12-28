//! Comments that write down what code relies on, such as `invariant: the total is never negative`.
//! A change to that code can break the promise without anybody reading it.

use std::collections::HashSet;
use std::ops::Range;

use knightsaber_core::diff::{FileDiff, LineKind};
use tree_sitter::Node;

use super::nodes::{is_comment, lines, nodes, text};

const MARKS: [&str; 4] = ["invariant:", "decision:", "assumption:", "tradeoff:"];
/// Longer ones are cut, because the code shows the rest.
const MAX_CHARS: usize = 240;

/// The promises of the old version whose code the change touches.
pub(super) fn touched(old_root: Node<'_>, old: &str, new: &str, diff: &FileDiff) -> Vec<String> {
    let lower = old.to_lowercase();
    if !MARKS.iter().any(|mark| lower.contains(mark)) {
        return Vec::new();
    }
    let edits = Edits::of(diff);
    let mut found = Vec::new();
    for comment in nodes(old_root).filter(|own| is_comment(*own)) {
        // The first line of several comments speaks for all of them.
        let before = comment.prev_sibling();
        if before.is_some_and(|own| is_comment(own) && lines(own).end == lines(comment).start) {
            continue;
        }
        let Some(note) = Note::from(comment, old) else {
            continue;
        };
        let Some(code) = code_of(comment) else {
            continue;
        };
        for promise in note.promises() {
            let is_kept = new.contains(&promise.first_line);
            let code_is_gone = code.clone().all(|line| edits.removed.contains(&line));
            if !is_kept && !code_is_gone {
                found.push(format!(
                    "\"{}\" is gone or worded anew, but code that it is about is still there",
                    promise.text
                ));
            } else if is_kept && edits.touches(&code) {
                found.push(format!(
                    "\"{}\" is about code that the change touches",
                    promise.text
                ));
            }
        }
    }
    found
}

fn bare(line: &str) -> &str {
    line.trim_start_matches(['/', '#', '*', '!', '-', ' ', '\t'])
        .trim_end_matches(['*', '/', ' ', '\t', '\r'])
}

/// One comment, or several that follow each other.
struct Note<'a> {
    lines: Vec<&'a str>,
}

struct Promise {
    /// As it stands in the file, to find it in the new version.
    first_line: String,
    text: String,
}

impl<'a> Note<'a> {
    fn from(comment: Node<'_>, content: &'a str) -> Option<Self> {
        let mut own: Vec<&str> = text(comment, content).lines().collect();
        let mut end = lines(comment).end;
        let mut next = comment.next_sibling();
        while let Some(after) = next.filter(|own| is_comment(*own) && lines(*own).start == end) {
            own.extend(text(after, content).lines());
            end = lines(after).end;
            next = after.next_sibling();
        }
        let has_any = own.iter().any(|line| mark_of(line).is_some());
        has_any.then_some(Self { lines: own })
    }

    /// Each ends where the next one begins, or at an empty line.
    fn promises(&self) -> Vec<Promise> {
        let mut found: Vec<Promise> = Vec::new();
        let mut is_open = false;
        for line in &self.lines {
            let own = bare(line);
            if mark_of(line).is_some() {
                is_open = true;
                found.push(Promise {
                    first_line: own.to_owned(),
                    text: own.to_owned(),
                });
            } else if own.is_empty() {
                is_open = false;
            } else if let Some(last) = found.last_mut().filter(|_| is_open) {
                last.text.push(' ');
                last.text.push_str(own);
            }
        }
        for own in &mut found {
            if let Some((end, _)) = own.text.char_indices().nth(MAX_CHARS) {
                own.text.truncate(end);
                own.text.push_str("...");
            }
        }
        found
    }
}

fn mark_of(line: &str) -> Option<&'static str> {
    let own = bare(line);
    MARKS.into_iter().find(|mark| {
        let start = own.get(..mark.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(mark))
    })
}

/// The lines of the code below a comment, or beside it.
fn code_of(comment: Node<'_>) -> Option<Range<usize>> {
    let own = lines(comment);
    let before = comment.prev_named_sibling();
    if let Some(before) = before.filter(|other| lines(*other).end > own.start) {
        return Some(lines(before));
    }
    let around = comment.parent();
    if let Some(around) = around.filter(|other| {
        lines(*other).start == own.start && other.start_byte() < comment.start_byte()
    }) {
        return Some(lines(around));
    }
    let mut next = comment.next_named_sibling();
    let mut start = None;
    while let Some(after) = next {
        if !is_comment(after) {
            start.get_or_insert(lines(after).start);
            if after.kind() != "attribute_item" {
                return Some(start?..lines(after).end);
            }
        }
        next = after.next_named_sibling();
    }
    // The first line of a function in Python stands before its block.
    let after = comment.parent()?;
    let after = after.child_by_field_name("body")?;
    (lines(after).start >= own.end).then(|| lines(after))
}

/// What a change does to the old version of a file. Lines are counted from 0.
struct Edits {
    removed: HashSet<usize>,
    /// Before which lines something new stands.
    added_before: Vec<usize>,
}

impl Edits {
    fn of(diff: &FileDiff) -> Self {
        let mut own = Self {
            removed: HashSet::new(),
            added_before: Vec::new(),
        };
        for hunk in &diff.hunks {
            let mut waits = false;
            for line in &hunk.lines {
                let old = line.old_line.map(|line| line.saturating_sub(1) as usize);
                match (line.kind, old) {
                    (LineKind::Added, _) => waits = !line.text.trim().is_empty() || waits,
                    (kind, Some(old)) => {
                        if std::mem::take(&mut waits) {
                            own.added_before.push(old);
                        }
                        if kind == LineKind::Removed {
                            own.removed.insert(old);
                        }
                    }
                    (_, None) => {}
                }
            }
        }
        own
    }

    fn touches(&self, code: &Range<usize>) -> bool {
        let mut added = self.added_before.iter();
        code.clone().any(|line| self.removed.contains(&line))
            || added.any(|line| code.contains(line) && *line > code.start)
    }
}

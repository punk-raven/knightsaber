//! Comments that write down what code relies on, such as `invariant: the total is never negative`.
//! A change to that code can break the promise without anybody reading it.

use std::collections::HashSet;
use std::ops::Range;

use knightsaber_core::diff::{FileDiff, LineKind};
use tree_sitter::Node;

use super::nodes::{is_comment, lines, nodes, text};
use crate::knowledge::indent_of;

const MARKS: [&str; 4] = ["invariant:", "decision:", "assumption:", "tradeoff:"];
/// Longer ones are cut, because the code shows the rest.
const MAX_CHARS: usize = 240;

/// The promises of the old version whose code the change touches.
pub(super) fn touched(
    (old_root, old): (Node<'_>, &str),
    (new_root, new): (Node<'_>, &str),
    diff: &FileDiff,
) -> Vec<String> {
    let lower = old.to_lowercase();
    if !MARKS.iter().any(|mark| lower.contains(mark)) {
        return Vec::new();
    }
    let edits = Edits::of(diff);
    let old_lines: Vec<&str> = old.lines().collect();
    let kept = promises_in(new_root, new).flat_map(|(_, promises)| promises);
    let kept: HashSet<String> = kept.collect();
    let mut found = Vec::new();
    for (comment, promises) in promises_in(old_root, old) {
        let Some(code) = code_of(comment) else {
            continue;
        };
        for promise in promises {
            let is_kept = kept.contains(&promise);
            let mut lines = code.lines.clone();
            let code_is_gone = lines.all(|line| edits.removed.contains(&line));
            let promise = shorten(promise);
            if !is_kept && !code_is_gone {
                found.push(format!(
                    "\"{promise}\" is gone or worded anew, but code that it is about is still there"
                ));
            } else if is_kept && edits.touches(&code, &old_lines) {
                found.push(format!(
                    "\"{promise}\" is about code that the change touches"
                ));
            }
        }
    }
    found
}

/// Each comment that makes promises, with all of them.
fn promises_in<'a>(
    root: Node<'a>,
    content: &'a str,
) -> impl Iterator<Item = (Node<'a>, Vec<String>)> {
    let comments = nodes(root).filter(|own| is_comment(*own));
    // The first line of several comments speaks for all of them.
    let first = comments.filter(|comment| {
        let before = comment.prev_sibling();
        !before.is_some_and(|own| is_comment(own) && lines(own).end == lines(*comment).start)
    });
    first
        .map(move |comment| (comment, promises_of(&whole(comment, content))))
        .filter(|(_, promises)| !promises.is_empty())
}

fn bare(line: &str) -> &str {
    line.trim_start_matches(['/', '#', '*', '!', '-', ' ', '\t'])
        .trim_end_matches(['*', '/', ' ', '\t', '\r'])
}

/// The lines of one comment, or of several that follow each other.
fn whole<'a>(comment: Node<'_>, content: &'a str) -> Vec<&'a str> {
    let mut own: Vec<&str> = text(comment, content).lines().collect();
    let mut end = lines(comment).end;
    let mut next = comment.next_sibling();
    while let Some(after) = next.filter(|own| is_comment(*own) && lines(*own).start == end) {
        own.extend(text(after, content).lines());
        end = lines(after).end;
        next = after.next_sibling();
    }
    own
}

/// Each ends where the next one begins, or at an empty line.
fn promises_of(comment: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut is_open = false;
    for line in comment {
        let own = bare(line);
        if mark_of(line).is_some() {
            is_open = true;
            found.push(own.to_owned());
        } else if own.is_empty() {
            is_open = false;
        } else if let Some(last) = found.last_mut().filter(|_| is_open) {
            last.push(' ');
            last.push_str(own);
        }
    }
    found
}

fn shorten(mut promise: String) -> String {
    if let Some((end, _)) = promise.char_indices().nth(MAX_CHARS) {
        promise.truncate(end);
        promise.push_str("...");
    }
    promise
}

fn mark_of(line: &str) -> Option<&'static str> {
    let own = bare(line);
    MARKS.into_iter().find(|mark| {
        let start = own.get(..mark.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(mark))
    })
}

/// What a promise is about. Lines are counted from 0.
struct Code {
    lines: Range<usize>,
    /// The line that everything in this code is indented below. In Python only this tells where new
    /// lines at the end belong. `None` for code beside the comment.
    head: Option<usize>,
}

/// The code below a comment, or beside it.
fn code_of(comment: Node<'_>) -> Option<Code> {
    let beside = |node: Node<'_>| Code {
        lines: lines(node),
        head: None,
    };
    let own = lines(comment);
    let before = comment.prev_named_sibling();
    if let Some(before) = before.filter(|other| lines(*other).end > own.start) {
        return Some(beside(before));
    }
    let around = comment.parent();
    if let Some(around) = around.filter(|other| {
        lines(*other).start == own.start && other.start_byte() < comment.start_byte()
    }) {
        return Some(beside(around));
    }
    let mut next = comment.next_named_sibling();
    let mut start = None;
    while let Some(after) = next {
        if !is_comment(after) {
            start.get_or_insert(lines(after).start);
            if after.kind() != "attribute_item" {
                // The block of a definition in Python begins below its first line.
                let is_body = after.kind() == "block";
                let around = after.parent().filter(|_| is_body);
                return Some(Code {
                    lines: start?..lines(after).end,
                    head: around.map(|own| lines(own).start).or(start),
                });
            }
        }
        next = after.next_named_sibling();
    }
    // The first line of a function in Python stands before its block.
    let around = comment.parent()?;
    let body = around.child_by_field_name("body")?;
    (lines(body).start >= own.end).then(|| Code {
        lines: lines(body),
        head: Some(lines(around).start),
    })
}

/// What a change does to the old version of a file. Lines are counted from 0.
struct Edits {
    removed: HashSet<usize>,
    /// Before which lines something new stands, with the indentation of its first line.
    added_before: Vec<(usize, usize)>,
}

impl Edits {
    fn of(diff: &FileDiff) -> Self {
        let mut own = Self {
            removed: HashSet::new(),
            added_before: Vec::new(),
        };
        for hunk in &diff.hunks {
            let mut waits = None;
            let mut next = None;
            for line in &hunk.lines {
                let old = line.old_line.map(|line| line.saturating_sub(1) as usize);
                match (line.kind, old) {
                    (LineKind::Added, _) if line.text.trim().is_empty() => {}
                    (LineKind::Added, _) => {
                        waits.get_or_insert(indent_of(&line.text));
                    }
                    (kind, Some(old)) => {
                        own.added_before
                            .extend(waits.take().map(|indent| (old, indent)));
                        next = Some(old + 1);
                        if kind == LineKind::Removed {
                            own.removed.insert(old);
                        }
                    }
                    (_, None) => {}
                }
            }
            // Nothing old follows at the end of the file.
            own.added_before.extend(next.zip(waits));
        }
        own
    }

    fn touches(&self, code: &Code, old: &[&str]) -> bool {
        let Code { lines, head } = code;
        let head = head
            .and_then(|head| old.get(head))
            .map(|own| indent_of(own));
        let goes_on = |line: usize, indent: usize| {
            let between = old.get(lines.end..line);
            head.is_some_and(|head| indent > head)
                && between.is_some_and(|own| own.iter().all(|line| line.trim().is_empty()))
        };
        let mut added = self.added_before.iter();
        lines.clone().any(|line| self.removed.contains(&line))
            || added.any(|(line, indent)| {
                lines.contains(line) && *line > lines.start || goes_on(*line, *indent)
            })
    }
}

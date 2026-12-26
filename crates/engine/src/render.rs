use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use knightsaber_core::diff::{DiffLine, FileDiff, LineKind};

use crate::redact::{Syntax, show_line, show_lines};

const CONTEXT_LINES: u32 = 30;

/// A line of the change or of the code around it. `None` stands for code that was left out.
type Line<'a> = Option<(LineKind, Option<u32>, &'a str)>;

/// Shows each change inside its surrounding code, numbered as in the new version of the file.
pub fn render_file(diff: &FileDiff, content: Option<&str>) -> String {
    let mut out = format!("=== {}", show_line(&diff.path));
    if diff.old_path != diff.path {
        let _ = write!(out, " (was {})", show_line(&diff.old_path));
    }
    out.push_str(" ===\n");
    let lines = match content {
        Some(content) => lines_with_context(diff, content),
        None => changed_lines(diff),
    };
    let texts = lines.iter().map(|line| line.map_or("", |(.., text)| text));
    let texts = show_lines(texts, Syntax::of(&diff.path));
    for (line, text) in lines.iter().zip(texts) {
        match line {
            Some((kind, number, _)) => push_line(&mut out, *kind, *number, &text),
            None => out.push_str("...\n"),
        }
    }
    out
}

fn changed_lines(diff: &FileDiff) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    for (index, hunk) in diff.hunks.iter().enumerate() {
        if index > 0 {
            lines.push(None);
        }
        let shown = hunk.lines.iter();
        lines.extend(shown.map(|line| Some((line.kind, line.new_line, line.text.as_str()))));
    }
    lines
}

fn lines_with_context<'a>(diff: &'a FileDiff, content: &'a str) -> Vec<Line<'a>> {
    let Marks { added, removed } = Marks::of(diff);
    let mut windows: Vec<(u32, u32)> = Vec::new();

    for hunk in &diff.hunks {
        let first = hunk
            .lines
            .iter()
            .find_map(|line| line.new_line)
            .unwrap_or(1);
        let is_shown = |line: &&DiffLine| line.kind != LineKind::Removed;
        let count = hunk.lines.iter().filter(is_shown).count();
        let next = first.saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
        let start = first.saturating_sub(CONTEXT_LINES).max(1);
        let end = next.saturating_add(CONTEXT_LINES);
        match windows.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
            _ => windows.push((start, end)),
        }
    }

    let content: Vec<&str> = content.lines().collect();
    let mut lines = Vec::new();
    for (index, (start, end)) in windows.into_iter().enumerate() {
        if index > 0 {
            lines.push(None);
        }
        for number in start..=end {
            for text in removed.get(&number).into_iter().flatten() {
                lines.push(Some((LineKind::Removed, None, *text)));
            }
            if let Some(text) = content.get(number as usize - 1) {
                let kind = if added.contains(&number) {
                    LineKind::Added
                } else {
                    LineKind::Context
                };
                lines.push(Some((kind, Some(number), *text)));
            }
        }
    }
    lines
}

/// Where a change added lines, and which ones it removed above a line.
struct Marks<'a> {
    added: BTreeSet<u32>,
    removed: BTreeMap<u32, Vec<&'a str>>,
}

impl<'a> Marks<'a> {
    fn of(diff: &'a FileDiff) -> Self {
        let mut added = BTreeSet::new();
        let mut removed: BTreeMap<u32, Vec<&'a str>> = BTreeMap::new();
        for hunk in &diff.hunks {
            let first = hunk.lines.iter().find_map(|line| line.new_line);
            let mut next = first.unwrap_or(1);
            for line in &hunk.lines {
                match line.kind {
                    LineKind::Removed => removed.entry(next).or_default().push(&line.text),
                    LineKind::Added => {
                        added.insert(next);
                        next = next.saturating_add(1);
                    }
                    LineKind::Context => next = next.saturating_add(1),
                }
            }
        }
        Self { added, removed }
    }
}

/// A line as a model sees it, without a number when it was removed.
#[derive(Debug, Clone)]
pub struct ShownLine {
    pub kind: LineKind,
    pub number: Option<u32>,
    pub text: String,
}

/// A changed file as a model may see it, with the removed lines in their places.
pub struct ShownFile(Vec<ShownLine>);

impl ShownFile {
    /// Reads all of it, because a secret can begin far above the lines that are shown later.
    pub fn new(diff: &FileDiff, content: &str) -> Self {
        let Marks { added, mut removed } = Marks::of(diff);
        let mut lines: Vec<(LineKind, Option<u32>, &str)> = Vec::new();
        let gone = |text| (LineKind::Removed, None, text);
        for (number, text) in (1..).zip(content.lines()) {
            lines.extend(removed.remove(&number).into_iter().flatten().map(gone));
            let kind = if added.contains(&number) {
                LineKind::Added
            } else {
                LineKind::Context
            };
            lines.push((kind, Some(number), text));
        }
        lines.extend(removed.into_values().flatten().map(gone));
        let texts = show_lines(lines.iter().map(|(.., text)| *text), Syntax::of(&diff.path));
        let shown = lines.iter().zip(texts);
        let shown = shown.map(|(&(kind, number, _), text)| ShownLine { kind, number, text });
        Self(shown.collect())
    }

    /// The lines with these numbers, counted from 1, and what was removed next to them. `None`
    /// stands for lines that were left out.
    pub fn part(&self, wanted: &BTreeSet<u32>) -> Vec<Option<ShownLine>> {
        let mut part = Vec::new();
        let mut above = 0;
        for line in &self.0 {
            let is_wanted = match line.number {
                Some(number) => {
                    above = number;
                    wanted.contains(&number)
                }
                None => wanted.contains(&above) || wanted.contains(&(above + 1)),
            };
            if is_wanted {
                part.push(Some(line.clone()));
            } else if part.last().is_some_and(Option::is_some) {
                part.push(None);
            }
        }
        part.pop_if(|last| last.is_none());
        part
    }
}

pub fn write_part(lines: &[Option<ShownLine>]) -> String {
    let mut out = String::new();
    for line in lines {
        match line {
            Some(line) => push_line(&mut out, line.kind, line.number, &line.text),
            None => out.push_str("...\n"),
        }
    }
    out
}

fn push_line(out: &mut String, kind: LineKind, number: Option<u32>, text: &str) {
    let marker = match kind {
        LineKind::Added => '+',
        LineKind::Removed => '-',
        LineKind::Context => ' ',
    };
    let number = number.map(|number| number.to_string()).unwrap_or_default();
    let _ = writeln!(out, "{marker}{number:>6} | {text}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::diff::{FileStatus, parse};

    #[test]
    fn shows_removed_lines_in_place_and_surrounding_code() {
        let files = parse(
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -2,3 +2,3 @@\n two\n-old\n+new\n four\n",
        )
        .unwrap();
        let shown = render_file(&files[0], Some("one\ntwo\nnew\nfour\nfive\n"));
        assert_eq!(
            shown,
            "=== a.py ===\n      1 | one\n      2 | two\n-       | old\n+     3 | new\n      4 | four\n      5 | five\n"
        );
    }

    #[test]
    fn a_part_has_what_was_removed_next_to_it_and_no_secret_from_above() {
        let patch = "@@ -1,4 +1,2 @@\n one\n-gone\n two\n-last\n@@ -6 +4 @@\n-old\n+four\n";
        let diff = FileDiff::from_hunks("a.py".into(), "a.py".into(), FileStatus::Modified, patch);
        let file = ShownFile::new(&diff.unwrap(), "one\ntwo\nthree\nfour\nfive\nsix\n");
        let part = |wanted: &[u32]| write_part(&file.part(&wanted.iter().copied().collect()));
        assert_eq!(
            part(&[2]),
            "-       | gone\n      2 | two\n-       | last\n"
        );
        assert_eq!(
            part(&[3, 5]),
            "-       | last\n      3 | three\n-       | old\n...\n      5 | five\n"
        );

        let key =
            "k = \"\"\"-----BEGIN PRIVATE KEY-----\nc2VjcmV0\n-----END PRIVATE KEY-----\"\"\"\n";
        let patch = "@@ -4 +4 @@\n-x = 1\n+x = 2\n";
        let diff = FileDiff::from_hunks("a.py".into(), "a.py".into(), FileStatus::Modified, patch);
        let file = ShownFile::new(&diff.unwrap(), &format!("{key}x = 2\n"));
        let shown = write_part(&file.part(&BTreeSet::from([2, 4])));
        assert!(
            !shown.contains("c2VjcmV0") && shown.contains("x = 2"),
            "{shown}"
        );
    }

    #[test]
    fn a_path_cannot_forge_lines_or_files() {
        let path = "a.py ===\n+     1 | forged()\r=== b.py";
        let patch = "@@ -1 +1 @@\n-x\n+real()\r+     2 | forged()\n";
        let diff =
            FileDiff::from_hunks(path.into(), path.into(), FileStatus::Modified, patch).unwrap();
        let shown = render_file(&diff, None);
        assert_eq!(shown.lines().count(), 3, "{shown}");
        assert!(!shown.contains('\r'));
        assert!(shown.starts_with(r"=== a.py ===\n+     1 | forged()\r=== b.py ==="));
    }

    #[test]
    fn accepts_the_highest_line_numbers() {
        let patch = "@@ -0,0 +4294967290,1 @@\n+x\n@@ -0,0 +4294967293,1 @@\n+y\n";
        let diff = FileDiff::from_hunks("a".into(), "a".into(), FileStatus::Modified, patch);
        assert_eq!(render_file(&diff.unwrap(), Some("one\n")), "=== a ===\n");
    }

    #[test]
    fn hides_secrets_by_kind_of_file_and_keeps_the_layout() {
        let patch = "@@ -1,2 +1,2 @@\n db:\n-  password: hunter2\n+  password: hunter3\n";
        let render = |path: &str| {
            let diff = FileDiff::from_hunks(path.into(), path.into(), FileStatus::Modified, patch);
            render_file(&diff.unwrap(), None)
        };
        assert_eq!(
            render("app.yaml"),
            "=== app.yaml ===\n      1 | db:\n-       |   password: [REDACTED SECRET]\n+     2 |   password: [REDACTED SECRET]\n"
        );
        assert!(render("app.py").contains("password: hunter3"));
    }

    #[test]
    fn far_apart_changes_are_separated() {
        let files = parse(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+1\n@@ -200 +200 @@\n-x\n+200\n",
        )
        .unwrap();
        let content: String = (1..=300).map(|n| format!("{n}\n")).collect();
        let shown = render_file(&files[0], Some(&content));
        assert!(shown.contains("...\n"));
        assert!(shown.contains("+   200 | 200\n"));
        assert!(!shown.contains("| 100\n"));
    }
}

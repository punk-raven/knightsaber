//! What a later review of a pull request knows about the ones before it, so that it says nothing
//! twice and looks at what changed since.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::time::{Duration, Instant};

use knightsaber_core::finding::Finding;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use crate::redact::show_line;
use crate::render::{ShownFile, write_part};
use crate::review::PullRequest;
use crate::vet::Checked;

/// How many earlier findings the triage compares the new ones with.
const MAX_COMPARED: usize = 60;
/// How much of the newest changes the triage sees.
const MAX_CHANGED_CHARS: usize = 8_000;
/// Two versions that have little in common count as changed where the time ran out.
const MAX_COMPARE_TIME: Duration = Duration::from_millis(200);

/// What became of something that an earlier review found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// The author was told and has not changed the code.
    Open,
    /// The review did not tell the author.
    LeftOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierFinding {
    pub path: String,
    pub line: u32,
    pub title: String,
    /// What was wrong, or why it was left out.
    pub text: String,
    pub fate: Fate,
}

/// Empty for the first review of a pull request, which is asked nothing about earlier ones.
#[derive(Debug, Clone, Default)]
pub struct Earlier {
    /// The most important first, because only some of many are compared.
    pub findings: Vec<EarlierFinding>,
    /// The lines of each file that changed since its last review. A file that is missing here was
    /// not reviewed before, so all of it is new.
    pub changed: HashMap<String, BTreeSet<u32>>,
    /// Files for which the author was already asked to write a test.
    pub test_wanted: HashSet<String>,
}

impl Earlier {
    pub(crate) fn is_empty(&self) -> bool {
        self.findings.is_empty() && self.changed.is_empty()
    }

    /// Whether a finding is about lines that no earlier review has seen like this.
    pub(crate) fn is_in_new_code(&self, finding: &Finding) -> bool {
        let last = finding.end_line.max(finding.start_line);
        let range = finding.start_line..=last;
        self.changed
            .get(&finding.path)
            .is_none_or(|lines| lines.range(range).next().is_some())
    }

    /// Whether to ask for a test. That is only a call for more work, so it needs new code.
    pub(crate) fn may_want_test(&self, missing: &Finding) -> bool {
        self.is_in_new_code(missing) && !self.test_wanted.contains(&missing.path)
    }

    /// Tells the finder where to look. Empty when all of the files are new to it.
    pub(crate) fn new_places<'a>(&self, paths: impl Iterator<Item = &'a str> + Clone) -> String {
        let mut list = String::new();
        if !paths.clone().any(|path| self.changed.contains_key(path)) {
            return list;
        }
        for path in paths {
            let places = self.changed.get(path).map_or("all lines".into(), ranges);
            let _ = writeln!(list, "{}: {places}", show_line(path));
        }
        list
    }

    /// Those that new findings are compared with. The ones about the same files come first.
    pub(crate) fn to_compare(&self, findings: &[Checked]) -> Vec<&EarlierFinding> {
        let paths: HashSet<&str> = findings
            .iter()
            .map(|checked| checked.finding.path.as_str())
            .collect();
        let (mut near, far): (Vec<_>, Vec<_>) = self
            .findings
            .iter()
            .partition(|earlier| paths.contains(earlier.path.as_str()));
        near.extend(far);
        near.truncate(MAX_COMPARED);
        near
    }

    /// Writes down what the triage needs to compare the new findings with what was before.
    pub(crate) fn describe(&self, findings: &[Checked], pull_request: &PullRequest) -> String {
        let mut text = String::from("\nEarlier findings:\n");
        for (number, earlier) in (1..).zip(self.to_compare(findings)) {
            let fate = match earlier.fate {
                Fate::Open => "still open",
                Fate::LeftOut => "left out",
            };
            let _ = writeln!(
                text,
                "{number}) {}:{} ({fate}) {}: {}",
                show_line(&earlier.path),
                earlier.line,
                show_line(&earlier.title),
                show_line(&earlier.text),
            );
        }
        text.push_str("\nChanged since the last review:\n");
        text.push_str(&self.newest_changes(pull_request));
        text
    }

    fn newest_changes(&self, pull_request: &PullRequest) -> String {
        let mut text = String::new();
        for file in &pull_request.files {
            let path = &file.diff.path;
            let (Some(lines), Some(content)) = (self.changed.get(path), &file.content) else {
                continue;
            };
            let part = ShownFile::new(&file.diff, content).part(lines);
            let _ = writeln!(text, "=== {} ===", show_line(path));
            for line in write_part(&part).lines() {
                if text.len() + line.len() > MAX_CHANGED_CHARS {
                    text.push_str("More lines changed, which are not shown.\n");
                    return text;
                }
                text.push_str(line);
                text.push('\n');
            }
        }
        text
    }
}

/// Finds the lines of a new version that the old one does not have. Where lines were only removed,
/// those around the gap count.
#[must_use]
pub fn changed_lines(before: &str, after: &str) -> BTreeSet<u32> {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    let deadline = Instant::now() + MAX_COMPARE_TIME;
    let steps = capture_diff_slices_deadline(Algorithm::Myers, &before, &after, Some(deadline));
    let numbers = steps.into_iter().flat_map(|step| match step {
        DiffOp::Equal { .. } => 0..0,
        DiffOp::Delete { new_index, .. } => new_index.saturating_sub(1)..new_index + 1,
        DiffOp::Insert {
            new_index, new_len, ..
        }
        | DiffOp::Replace {
            new_index, new_len, ..
        } => new_index..new_index + new_len,
    });
    let numbers = numbers.filter(|index| *index < after.len());
    numbers
        .filter_map(|index| u32::try_from(index + 1).ok())
        .collect()
}

/// Writes line numbers like `3-5, 9`.
fn ranges(lines: &BTreeSet<u32>) -> String {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &line in lines {
        match ranges.last_mut() {
            Some((_, last)) if *last + 1 == line => *last = line,
            _ => ranges.push((line, line)),
        }
    }
    let ranges = ranges.into_iter().map(|(first, last)| {
        if first == last {
            first.to_string()
        } else {
            format!("{first}-{last}")
        }
    });
    ranges.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_lines_and_the_edges_of_a_gap_count_as_changed() {
        let changed = |before, after| ranges(&changed_lines(before, after));
        assert_eq!(changed("a\nb\nc\n", "a\nb\nc\n"), "");
        assert_eq!(changed("a\nb\nc\n", "a\nx\ny\nc\n"), "2-3");
        assert_eq!(changed("a\nc\n", "z\na\nb\nc\n"), "1, 3");
        assert_eq!(changed("a\nb\nc\nd\n", "a\nd\n"), "1-2");
        assert_eq!(changed("a\nb\n", "b\n"), "1");
        assert_eq!(changed("a\nb\n", "a\n"), "1");
        assert_eq!(changed("a\n", ""), "");
    }

    #[test]
    fn two_long_versions_with_nothing_in_common_take_no_time() {
        let text = |word: &str| -> String { (0..30_000).map(|n| format!("{word}{n}\n")).collect() };
        let start = Instant::now();
        assert_eq!(changed_lines(&text("a"), &text("b")).len(), 30_000);
        assert!(start.elapsed() < Duration::from_secs(30));
    }
}

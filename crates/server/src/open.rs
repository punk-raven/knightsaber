//! Decides which findings of earlier pushes still belong in the summary, and which of them must not
//! be told again.

use std::collections::HashMap;

use knightsaber_core::diff::FileStatus;
use knightsaber_core::finding::Finding;
use knightsaber_engine::{ChangedFile, EarlierFinding, Fate, Fingerprint, is_test};
use sha2::{Digest, Sha256};

use crate::record::{FindingKind, StoredDrop, StoredFinding};

/// The first lines are enough to recognize a place, and a model can name a whole file.
const MAX_LINES: usize = 50;

/// Identifies the lines a finding is about without storing them.
pub(crate) fn code_id(file: &ChangedFile, start_line: u32, end_line: u32) -> Option<String> {
    let lines = new_lines(file);
    let first = lines.iter().position(|(number, _)| *number == start_line)?;
    let place = lines.get(first..first + length(start_line, end_line))?;
    id(place)
}

/// Keeps the findings whose code is still there, at the lines where it is now.
///
/// `is_unchanged` tells for a path whether the pull request still shows the same version of it.
pub(crate) fn still_open(
    earlier: Vec<StoredFinding>,
    files: &[ChangedFile],
    is_unchanged: impl Fn(&String) -> bool,
) -> Vec<StoredFinding> {
    let open = earlier.into_iter().filter_map(|mut finding| {
        finding.carried = true;
        finding.mark = None;
        if is_answered(&finding, files) {
            return None;
        }
        if is_unchanged(&finding.path) {
            return Some(finding);
        }
        let file = files.iter().find(|file| file.diff.path == finding.path)?;
        let code = finding.code.as_ref()?;
        let lines = new_lines(file);
        let start_line = lines
            .windows(length(finding.start_line, finding.end_line))
            .filter(|place| id(place).as_ref() == Some(code))
            .map(|place| place[0].0)
            .min_by_key(|line| line.abs_diff(finding.start_line))?;
        finding.end_line = start_line + finding.end_line.saturating_sub(finding.start_line);
        finding.start_line = start_line;
        Some(finding)
    });
    open.collect()
}

/// Adds the reported findings whose code has changed but that the finder saw again.
///
/// Nobody checked them against the new code, so they are not certain.
pub(crate) fn add_repeated(
    open: &mut Vec<StoredFinding>,
    mut reported: HashMap<Fingerprint, StoredFinding>,
    repeated: &[Finding],
    files: &[ChangedFile],
) {
    for finding in repeated {
        let fingerprint = Fingerprint::of(finding);
        if open.iter().any(|open| open.fingerprint == fingerprint) {
            continue;
        }
        let Some(earlier) = reported.remove(&fingerprint) else {
            continue;
        };
        if is_answered(&earlier, files) {
            continue;
        }
        let file = files.iter().find(|file| file.diff.path == earlier.path);
        open.push(StoredFinding {
            uncertain: true,
            start_line: finding.start_line,
            end_line: finding.end_line,
            code: file.and_then(|file| code_id(file, finding.start_line, finding.end_line)),
            carried: true,
            mark: None,
            ..earlier
        });
    }
}

/// Lists what a new finding must not repeat.
pub(crate) fn already_known<'a>(
    open: impl Iterator<Item = &'a StoredFinding>,
    left_out: Vec<StoredDrop>,
) -> Vec<EarlierFinding> {
    let open = open.map(|finding| EarlierFinding {
        path: finding.path.clone(),
        line: finding.start_line,
        title: finding.title.clone(),
        text: finding.explanation.clone(),
        fate: Fate::Open,
    });
    let left_out = left_out.into_iter().map(|dropped| EarlierFinding {
        path: dropped.path,
        line: dropped.start_line,
        title: dropped.title,
        text: dropped.reason,
        fate: Fate::LeftOut,
    });
    open.chain(left_out).collect()
}

/// A test in another file answers the call for one, and the code it is about stays the same.
fn is_answered(finding: &StoredFinding, files: &[ChangedFile]) -> bool {
    let mut paths = files.iter().map(|file| &file.diff.path);
    finding.kind == FindingKind::MissingTest && paths.any(|path| is_test(path))
}

fn length(start_line: u32, end_line: u32) -> usize {
    (end_line.saturating_sub(start_line) as usize + 1).min(MAX_LINES)
}

/// Returns `None` for lines that do not follow each other and for blank ones, which say nothing.
fn id(place: &[(u32, String)]) -> Option<String> {
    let follow = place.windows(2).all(|pair| pair[0].0 + 1 == pair[1].0);
    if !follow || place.iter().all(|(_, text)| text.is_empty()) {
        return None;
    }
    let mut hash = Sha256::new();
    for (_, text) in place {
        hash.update(text);
        hash.update([0]);
    }
    Some(hex::encode(&hash.finalize()[..16]))
}

/// The numbered lines of the new version without their spaces, or those the diff shows of it.
fn new_lines(file: &ChangedFile) -> Vec<(u32, String)> {
    let squash = |text: &str| text.split_whitespace().collect::<String>();
    if file.diff.status == FileStatus::Deleted {
        return Vec::new();
    }
    if let Some(content) = &file.content {
        return (1..).zip(content.lines().map(squash)).collect();
    }
    let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    lines
        .filter_map(|line| Some((line.new_line?, squash(&line.text))))
        .collect()
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::FileDiff;
    use knightsaber_core::finding::{Category, Severity};

    use super::*;
    use crate::record::test_util::stored;

    fn file(content: &str) -> ChangedFile {
        let path = || "a.py".to_owned();
        ChangedFile {
            diff: FileDiff::from_hunks(path(), path(), FileStatus::Modified, "").unwrap(),
            content: Some(content.to_owned()),
            already_reviewed: false,
        }
    }

    fn finding(content: &str, start_line: u32, end_line: u32) -> StoredFinding {
        StoredFinding {
            path: "a.py".into(),
            start_line,
            end_line,
            code: code_id(&file(content), start_line, end_line),
            ..stored()
        }
    }

    fn lines_after(finding: StoredFinding, content: &str) -> Option<(u32, u32)> {
        let open = still_open(vec![finding], &[file(content)], |_| false);
        open.first().map(|open| (open.start_line, open.end_line))
    }

    #[test]
    fn a_finding_follows_its_code_and_ends_with_it() {
        let before = "one\ntwo\nthree\n";
        let about = || finding(before, 2, 3);
        assert_eq!(lines_after(about(), before), Some((2, 3)));
        let moved = "zero\none\n  two\nthree\n";
        assert_eq!(lines_after(about(), moved), Some((3, 4)));
        assert_eq!(lines_after(about(), "one\ntwo\nfour\n"), None);
        assert_eq!(lines_after(about(), ""), None);
        let mut deleted = file(before);
        deleted.diff.status = FileStatus::Deleted;
        assert!(still_open(vec![about()], &[deleted], |_| false).is_empty());
    }

    #[test]
    fn a_new_test_answers_the_call_for_one() {
        let missing = || StoredFinding {
            kind: FindingKind::MissingTest,
            ..finding("one\n", 1, 1)
        };
        let mut test = file("");
        test.diff.path = "tests/test_a.py".into();
        assert_eq!(still_open(vec![missing()], &[], |_| true).len(), 1);
        assert!(still_open(vec![missing()], &[test], |_| true).is_empty());
    }

    #[test]
    fn a_finding_that_is_seen_again_in_changed_code_stays_but_is_not_certain() {
        let seen = Finding {
            path: "a.py".into(),
            start_line: 2,
            end_line: 2,
            severity: Severity::Suggestion,
            category: Category::Security,
            title: "New words".into(),
            explanation: String::new(),
            example: String::new(),
            evidence: "one".into(),
            replacement: None,
            rule: None,
        };
        let earlier = StoredFinding {
            fingerprint: Fingerprint::of(&seen),
            severity: Severity::MustFix,
            ..finding("one\n", 1, 1)
        };
        let files = [file("zero\none\n")];
        let reported = || HashMap::from([(earlier.fingerprint.clone(), earlier.clone())]);
        let mut open = Vec::new();
        let twice = [seen.clone(), seen.clone()];
        add_repeated(&mut open, reported(), &twice, &files);
        assert_eq!(open.len(), 1);
        assert_eq!(
            (open[0].start_line, open[0].severity),
            (2, Severity::MustFix)
        );
        assert!(open[0].uncertain && open[0].carried && open[0].code.is_some());
        assert_eq!(open[0].title, earlier.title);

        // One that was found again at its place is still as certain as before.
        let mut open = vec![earlier.clone()];
        add_repeated(&mut open, reported(), &[seen], &files);
        assert!(open.len() == 1 && !open[0].uncertain);
    }

    #[test]
    fn the_nearest_of_equal_places_is_taken() {
        let before = "x\ny\nz\nx\n";
        let after = "x\ny\nz\nw\nx\n";
        assert_eq!(lines_after(finding(before, 4, 4), after), Some((5, 5)));
    }

    #[test]
    fn lines_that_do_not_exist_or_say_nothing_identify_no_code() {
        for (content, start, end) in [("a\n", 0, 0), ("a\n", 1, 2), ("a\n", 5, 1), ("\n\n", 1, 2)] {
            assert_eq!(code_id(&file(content), start, end), None);
        }
        let long = "line\n".repeat(200);
        assert!(code_id(&file(&long), 1, 200).is_some());
    }
}

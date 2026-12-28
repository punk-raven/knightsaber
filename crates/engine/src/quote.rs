//! Finds the lines that a finding is about by the code that it quotes. Models copy code well and
//! count lines badly.

use std::ops::RangeInclusive;

use knightsaber_core::diff::{Hunk, LineKind};
use knightsaber_core::finding::Finding;
use knightsaber_core::placement::takes_comment;

use crate::redact::{Syntax, show_lines};
use crate::review::ChangedFile;
use crate::vet::{is_long, squash};

/// Moves a finding to the code it quotes when that stands at other lines than the model says. Of
/// several places the nearest counts, and only one where a comment can go. Without such a place
/// nothing changes. The quote stays as it is, because it identifies the finding.
pub fn take_quoted_lines(finding: &mut Finding, files: &[ChangedFile]) {
    let quote = squash(&finding.evidence);
    // A closing bracket is everywhere.
    if !is_long(&quote) {
        return;
    }
    let Some(file) = files.iter().find(|file| file.diff.path == finding.path) else {
        return;
    };
    let places = places(&quote, file);
    let (start, end) = (finding.start_line, finding.end_line);
    // A quote can be a part of the lines, and the other way round.
    let agrees = |place: &RangeInclusive<u32>| {
        let is_inside = start <= *place.start() && *place.end() <= end;
        is_inside || start <= end && *place.start() <= start && end <= *place.end()
    };
    if places.iter().any(agrees) || is_gone(&quote, file, start) {
        return;
    }
    let open = places
        .into_iter()
        .filter(|place| takes_comment(&file.diff, *place.start(), *place.end()));
    let Some(place) = open.min_by_key(|place| place.start().abs_diff(start)) else {
        return;
    };
    // It was written for as many lines as the model named, and would replace too many or too few.
    let is_same_length = end.checked_sub(start) == Some(place.end() - place.start());
    finding.replacement.take_if(|_| !is_same_length);
    (finding.start_line, finding.end_line) = place.into_inner();
}

/// Whether the quote is code that the change takes away around this line. The same code elsewhere is
/// not what the finding is about.
fn is_gone(quote: &str, file: &ChangedFile, line: u32) -> bool {
    let mut hunks = file.diff.hunks.iter();
    let hunk = hunks.find(|hunk| hunk.lines.iter().any(|own| own.new_line == Some(line)));
    let shows = |hunk: &Hunk, without: LineKind| {
        let lines = hunk.lines.iter().filter(|line| line.kind != without);
        let lines = lines.map(|line| line.text.as_str());
        squash(&show_lines(lines, Syntax::of(&file.diff.path)).concat()).contains(quote)
    };
    hunk.is_some_and(|hunk| shows(hunk, LineKind::Added) && !shows(hunk, LineKind::Removed))
}

/// Every place of a squashed quote in the new version of the file, or in what the diff shows of it.
fn places(quote: &str, file: &ChangedFile) -> Vec<RangeInclusive<u32>> {
    let lines: Vec<(u32, &str)> = match &file.content {
        Some(content) => (1..).zip(content.lines()).collect(),
        None => {
            let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
            let lines = lines.filter(|line| line.kind != LineKind::Removed);
            lines
                .filter_map(|line| Some((line.new_line?, line.text.as_str())))
                .collect()
        }
    };
    // The model saw the lines like this.
    let shown = show_lines(
        lines.iter().map(|(_, text)| *text),
        Syntax::of(&file.diff.path),
    );
    let mut text = String::new();
    // Where each line begins in the text. Blank ones take no room, so they are left out.
    let mut starts: Vec<(usize, u32)> = Vec::new();
    for ((number, _), line) in lines.iter().zip(shown) {
        let line = squash(&line);
        if !line.is_empty() {
            starts.push((text.len(), *number));
            text.push_str(&line);
        }
    }
    let line_at = |byte: usize| {
        let after = starts.partition_point(|(start, _)| *start <= byte);
        starts.get(after.checked_sub(1)?).map(|(_, number)| *number)
    };
    let found = text.match_indices(quote);
    let found = found.filter_map(|(at, _)| Some(line_at(at)?..=line_at(at + quote.len() - 1)?));
    found.collect()
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::{FileDiff, FileStatus};
    use knightsaber_core::finding::{Category, Severity};

    use super::*;
    use crate::vet::Fingerprint;

    /// Line 2 and lines 11 to 14 are part of the change.
    const CONTENT: &str = "import a\nstart_all()\n\nprice = total(1)\n\n\n\n\n\n\
        def pay(order):\n    price = total(1)\n\n    send(\n        price)\n\nprice = total(1)\n";

    fn file(content: Option<&str>) -> ChangedFile {
        let patch = "@@ -1,0 +2 @@\n+start_all()\n@@ -9,2 +11,4 @@\n+    price = total(1)\n \n\
                     -    send_all(price)\n+    send(\n+        price)";
        let path = || "a.py".to_owned();
        ChangedFile {
            diff: FileDiff::from_hunks(path(), path(), FileStatus::Modified, patch).unwrap(),
            content: content.map(str::to_owned),
            already_reviewed: false,
        }
    }

    fn finding(lines: (u32, u32), evidence: &str) -> Finding {
        Finding {
            path: "a.py".into(),
            start_line: lines.0,
            end_line: lines.1,
            severity: Severity::MustFix,
            category: Category::FunctionalCorrectness,
            title: String::new(),
            explanation: String::new(),
            example: String::new(),
            evidence: evidence.into(),
            replacement: Some("x".into()),
            rule: None,
        }
    }

    fn lines_of(lines: (u32, u32), evidence: &str) -> (u32, u32) {
        let moved = [Some(CONTENT), None].map(|content| {
            let mut finding = finding(lines, evidence);
            let before = Fingerprint::of(&finding);
            take_quoted_lines(&mut finding, &[file(content)]);
            assert_eq!(Fingerprint::of(&finding), before);
            (finding.start_line, finding.end_line)
        });
        assert_eq!(moved[0], moved[1], "{evidence}");
        moved[0]
    }

    #[test]
    fn a_quote_at_other_lines_moves_the_finding_there() {
        assert_eq!(lines_of((12, 12), "start_all()"), (2, 2));
        assert_eq!(lines_of((11, 12), "send(\n  price)"), (13, 14));
        // Over a blank line, and with lines that only overlap.
        let whole = "price = total(1)\n\n    send(\n        price)";
        assert_eq!(lines_of((12, 15), whole), (11, 14));
        // Lines that make no sense.
        assert_eq!(lines_of((14, 13), "start_all()"), (2, 2));
    }

    #[test]
    fn lines_that_fit_the_quote_stay() {
        assert_eq!(lines_of((11, 14), "price = total(1)"), (11, 14));
        assert_eq!(lines_of((13, 13), "send(\n  price)"), (13, 13));
    }

    #[test]
    fn a_quote_that_says_too_little_or_is_not_there_changes_nothing() {
        assert_eq!(lines_of((2, 2), "price)"), (2, 2));
        assert_eq!(lines_of((2, 2), "send_all(price)"), (2, 2));
    }

    #[test]
    fn only_places_where_a_comment_can_go_count() {
        let moved = |lines, evidence: &str| {
            let mut finding = finding(lines, evidence);
            take_quoted_lines(&mut finding, &[file(Some(CONTENT))]);
            (finding.start_line, finding.end_line)
        };
        // Line 4 is nearer, but outside of the change.
        assert_eq!(moved((6, 6), "price = total(1)"), (11, 11));
        // The model is right about a line outside of the change.
        assert_eq!(moved((4, 4), "price = total(1)"), (4, 4));
        assert_eq!(moved((2, 2), "def pay(order)"), (2, 2));
        let mut other = finding((12, 12), "start_all()");
        other.path = "b.py".into();
        take_quoted_lines(&mut other, &[file(Some(CONTENT))]);
        assert_eq!(other.start_line, 12);
    }

    #[test]
    fn the_nearest_of_several_places_counts() {
        let content = "same(line)\nb\nc\nd\ne\nsame(line)\ng\n";
        let patch = "@@ -0,0 +1,7 @@\n+same(line)\n+b\n+c\n+d\n+e\n+same(line)\n+g";
        let mut file = file(Some(content));
        file.diff.hunks =
            FileDiff::from_hunks("a.py".into(), "a.py".into(), FileStatus::Added, patch)
                .unwrap()
                .hunks;
        for (said, expected) in [(2, 1), (5, 6), (7, 6), (90, 6)] {
            let mut finding = finding((said, said), "same(line)");
            take_quoted_lines(&mut finding, std::slice::from_ref(&file));
            assert_eq!(finding.start_line, expected, "{said}");
        }
    }

    #[test]
    fn a_quote_of_removed_code_does_not_move_to_a_copy_of_it() {
        let patch = "@@ -0,0 +1 @@\n+check(user)\n@@ -9,2 +9 @@\n run()\n-check(user)";
        let path = || "a.py".to_owned();
        let file = ChangedFile {
            diff: FileDiff::from_hunks(path(), path(), FileStatus::Modified, patch).unwrap(),
            content: None,
            already_reviewed: false,
        };
        let mut finding = finding((9, 9), "check(user)");
        take_quoted_lines(&mut finding, &[file]);
        assert_eq!(finding.start_line, 9);
    }

    #[test]
    fn a_replacement_for_another_number_of_lines_is_dropped() {
        let replacement = |lines, evidence: &str| {
            let mut finding = finding(lines, evidence);
            take_quoted_lines(&mut finding, &[file(Some(CONTENT))]);
            finding.replacement
        };
        assert!(replacement((12, 12), "start_all()").is_some());
        assert!(replacement((12, 13), "start_all()").is_none());
        assert!(replacement((11, 14), "price = total(1)").is_some());
    }
}

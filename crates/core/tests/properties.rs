//! Checks the diff parser and comment placement against input nobody thought of.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::collections::BTreeSet;

use knightsaber_core::diff::{FileDiff, FileStatus, LineKind, parse};
use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_core::placement::{Placement, place};
use proptest::prelude::*;

/// Lines that are almost a diff.
fn nearly_a_diff() -> impl Strategy<Value = String> {
    let number = prop_oneof![0..12_u32, Just(u32::MAX), Just(u32::MAX - 1)];
    let header = (number.clone(), number.clone(), number.clone(), number)
        .prop_map(|(a, b, c, d)| format!("@@ -{a},{b} +{c},{d} @@ fn x()"));
    let fixed = prop::sample::select(vec![
        "diff --git a/x b/x",
        "diff --git \"a/\\303\\251\" \"b/\\7\"",
        "diff --git \"a/x b/x",
        "diff --git \"",
        "--- a/x",
        "+++ \"b/\\",
        "rename from \"",
        "rename to é",
        "Binary files a/x and b/x differ",
        "\\ No newline at end of file",
        "-Subproject commit 1",
        "+é\r",
        "-",
        " ",
        "",
        "@@ ",
        "@@ -1 +1",
    ])
    .prop_map(str::to_owned);
    let line = prop_oneof![header, fixed, "\\PC{0,20}"];
    prop::collection::vec(line, 0..20).prop_map(|lines| lines.join("\n"))
}

#[derive(Debug, Clone)]
struct Edit {
    unchanged_before: u32,
    lines: Vec<(LineKind, String)>,
}

/// A valid patch, built from edits, and the lines it shows on the new side of each hunk.
fn patch() -> impl Strategy<Value = (String, Vec<BTreeSet<u32>>)> {
    let kind = prop::sample::select(vec![LineKind::Context, LineKind::Added, LineKind::Removed]);
    let text = prop::sample::select(vec![
        "",
        "x",
        "@@ -1 +1 @@",
        "-- a/x",
        "\\ No",
        "é\r",
        "\u{2028}",
    ]);
    let line = (kind, text.prop_map(str::to_owned));
    let edit =
        (1..50_u32, prop::collection::vec(line, 1..8)).prop_map(|(unchanged_before, lines)| Edit {
            unchanged_before,
            lines,
        });
    prop::collection::vec(edit, 1..5).prop_map(|edits| {
        let (mut old, mut new) = (1, 1);
        let mut text = Vec::new();
        let mut shown = Vec::new();
        for edit in edits {
            old += edit.unchanged_before;
            new += edit.unchanged_before;
            let count = |without| {
                let kept = edit.lines.iter().filter(|(kind, _)| *kind != without);
                u32::try_from(kept.count()).unwrap()
            };
            let (old_count, new_count) = (count(LineKind::Added), count(LineKind::Removed));
            // Git names the line before the hunk when a side is empty.
            let start = |line: u32, count: u32| if count == 0 { line - 1 } else { line };
            text.push(format!(
                "@@ -{},{old_count} +{},{new_count} @@",
                start(old, old_count),
                start(new, new_count)
            ));
            for (kind, line) in &edit.lines {
                let marker = match kind {
                    LineKind::Context => ' ',
                    LineKind::Added => '+',
                    LineKind::Removed => '-',
                };
                text.push(format!("{marker}{line}"));
            }
            shown.push((new..new + new_count).collect());
            old += old_count;
            new += new_count;
        }
        text.push("\\ No newline at end of file".into());
        (text.join("\n"), shown)
    })
}

fn finding(start_line: u32, end_line: u32) -> Finding {
    Finding {
        path: "x".into(),
        start_line,
        end_line,
        severity: Severity::MustFix,
        category: Category::FunctionalCorrectness,
        title: String::new(),
        explanation: String::new(),
        example: String::new(),
        evidence: String::new(),
        replacement: None,
        rule: None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 5_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn no_input_stops_the_parser(input in nearly_a_diff()) {
        let _ = parse(&input);
        let _ = FileDiff::from_hunks("x".into(), "x".into(), FileStatus::Modified, &input);
    }

    #[test]
    fn a_comment_goes_inline_exactly_when_one_hunk_shows_all_its_lines(
        (text, shown) in patch(),
        start in 0..260_u32,
        length in prop_oneof![0..6_u32, Just(u32::MAX - 260)],
    ) {
        let file = FileDiff::from_hunks("x".into(), "x".into(), FileStatus::Modified, &text).unwrap();
        let end = start + length;
        let github_accepts = length < 100
            && shown.iter().any(|lines| (start..=end).all(|line| lines.contains(&line)));
        let expected = if github_accepts {
            Placement::Inline { start_line: start, end_line: end }
        } else {
            Placement::Summary
        };
        prop_assert_eq!(place(&finding(start, end), [&file]), expected);
    }
}

#[test]
fn reads_control_characters_in_quoted_paths() {
    let files = parse("diff --git \"a/bell\\a\\v.py\" \"b/bell\\a\\v.py\"\n").unwrap();
    assert_eq!(files[0].path, "bell\u{7}\u{b}.py");
}

use crate::diff::FileDiff;
use crate::finding::Finding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Inline { start_line: u32, end_line: u32 },
    Summary,
}

pub fn place<'a>(finding: &Finding, files: impl IntoIterator<Item = &'a FileDiff>) -> Placement {
    let (start_line, end_line) = (finding.start_line, finding.end_line);
    let mut files = files.into_iter().filter(|file| file.path == finding.path);
    if files.any(|file| takes_comment(file, start_line, end_line)) {
        Placement::Inline {
            start_line,
            end_line,
        }
    } else {
        Placement::Summary
    }
}

/// Whether a comment can stand on these lines. GitHub rejects a whole review when one comment falls
/// outside a hunk or spans two of them.
#[must_use]
pub fn takes_comment(file: &FileDiff, start_line: u32, end_line: u32) -> bool {
    let range = start_line..=end_line;
    if range.is_empty() {
        return false;
    }
    file.hunks.iter().any(|hunk| {
        let covered = hunk
            .lines
            .iter()
            .filter_map(|line| line.new_line)
            .filter(|number| range.contains(number))
            .count();
        covered == range.clone().count()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse;
    use crate::finding::{Category, Severity};

    fn finding(path: &str, start_line: u32, end_line: u32) -> Finding {
        Finding {
            path: path.into(),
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

    #[test]
    fn only_ranges_inside_one_hunk_are_inline() {
        let files = parse(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,3 @@\n a\n+b\n c\n@@ -10,2 +11,2 @@\n-x\n+y\n z\n",
        )
        .unwrap();
        let inline = |start_line, end_line| Placement::Inline {
            start_line,
            end_line,
        };
        assert_eq!(place(&finding("a", 2, 3), &files), inline(2, 3));
        assert_eq!(place(&finding("a", 12, 12), &files), inline(12, 12));
        assert_eq!(place(&finding("a", 3, 11), &files), Placement::Summary);
        assert_eq!(place(&finding("a", 7, 7), &files), Placement::Summary);
        assert_eq!(place(&finding("a", 3, 2), &files), Placement::Summary);
        assert_eq!(place(&finding("other", 2, 2), &files), Placement::Summary);
    }
}

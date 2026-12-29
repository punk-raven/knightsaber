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

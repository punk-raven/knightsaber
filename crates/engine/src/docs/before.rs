//! Works out how a file was before a change.

use std::borrow::Cow;

use knightsaber_core::diff::{FileDiff, FileStatus, LineKind, PatchKind};

use crate::review::ChangedFile;

/// The text after the change. That of a new file is in the change itself.
pub(super) fn after(file: &ChangedFile) -> Option<Cow<'_, str>> {
    if let Some(text) = &file.content {
        return Some(Cow::Borrowed(text));
    }
    let diff = &file.diff;
    let is_whole = diff.status == FileStatus::Added && diff.kind == PatchKind::Text;
    is_whole.then(|| {
        let lines = diff.hunks.iter().flat_map(|hunk| &hunk.lines);
        Cow::Owned(lines.map(|line| format!("{}\n", line.text)).collect())
    })
}

/// Returns `None` when the change does not belong to this text.
pub(super) fn before(diff: &FileDiff, content: &str) -> Option<String> {
    if diff.status == FileStatus::Added {
        return Some(String::new());
    }
    let now: Vec<&str> = content.lines().collect();
    let mut old: Vec<&str> = Vec::with_capacity(now.len());
    // How many lines of the new text are done.
    let mut done = 0;
    for hunk in &diff.hunks {
        let Some(first) = hunk.lines.iter().find_map(|line| line.new_line) else {
            // Nothing around it tells where the lines stood, unless no text is left.
            if !now.is_empty() {
                return None;
            }
            old.extend(hunk.lines.iter().map(|line| line.text.as_str()));
            continue;
        };
        let start = usize::try_from(first).ok()?.checked_sub(1)?;
        old.extend(now.get(done..start)?);
        done = start;
        for line in &hunk.lines {
            let text = line.text.trim_end_matches('\r');
            if line.kind != LineKind::Removed {
                if now.get(done)?.trim_end_matches('\r') != text {
                    return None;
                }
                done += 1;
            }
            if line.kind != LineKind::Added {
                old.push(text);
            }
        }
    }
    old.extend(now.get(done..)?);
    let mut text = old.join("\n");
    text.push('\n');
    Some(text)
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::parse;
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_old_text_comes_back_from_the_new_one() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n\
                    @@ -6,2 +6,3 @@\n six\n+new\n seven\n";
        let diff = parse(diff).unwrap().remove(0);
        let now = "one\n2\nthree\nfour\nfive\nsix\nnew\nseven\n";
        let old = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        assert_eq!(before(&diff, now).as_deref(), Some(old));
        assert_eq!(before(&diff, "something else\n"), None);
        assert_eq!(before(&diff, ""), None);
    }

    proptest! {
        #[test]
        fn a_replaced_part_comes_back(
            head in prop::collection::vec("[ab]{0,2}", 1..5),
            old in prop::collection::vec("[cd]{1,2}", 0..4),
            new in prop::collection::vec("[ef]{1,2}", 0..4),
            tail in prop::collection::vec("[ab]{0,2}", 1..5),
        ) {
            prop_assume!(!old.is_empty() || !new.is_empty());
            let text = |middle: &[String]| {
                let lines = head.iter().chain(middle).chain(&tail);
                lines.map(|line| format!("{line}\n")).collect::<String>()
            };
            let marked = |mark: &str, lines: &[String]| {
                lines.iter().map(|line| format!("{mark}{line}\n")).collect::<String>()
            };
            let around = head.len() + tail.len();
            let patch = format!(
                "@@ -1,{} +1,{} @@\n{}{}{}{}",
                around + old.len(), around + new.len(),
                marked(" ", &head), marked("-", &old), marked("+", &new), marked(" ", &tail),
            );
            let path = || "a".to_owned();
            let diff = FileDiff::from_hunks(path(), path(), FileStatus::Modified, &patch).unwrap();
            prop_assert_eq!(before(&diff, &text(&new)), Some(text(&old)));
        }
    }
}

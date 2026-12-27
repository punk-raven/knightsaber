use knightsaber_core::diff::PatchKind;

use crate::render::render_file;
use crate::review::ChangedFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReviewed {
    pub path: String,
    pub reason: &'static str,
}

#[derive(Debug, Default)]
pub struct Batch<'a> {
    pub files: Vec<&'a ChangedFile>,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct BatchPlan<'a> {
    pub batches: Vec<Batch<'a>>,
    pub not_reviewed: Vec<NotReviewed>,
}

impl Batch<'_> {
    pub fn paths(&self) -> impl Iterator<Item = &str> + Clone {
        self.files.iter().map(|file| file.diff.path.as_str())
    }
}

impl BatchPlan<'_> {
    fn leave_out(&mut self, file: &ChangedFile, reason: &'static str) {
        self.not_reviewed.push(NotReviewed {
            path: file.diff.path.clone(),
            reason,
        });
    }
}

/// Falls back to the bare change when it does not fit together with its surrounding code.
fn render_within(file: &ChangedFile, max_chars: usize) -> Option<String> {
    if file.diff.kind == PatchKind::TooLarge {
        return None;
    }
    [file.content.as_deref(), None]
        .into_iter()
        .map(|content| render_file(&file.diff, content))
        .find(|text| text.len() <= max_chars)
}

/// Every file left out is reported, so a partial review never looks like a complete one.
pub fn plan<'a>(
    files: impl IntoIterator<Item = &'a ChangedFile>,
    batch_chars: usize,
    max_batches: usize,
) -> BatchPlan<'a> {
    let mut plan = BatchPlan::default();
    for file in files {
        let Some(text) = render_within(file, batch_chars) else {
            plan.leave_out(file, "the change is too large");
            continue;
        };
        let fits = plan
            .batches
            .last()
            .is_some_and(|batch| batch.text.len() + text.len() <= batch_chars);
        if !fits {
            if plan.batches.len() == max_batches {
                plan.leave_out(file, "the pull request is over the size limit");
                continue;
            }
            plan.batches.push(Batch::default());
        }
        if let Some(batch) = plan.batches.last_mut() {
            batch.files.push(file);
            batch.text.push_str(&text);
            batch.text.push('\n');
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::diff::parse;

    fn file(path: &str, size: usize) -> ChangedFile {
        let text = "x".repeat(size);
        let diff = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+{text}\n"
        );
        ChangedFile {
            diff: parse(&diff).unwrap().remove(0),
            content: None,
            already_reviewed: false,
        }
    }

    #[test]
    fn splits_by_size_and_reports_what_was_left_out() {
        let files = [
            file("a", 300),
            file("b", 300),
            file("huge", 2000),
            file("c", 300),
            file("d", 300),
            file("e", 300),
        ];
        let plan = plan(&files, 800, 2);
        let batches: Vec<Vec<&str>> = plan
            .batches
            .iter()
            .map(|batch| batch.files.iter().map(|f| f.diff.path.as_str()).collect())
            .collect();
        assert_eq!(batches, [["a", "b"], ["c", "d"]]);
        let left_out: Vec<_> = plan.not_reviewed.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(left_out, ["huge", "e"]);
    }
}

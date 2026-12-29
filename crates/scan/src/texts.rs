use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};

use knightsaber_core::diff::{DiffLine, FileDiff, FileStatus, Hunk, LineKind, PatchKind};
use thiserror::Error;

use crate::secrets::FileKind;

/// The two versions of a file in a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// Before the change, at the commit where the branch began.
    Old,
    /// At the newest commit.
    New,
}

/// The file is there but its text cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NoText {
    #[error("it is too large or not text")]
    Unusable,
    #[error("the limit for reading files was reached")]
    LimitReached,
    #[error("it could not be loaded")]
    Failed,
}

/// Reads whole files for the scanners. The caller decides how, and sets the limit for their size.
pub trait FileTexts: Sync {
    /// Returns `Ok(None)` when this version of the repository has no such file.
    ///
    /// The path comes from a pull request, so it must never be opened on the server itself.
    fn text(
        &self,
        path: &str,
        side: Side,
    ) -> impl Future<Output = Result<Option<String>, NoText>> + Send;

    /// Lists the paths of what is directly in a folder at the newest commit. The top folder has no
    /// name. Without a list, the scanners take the worst for true.
    fn folder(&self, _folder: &str) -> impl Future<Output = Result<Vec<String>, NoText>> + Send {
        async { Err(NoText::Failed) }
    }
}

/// Gives a file the added lines that GitHub left out because its patch is too long.
///
/// A line counts as added when the old version does not have it anywhere. A file that cannot be read
/// comes back as it was, and [`find_secrets`](crate::find_secrets) then lists it as not checked.
pub async fn with_added_lines(file: &FileDiff, texts: &impl FileTexts) -> FileDiff {
    let mut whole = file.clone();
    let is_needed = file.kind == PatchKind::TooLarge
        && file.status != FileStatus::Deleted
        && !FileKind::of(&file.path).is_generated;
    if !is_needed {
        return whole;
    }
    let old = match file.status {
        FileStatus::Added => Ok(None),
        _ => texts.text(&file.old_path, Side::Old).await,
    };
    let new = texts.text(&file.path, Side::New).await;
    if let (Ok(old), Ok(Some(new))) = (old, new) {
        whole.kind = PatchKind::Text;
        whole.hunks = added_lines(old.as_deref().unwrap_or_default(), &new);
    }
    whole
}

/// Lines that follow each other share a hunk, so that a secret over several lines stays whole.
fn added_lines(old: &str, new: &str) -> Vec<Hunk> {
    let seed = RandomState::new();
    let mut known: HashMap<u64, usize> = HashMap::new();
    for line in old.lines() {
        *known.entry(seed.hash_one(line)).or_default() += 1;
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut follows = false;
    for (number, line) in (1..).zip(new.lines()) {
        if let Some(left) = known
            .get_mut(&seed.hash_one(line))
            .filter(|left| **left > 0)
        {
            *left -= 1;
            follows = false;
            continue;
        }
        if !follows {
            hunks.push(Hunk {
                section: String::new(),
                lines: Vec::new(),
            });
        }
        follows = true;
        if let Some(hunk) = hunks.last_mut() {
            hunk.lines.push(DiffLine {
                kind: LineKind::Added,
                old_line: None,
                new_line: Some(number),
                text: line.to_owned(),
            });
        }
    }
    hunks
}

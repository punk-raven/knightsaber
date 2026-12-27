//! Reads the changed files that a program looks at.

use std::collections::BTreeSet;
use std::time::Duration;

use futures_util::{StreamExt, stream};
use knightsaber_core::diff::{FileDiff, FileStatus, LineKind, PatchKind};
use tokio::time::{Instant, timeout_at};

use crate::secrets::{FileKind, is_test_or_example};
use crate::texts::{FileTexts, Side, with_added_lines};

const LOAD_TIME: Duration = Duration::from_secs(60);
const PARALLEL_FILES: usize = 4;
/// Code that people write is shorter.
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// A changed file at the newest commit.
#[derive(Debug)]
pub(super) struct ChangedFile {
    pub path: String,
    pub text: String,
    /// The text before the change, if it was asked for and there was one.
    pub old: Option<String>,
    /// The lines that the pull request adds or changes.
    pub added: BTreeSet<u32>,
    pub is_example: bool,
}

impl ChangedFile {
    pub fn line(&self, number: u32) -> Option<&str> {
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        self.text.lines().nth(index)
    }

    /// The first of these lines that the pull request adds or changes. Without lines, the whole
    /// file is meant.
    pub fn changed_line(&self, lines: Option<(u32, u32)>) -> Option<u32> {
        match lines {
            Some((start, end)) if start <= end => self.added.range(start..=end).next().copied(),
            Some(_) => None,
            None => self.added.first().copied(),
        }
    }
}

/// Whether to read the version from before the change too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Versions {
    New,
    Both,
}

/// Returns the changed files that `is_wanted` names, and the paths of those that are missing.
pub(super) async fn read(
    files: &[FileDiff],
    texts: &impl FileTexts,
    is_wanted: impl Fn(&str) -> bool,
    versions: Versions,
    max_files: usize,
) -> (Vec<ChangedFile>, Vec<String>) {
    let mut wanted: Vec<&FileDiff> = files
        .iter()
        .filter(|file| {
            let kind = FileKind::of(&file.path);
            file.status != FileStatus::Deleted
                && file.kind != PatchKind::Binary
                && !kind.is_generated
                && !kind.is_lockfile
                && is_wanted(&file.path)
        })
        .collect();
    let left_out = wanted.split_off(wanted.len().min(max_files));
    let mut missing: Vec<String> = left_out.iter().map(|file| file.path.clone()).collect();
    let until = Instant::now() + LOAD_TIME;
    let count = wanted.len();
    let wanted = &wanted;
    let mut loaded = stream::iter(0..count)
        .map(|index| async move {
            let file = wanted[index];
            let one = timeout_at(until, load(file, texts, versions)).await;
            one.ok().flatten().ok_or_else(|| file.path.clone())
        })
        .buffered(PARALLEL_FILES);
    let mut read = Vec::new();
    let mut bytes = 0;
    while let Some(file) = loaded.next().await {
        match file {
            // Nothing can be found in a file without new lines.
            Ok(file) if file.added.is_empty() => {}
            Ok(file) => {
                let size = file.text.len() + file.old.as_ref().map_or(0, String::len);
                if bytes + size > MAX_TOTAL_BYTES {
                    missing.push(file.path);
                } else {
                    bytes += size;
                    read.push(file);
                }
            }
            Err(path) => missing.push(path),
        }
    }
    (read, missing)
}

async fn load(file: &FileDiff, texts: &impl FileTexts, versions: Versions) -> Option<ChangedFile> {
    let whole = with_added_lines(file, texts).await;
    if whole.kind != PatchKind::Text {
        return None;
    }
    let text = texts.text(&file.path, Side::New).await.ok()??;
    let old = match (versions, file.status) {
        (Versions::New, _) | (_, FileStatus::Added) => None,
        (Versions::Both, _) => texts.text(&file.old_path, Side::Old).await.ok()?,
    };
    let is_short = |text: &String| text.len() <= MAX_FILE_BYTES;
    if !is_short(&text) || !old.as_ref().is_none_or(is_short) {
        return None;
    }
    let lines = whole.hunks.iter().flat_map(|hunk| &hunk.lines);
    let added = lines
        .filter(|line| line.kind == LineKind::Added)
        .filter_map(|line| line.new_line)
        .collect();
    Some(ChangedFile {
        path: file.path.clone(),
        text,
        old,
        added,
        is_example: is_test_or_example(&file.path),
    })
}

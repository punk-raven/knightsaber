//! The changes of reviewed commits, loaded from GitHub when someone opens a review. They stay in
//! memory for a while and are never stored.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use knightsaber_core::diff::{Hunk, LineKind, PatchKind};
use knightsaber_github::{CommitChanges, GitHubError, InstallationId, PatchFile, RepoClient};
use tokio::sync::{Semaphore, watch};

use crate::github_app::GitHubLink;
use crate::queue::NewReview;

/// GitHub needs a few seconds for a very large change.
const LOAD_LIMIT: Duration = Duration::from_secs(40);
const TEXT_LIMIT: Duration = Duration::from_secs(15);
/// How long one is kept. What it is compared with can change a little when a branch moves on.
const KEPT: Duration = Duration::from_secs(15 * 60);
/// Reloading the page after this asks GitHub again.
const KEPT_PROBLEM: Duration = Duration::from_secs(5);
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// More than this of one change would fill the cache, so later files are listed without their lines.
/// The texts of its files may take as much again.
const MAX_DIFF_BYTES: usize = 16 * 1024 * 1024;
/// Each can hold a large answer of GitHub in memory.
const PARALLEL_LOADS: usize = 3;
/// What a line needs besides its text.
const LINE_BYTES: usize = 48;

/// What a pull request changed up to a reviewed commit.
#[derive(Debug)]
pub(crate) struct Diff {
    pub files: Vec<PatchFile>,
    /// GitHub has more files than it lists.
    pub is_cut_off: bool,
    bytes: usize,
}

/// Why there are no changes to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffProblem {
    /// GitHub is down, slow or cannot be reached.
    NoAnswer,
    NoAccess,
    CommitGone,
    RateLimited,
}

impl DiffProblem {
    /// One plain line for the page.
    pub fn text(self) -> &'static str {
        match self {
            Self::NoAnswer => {
                "GitHub did not answer, so the changes are missing. Try again in a moment."
            }
            Self::NoAccess => {
                "knightsaber can no longer read this repository on GitHub, so the changes are missing."
            }
            Self::CommitGone => "GitHub no longer has this commit, so the changes are missing.",
            Self::RateLimited => {
                "GitHub takes no more requests from this server for now, so the changes are missing. Try again later."
            }
        }
    }
}

impl From<&GitHubError> for DiffProblem {
    fn from(error: &GitHubError) -> Self {
        match error {
            GitHubError::RateLimited { .. } => Self::RateLimited,
            GitHubError::Transport(_) | GitHubError::TooLong { .. } => Self::NoAnswer,
            GitHubError::Rejected { status, .. } if status.is_server_error() => Self::NoAnswer,
            GitHubError::Rejected { .. } | GitHubError::PrivateKey(_) | GitHubError::Address => {
                Self::NoAccess
            }
        }
    }
}

/// How far the loading of one has come.
#[derive(Debug, Clone)]
pub(crate) enum DiffState {
    Loading,
    Ready(Arc<Diff>),
    Missing(DiffProblem),
}

struct Entry {
    state: watch::Receiver<DiffState>,
    /// When it was last asked for or, for a problem, when that came up.
    since: Instant,
    ended: Option<Instant>,
    /// Whole files that someone unfolded lines of, by the hash of their content.
    texts: HashMap<String, Arc<str>>,
}

#[derive(Clone)]
pub(crate) struct Diffs {
    github: GitHubLink,
    /// By the number of the review, whose commit never changes.
    entries: Arc<Mutex<HashMap<i64, Entry>>>,
    loads: Arc<Semaphore>,
}

impl Diffs {
    pub fn new(github: GitHubLink) -> Self {
        Self {
            github,
            entries: Arc::default(),
            loads: Arc::new(Semaphore::new(PARALLEL_LOADS)),
        }
    }

    /// Returns how far it is, and begins to load it if nobody has. Never waits for GitHub.
    pub fn open(&self, id: i64, review: &NewReview) -> DiffState {
        self.follow(id, review).borrow().clone()
    }

    /// Like [`Self::open`], but gives GitHub some time to answer.
    pub async fn wait(&self, id: i64, review: &NewReview, time: Duration) -> DiffState {
        let mut state = self.follow(id, review);
        let ended = state.wait_for(|state| !matches!(state, DiffState::Loading));
        match tokio::time::timeout(time, ended).await {
            Ok(Ok(state)) => state.clone(),
            // The task that loaded it is gone without a result.
            Ok(Err(_)) => DiffState::Missing(DiffProblem::NoAnswer),
            Err(_) => DiffState::Loading,
        }
    }

    fn follow(&self, id: i64, review: &NewReview) -> watch::Receiver<DiffState> {
        let mut entries = self.entries();
        let now = Instant::now();
        entries.retain(|_, entry| entry.is_fresh(now));
        if let Some(entry) = entries.get_mut(&id) {
            entry.since = now;
            return entry.state.clone();
        }
        let (sender, state) = watch::channel(DiffState::Loading);
        let entry = Entry {
            state: state.clone(),
            since: now,
            ended: None,
            texts: HashMap::new(),
        };
        entries.insert(id, entry);
        drop(entries);
        let (diffs, review) = (self.clone(), review.clone());
        tokio::spawn(async move {
            let result = diffs.load(&review).await;
            sender.send_replace(match result {
                Ok(diff) => DiffState::Ready(Arc::new(diff)),
                Err(problem) => DiffState::Missing(problem),
            });
            diffs.settle(id);
        });
        state
    }

    async fn load(&self, review: &NewReview) -> Result<Diff, DiffProblem> {
        let work = async {
            // It is never closed.
            let _permit = self.loads.acquire().await;
            let repo = self.repo(review).await?;
            let changes = repo.changes_at(review.number, &review.head_sha, &review.base_ref);
            Ok(changes.await)
        };
        let result = tokio::time::timeout(LOAD_LIMIT, work).await;
        let (error, problem) = match result {
            Ok(Ok(Ok(changes))) => return Ok(Diff::from(changes)),
            Ok(Ok(Err(error))) => {
                let problem = if error.is_not_found() {
                    DiffProblem::CommitGone
                } else {
                    DiffProblem::from(&error)
                };
                (anyhow!(error), problem)
            }
            Ok(Err((error, problem))) => (error, problem),
            Err(_) => (anyhow!("it took too long"), DiffProblem::NoAnswer),
        };
        let error = format!("{error:#}");
        let NewReview { repo, number, .. } = review;
        tracing::warn!(
            error,
            repo,
            number,
            "could not load the changes of a review"
        );
        Err(problem)
    }

    async fn repo(&self, review: &NewReview) -> Result<RepoClient, (anyhow::Error, DiffProblem)> {
        let name = review
            .repo
            .parse()
            .map_err(|error| (anyhow!("{error}"), DiffProblem::NoAccess))?;
        let github = self.github.client();
        let github = github.map_err(|error| (error.into(), DiffProblem::NoAccess))?;
        let repo = github.repo(InstallationId(review.installation_id), name);
        repo.await.map_err(|error| {
            let problem = DiffProblem::from(&error);
            (error.into(), problem)
        })
    }

    /// Returns a whole file of the reviewed commit, or nothing when GitHub does not hand it out.
    /// It is kept as long as the changes. A missing one is asked for again the next time.
    pub async fn text(&self, id: i64, review: &NewReview, file: &PatchFile) -> Option<Arc<str>> {
        if file.blob_sha.is_empty() {
            return None;
        }
        let kept = |entry: &Entry| entry.texts.get(&file.blob_sha).cloned();
        if let Some(text) = self.entries().get(&id).and_then(kept) {
            return Some(text);
        }
        let text: Arc<str> = self.read(review, file).await?.into();
        let mut entries = self.entries();
        if let Some(entry) = entries.get_mut(&id) {
            entry.keep(&file.blob_sha, &text);
            make_room(&mut entries, id);
        }
        Some(text)
    }

    async fn read(&self, review: &NewReview, file: &PatchFile) -> Option<String> {
        let read = async {
            let repo = self.repo(review).await.map_err(|(error, _)| error)?;
            anyhow::Ok(repo.file_content(&file.blob_sha).await?)
        };
        match tokio::time::timeout(TEXT_LIMIT, read).await {
            Ok(Ok(text)) => text,
            Ok(Err(error)) => {
                let error = format!("{error:#}");
                tracing::warn!(
                    error,
                    repo = review.repo,
                    "could not read a file of a review"
                );
                None
            }
            Err(_) => None,
        }
    }

    /// Notes that a load has ended, and makes room for it.
    fn settle(&self, id: i64) {
        let mut entries = self.entries();
        if let Some(entry) = entries.get_mut(&id) {
            entry.ended = Some(Instant::now());
        }
        make_room(&mut entries, id);
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<i64, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Drops what was not asked for the longest until the rest fits, but never the one in use.
fn make_room(entries: &mut HashMap<i64, Entry>, in_use: i64) {
    let mut sizes: Vec<_> = entries
        .iter()
        .map(|(id, entry)| (entry.since, *id, entry.bytes()))
        .collect();
    sizes.sort_unstable();
    let mut total: usize = sizes.iter().map(|(_, _, bytes)| bytes).sum();
    for (_, oldest, bytes) in sizes {
        if total <= MAX_CACHE_BYTES {
            break;
        }
        if bytes > 0 && oldest != in_use {
            entries.remove(&oldest);
            total -= bytes;
        }
    }
}

impl Entry {
    /// Keeps the text of a file, if need be instead of the earlier ones.
    fn keep(&mut self, blob_sha: &str, text: &Arc<str>) {
        if self.text_bytes() + text.len() > MAX_DIFF_BYTES {
            self.texts.clear();
        }
        self.texts.insert(blob_sha.to_owned(), Arc::clone(text));
    }

    fn text_bytes(&self) -> usize {
        self.texts.values().map(|text| text.len()).sum()
    }

    fn is_fresh(&self, now: Instant) -> bool {
        let Some(ended) = self.ended else {
            // A load without an end notes its own time limit, unless its task has died.
            return self.state.has_changed().is_ok();
        };
        let kept = match *self.state.borrow() {
            DiffState::Missing(_) => KEPT_PROBLEM,
            DiffState::Ready(_) | DiffState::Loading => KEPT,
        };
        now.duration_since(ended) < kept
    }

    fn bytes(&self) -> usize {
        let diff = match &*self.state.borrow() {
            DiffState::Ready(diff) => diff.bytes,
            DiffState::Loading | DiffState::Missing(_) => 0,
        };
        diff + self.text_bytes()
    }
}

impl From<CommitChanges> for Diff {
    fn from(changes: CommitChanges) -> Self {
        let CommitChanges {
            mut files,
            is_cut_off,
        } = changes;
        let mut bytes = 0;
        for file in &mut files {
            let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
            let text: usize = lines.map(|line| line.text.len() + LINE_BYTES).sum();
            bytes += file.diff.path.len() + file.diff.old_path.len() + LINE_BYTES;
            if bytes + text > MAX_DIFF_BYTES {
                file.diff.hunks = Vec::new();
                file.diff.kind = PatchKind::TooLarge;
            } else {
                bytes += text;
            }
        }
        Self {
            files,
            is_cut_off,
            bytes,
        }
    }
}

/// Lines between two parts of a change, which GitHub leaves out because they stay the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gap {
    /// The first line of it, in the old and in the new version of the file.
    pub old_start: u32,
    pub new_start: u32,
    pub length: u32,
}

/// Finds what is left out before each part of the change. What follows the last one is not known.
pub(crate) fn gaps(hunks: &[Hunk]) -> impl Iterator<Item = Option<Gap>> {
    let mut next = (1, 1);
    hunks.iter().map(move |hunk| {
        let (old_start, new_start) = next;
        let starts = |line: Option<u32>| line.unwrap_or(0);
        // A part begins with a line of both versions, unless one of them has nothing before it.
        let first = hunk.lines.first()?;
        let length = match first.kind {
            LineKind::Added => starts(first.new_line).checked_sub(new_start),
            LineKind::Context | LineKind::Removed => starts(first.old_line).checked_sub(old_start),
        };
        let last = |line: fn(&knightsaber_core::diff::DiffLine) -> Option<u32>| {
            hunk.lines.iter().rev().find_map(line)
        };
        let length = length?;
        next = (
            last(|line| line.old_line).map_or(old_start + length, |line| line + 1),
            last(|line| line.new_line).map_or(new_start + length, |line| line + 1),
        );
        (length > 0).then_some(Gap {
            old_start,
            new_start,
            length,
        })
    })
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::{FileDiff, FileStatus};

    use super::*;

    fn patch(patch: &str) -> PatchFile {
        let diff = FileDiff::from_hunks("a".into(), "a".into(), FileStatus::Modified, patch);
        PatchFile {
            diff: diff.unwrap(),
            blob_sha: "b".into(),
            version: String::new(),
        }
    }

    #[test]
    fn what_is_left_out_is_counted_in_both_versions() {
        let file = patch("@@ -5,2 +5,3 @@\n a\n+b\n c\n@@ -20 +21,0 @@\n-x\n@@ -30,0 +31 @@\n+y");
        let found: Vec<_> = gaps(&file.diff.hunks).collect();
        let gap = |old_start, new_start, length| {
            Some(Gap {
                old_start,
                new_start,
                length,
            })
        };
        assert_eq!(found, [gap(1, 1, 4), gap(7, 8, 13), gap(21, 21, 10)]);
        let new = patch("@@ -0,0 +1 @@\n+a");
        assert_eq!(gaps(&new.diff.hunks).collect::<Vec<_>>(), [None]);
    }

    #[test]
    fn a_huge_change_keeps_its_list_of_files_but_not_all_lines() {
        let line = "x".repeat(MAX_DIFF_BYTES / 2);
        let files = (0..3).map(|_| patch(&format!("@@ -0,0 +1 @@\n+{line}")));
        let diff = Diff::from(CommitChanges {
            files: files.collect(),
            is_cut_off: false,
        });
        let kinds: Vec<_> = diff.files.iter().map(|file| file.diff.kind).collect();
        let large = PatchKind::TooLarge;
        assert_eq!(kinds, [PatchKind::Text, large, large]);
        assert!(diff.bytes <= MAX_DIFF_BYTES);
    }

    fn entry(since: Instant) -> Entry {
        Entry {
            state: watch::channel(DiffState::Loading).1,
            since,
            ended: None,
            texts: HashMap::new(),
        }
    }

    #[test]
    fn the_texts_of_one_change_stay_within_their_limit() {
        let mut entry = entry(Instant::now());
        let text: Arc<str> = "x".repeat(MAX_DIFF_BYTES / 2).into();
        entry.keep("a", &text);
        entry.keep("b", &text);
        assert_eq!(entry.bytes(), MAX_DIFF_BYTES);
        entry.keep("c", &text);
        assert_eq!(entry.bytes(), text.len());
        assert!(entry.texts.contains_key("c"));
    }

    #[test]
    fn texts_make_room_by_dropping_what_was_not_used_the_longest() {
        let start = Instant::now();
        let text: Arc<str> = "x".repeat(MAX_DIFF_BYTES).into();
        let mut entries = HashMap::new();
        // The first one is the oldest, but it is in use.
        for id in 0..6 {
            let mut entry = entry(start + Duration::from_secs(id));
            entry.keep("a", &text);
            entries.insert(id.cast_signed(), entry);
        }
        make_room(&mut entries, 0);
        let mut left: Vec<_> = entries.into_keys().collect();
        left.sort_unstable();
        assert_eq!(left, [0, 3, 4, 5]);
    }
}

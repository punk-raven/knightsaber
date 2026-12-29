//! Reads from GitHub what the scanners need, within firm limits.

use std::time::Duration;

use knightsaber_core::diff::FileDiff;
use knightsaber_github::{BranchCommits, LimitedReads, ReadError, ReadLimits};
use knightsaber_scan::{FileTexts, History, NoText, Side};

use super::Subject;
use super::store::Searched;

/// Covers the reading of the commits, which the search for secrets waits for, and its own reading.
const TEXT_TIME: Duration = Duration::from_secs(120);

/// The commits of a pull request, as far as GitHub told them.
pub(super) struct Branch<'a> {
    subject: Subject<'a>,
    reads: LimitedReads<'a>,
    /// Missing when they could not be listed.
    commits: Option<BranchCommits>,
}

impl<'a> Branch<'a> {
    pub async fn read(subject: Subject<'a>) -> Self {
        let Subject { job, repo, .. } = subject;
        let reads = repo.limited(ReadLimits::default());
        let commits = reads
            .branch_commits(job.number, &job.head_sha, &job.base_ref)
            .await;
        let commits = commits.inspect_err(|error| {
            tracing::warn!(%error, "scanning without the commits of the pull request");
        });
        Self {
            subject,
            reads,
            commits: commits.ok(),
        }
    }

    pub fn commits(&self) -> &[String] {
        self.commits
            .as_ref()
            .map_or(&[], |branch| branch.commits.as_slice())
    }

    /// Whole files, with a limit of their own. The time starts now.
    pub fn texts(&self) -> RepoTexts<'_> {
        let limits = ReadLimits {
            time: TEXT_TIME,
            ..ReadLimits::default()
        };
        RepoTexts {
            reads: self.subject.repo.limited(limits),
            old: self.commits.as_ref().map(|branch| &*branch.merge_base),
            new: &self.subject.job.head_sha,
        }
    }

    /// Whether the change as a whole is that of the only commit.
    pub fn is_single(&self) -> bool {
        self.commits.as_ref().is_some_and(|branch| {
            branch.commits.len() == 1 && branch.merges == 0 && branch.unlisted == 0
        })
    }

    /// Reads the changes of the commits that were not searched yet. Also returns the commits that
    /// the scanner then sees whole.
    pub async fn history(&self, searched: &Searched) -> (History, Vec<String>) {
        let Some(branch) = &self.commits else {
            return (History::Unknown, Vec::new());
        };
        let known = |files: Vec<FileDiff>, not_read| History::Known {
            files,
            not_read,
            merges: branch.merges,
        };
        let new: Vec<String> = branch
            .commits
            .iter()
            .filter(|commit| !searched.has(commit))
            .cloned()
            .collect();
        if self.is_single() && !self.subject.is_cut_off {
            return (known(Vec::new(), 0), new);
        }
        let patches = self.reads.commit_patches(&new).await;
        if let Some(error) = &patches.error {
            tracing::warn!(%error, not_read = patches.not_read, "some commits were not read");
        }
        let not_read = patches.not_read + branch.unlisted;
        (known(patches.files, not_read), patches.read)
    }
}

/// The files of a repository before and after a pull request.
pub(super) struct RepoTexts<'a> {
    reads: LimitedReads<'a>,
    /// Missing when nobody knows where the branch began.
    old: Option<&'a str>,
    new: &'a str,
}

impl FileTexts for RepoTexts<'_> {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        let commit = match side {
            Side::New => self.new,
            // "No such file" would make everything in it look new.
            Side::Old => self.old.ok_or(NoText::Failed)?,
        };
        self.reads.text(commit, path).await.map_err(why_missing)
    }

    async fn folder(&self, folder: &str) -> Result<Vec<String>, NoText> {
        let listed = self.reads.folder(self.new, folder).await;
        listed.map_err(why_missing)
    }
}

fn why_missing(error: ReadError) -> NoText {
    match error {
        ReadError::LimitReached => NoText::LimitReached,
        ReadError::Unusable => NoText::Unusable,
        ReadError::GitHub(error) => {
            tracing::warn!(%error, "a file could not be read for the scanners");
            NoText::Failed
        }
    }
}

//! Reads files and commits of a pull request for the scanners. Anyone who can open a pull request
//! decides how much there is, so every read counts towards firm limits.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use knightsaber_core::diff::FileDiff;
use reqwest::header::{HeaderMap, LINK};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::time::{Instant, timeout_at};

use crate::app::{GitHubError, PAGE_SIZE, RepoClient};
use crate::compare::Pull;
use crate::pull_request::{FolderEntry, ListedFile, PatchFile, in_address, raw};

/// Pages of commits that are listed, which takes one request for each.
const MAX_COMMIT_PAGES: usize = 5;
/// GitHub lists no more files of one commit and does not say so.
const MAX_FILES_OF_COMMIT: usize = 3_000;
const PARALLEL_COMMITS: usize = 4;

/// What one [`LimitedReads`] may use up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    /// Commits whose changes are read.
    pub commits: usize,
    /// Repeated attempts of a request do not count.
    pub requests: usize,
    /// One file, or one page of a list.
    pub response_bytes: usize,
    /// Everything together.
    pub total_bytes: usize,
    pub time: Duration,
}

impl Default for ReadLimits {
    /// The lock files of large projects have a few megabytes. An installation has at least 5,000
    /// requests an hour for everything.
    fn default() -> Self {
        Self {
            commits: 50,
            requests: 150,
            response_bytes: 10 * 1024 * 1024,
            total_bytes: 64 * 1024 * 1024,
            time: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Error)]
pub enum ReadError {
    #[error("the limit for requests, data or time was reached")]
    LimitReached,
    #[error("the content is too large or cannot be read")]
    Unusable,
    #[error(transparent)]
    GitHub(#[from] GitHubError),
}

impl ReadError {
    /// Whether the next request would most likely fail too.
    fn ends_reading(&self) -> bool {
        match self {
            Self::LimitReached => true,
            Self::Unusable => false,
            Self::GitHub(error) => error.is_transient(),
        }
    }
}

/// The commits that a pull request adds to its base branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCommits {
    /// The commit where the branch began. It has the old versions of the changed files.
    pub merge_base: String,
    /// The oldest first, without merges.
    pub commits: Vec<String>,
    /// Commits that merge another branch. GitHub shows everything from that branch as their change,
    /// so nobody can tell what they add themselves.
    pub merges: usize,
    /// Commits beyond the number that is listed.
    pub unlisted: usize,
}

/// What single commits changed.
#[derive(Debug, Default)]
pub struct CommitPatches {
    /// One entry for each file in each commit, so a path can be there many times.
    pub files: Vec<FileDiff>,
    /// The commits that were read whole.
    pub read: Vec<String>,
    /// How many of the wanted commits were read in part or not at all.
    pub not_read: usize,
    /// The first reason for that, unless there were just too many commits.
    pub error: Option<ReadError>,
}

/// Reads from one repository until a limit is reached.
pub struct LimitedReads<'a> {
    repo: &'a RepoClient,
    limits: ReadLimits,
    deadline: Instant,
    requests: AtomicUsize,
    bytes: AtomicUsize,
}

impl RepoClient {
    /// The time starts now.
    #[must_use]
    pub fn limited(&self, limits: ReadLimits) -> LimitedReads<'_> {
        LimitedReads {
            repo: self,
            limits,
            deadline: Instant::now() + limits.time,
            requests: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
        }
    }
}

impl LimitedReads<'_> {
    pub(crate) fn repo(&self) -> &RepoClient {
        self.repo
    }

    /// Returns the text of a file at a commit, or `None` when the commit has no such file.
    pub async fn text(&self, commit: &str, path: &str) -> Result<Option<String>, ReadError> {
        // Git has no such paths, and in an address they would lead somewhere else.
        if path.split('/').any(|part| ["", ".", ".."].contains(&part)) {
            return Ok(None);
        }
        let request = self
            .repo
            .request(Method::GET, &format!("/contents/{}", in_address(path)))
            .query(&[("ref", commit)])
            .headers(raw());
        match self.get("reading a file of a commit", request).await {
            Err(ReadError::GitHub(error)) if error.is_not_found() => Ok(None),
            response => {
                let text = String::from_utf8(response?.1);
                text.map(Some).map_err(|_| ReadError::Unusable)
            }
        }
    }

    /// Lists the paths of what is directly in a folder at a commit. The top folder has no name.
    pub async fn folder(&self, commit: &str, folder: &str) -> Result<Vec<String>, ReadError> {
        /// GitHub lists no more and does not say so.
        const MAX_ENTRIES: usize = 1_000;
        let request = self
            .repo
            .request(Method::GET, &format!("/contents/{}", in_address(folder)))
            .query(&[("ref", commit)]);
        let (_, entries): (_, Vec<FolderEntry>) = self
            .get_json("listing a folder of a commit", request)
            .await?;
        if entries.len() >= MAX_ENTRIES {
            return Err(ReadError::Unusable);
        }
        Ok(entries.into_iter().map(|entry| entry.path).collect())
    }

    /// Lists what the pull request adds to `base_ref` up to `head_sha`.
    pub async fn branch_commits(
        &self,
        number: i64,
        head_sha: &str,
        base_ref: &str,
    ) -> Result<BranchCommits, ReadError> {
        // The commit that GitHub notes as base can be older than what was merged from there since,
        // and commits of other people would then count as part of this pull request.
        let branch = self.commits_between(base_ref, head_sha).await?;
        if branch.merge_base != head_sha {
            return Ok(branch);
        }
        // The branch itself contains the commit once it is merged.
        let request = self.repo.pull_request_at(number);
        let (_, pull): (_, Pull) = self.get_json("reading the pull request", request).await?;
        let branch = self.commits_between(&pull.base.sha, head_sha).await?;
        // Every pull request has commits, so an empty list must not pass for an answer.
        if branch.merge_base == head_sha {
            return Err(ReadError::Unusable);
        }
        Ok(branch)
    }

    async fn commits_between(
        &self,
        base: &str,
        head_sha: &str,
    ) -> Result<BranchCommits, ReadError> {
        #[derive(Deserialize)]
        struct Comparison {
            merge_base_commit: Commit,
            total_commits: usize,
            commits: Vec<Commit>,
        }
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
            #[serde(default)]
            parents: Vec<Parent>,
        }
        #[derive(Deserialize)]
        struct Parent {}

        let path = format!("/compare/{}...{head_sha}", in_address(base));
        let mut merge_base = String::new();
        let mut total = 0;
        let mut listed = Vec::new();
        for page in 1..=MAX_COMMIT_PAGES {
            let request = self
                .repo
                .request(Method::GET, &path)
                .query(&[("per_page", PAGE_SIZE), ("page", page)]);
            let (headers, comparison): (_, Comparison) =
                self.get_json("listing commits", request).await?;
            merge_base = comparison.merge_base_commit.sha;
            total = comparison.total_commits;
            listed.extend(comparison.commits);
            if !has_next_page(&headers) {
                break;
            }
        }
        let unlisted = total.saturating_sub(listed.len());
        let (merges, commits): (Vec<_>, Vec<_>) =
            (listed.into_iter()).partition(|commit| commit.parents.len() > 1);
        Ok(BranchCommits {
            merge_base,
            commits: commits.into_iter().map(|commit| commit.sha).collect(),
            merges: merges.len(),
            unlisted,
        })
    }

    /// Reads what each of these commits changed. It never fails as a whole: what is missing is
    /// counted in the result.
    pub async fn commit_patches(&self, commits: &[String]) -> CommitPatches {
        let mut patches = CommitPatches::default();
        let mut changes = stream::iter(commits.iter().take(self.limits.commits).cloned())
            .map(|sha| async move {
                let changes = self.changes_of(&sha).await;
                (sha, changes)
            })
            .buffered(PARALLEL_COMMITS);
        while let Some((sha, (mut files, error))) = changes.next().await {
            patches.files.append(&mut files);
            let Some(error) = error else {
                patches.read.push(sha);
                continue;
            };
            let is_over = error.ends_reading();
            patches.error.get_or_insert(error);
            if is_over {
                break;
            }
        }
        patches.not_read = commits.len() - patches.read.len();
        patches
    }

    /// Also returns the files that came before an error.
    async fn changes_of(&self, sha: &str) -> (Vec<FileDiff>, Option<ReadError>) {
        #[derive(Deserialize)]
        struct Commit {
            #[serde(default)]
            files: Vec<ListedFile>,
        }
        let mut files = Vec::new();
        for page in 1.. {
            let request = self
                .repo
                .request(Method::GET, &format!("/commits/{sha}"))
                .query(&[("page", page)]);
            let (headers, commit): (_, Commit) =
                match self.get_json("reading a commit", request).await {
                    Ok(answer) => answer,
                    Err(error) => return (files, Some(error)),
                };
            files.extend((commit.files.into_iter()).map(|file| PatchFile::from(file).diff));
            if files.len() >= MAX_FILES_OF_COMMIT {
                return (files, Some(ReadError::Unusable));
            }
            if !has_next_page(&headers) {
                break;
            }
        }
        (files, None)
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        action: &'static str,
        request: RequestBuilder,
    ) -> Result<(HeaderMap, T), ReadError> {
        let (headers, body) = self.get(action, request).await?;
        let answer = serde_json::from_slice(&body).map_err(|_| ReadError::Unusable)?;
        Ok((headers, answer))
    }

    pub(crate) async fn get(
        &self,
        action: &'static str,
        request: RequestBuilder,
    ) -> Result<(HeaderMap, Vec<u8>), ReadError> {
        if self.requests.fetch_add(1, Ordering::Relaxed) >= self.limits.requests {
            return Err(ReadError::LimitReached);
        }
        let answer = async {
            let mut response = self.repo.send(action, request).await?;
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(GitHubError::from)? {
                if body.len() + chunk.len() > self.limits.response_bytes {
                    return Err(ReadError::Unusable);
                }
                let before = self.bytes.fetch_add(chunk.len(), Ordering::Relaxed);
                if before + chunk.len() > self.limits.total_bytes {
                    return Err(ReadError::LimitReached);
                }
                body.extend_from_slice(&chunk);
            }
            Ok((response.headers().clone(), body))
        };
        timeout_at(self.deadline, answer)
            .await
            .unwrap_or(Err(ReadError::LimitReached))
    }
}

fn has_next_page(headers: &HeaderMap) -> bool {
    let links = headers.get(LINK).and_then(|links| links.to_str().ok());
    links.is_some_and(|links| links.contains("rel=\"next\""))
}

//! Reads what a pull request changed up to one of its commits, also when it has moved on since.

use reqwest::Method;
use serde::Deserialize;

use crate::app::{GitHubError, RepoClient};
use crate::pull_request::{ListedFile, PatchFile};

/// The changes that a pull request made up to a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitChanges {
    pub files: Vec<PatchFile>,
    /// GitHub has more files than it lists.
    pub is_cut_off: bool,
}

/// For an older commit, GitHub lists no more than this and does not say so.
const MAX_COMPARED_FILES: usize = 300;

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Pull {
    head: Commit,
    base: Base,
    changed_files: usize,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Commit {
    sha: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Base {
    sha: String,
    r#ref: String,
}

impl RepoClient {
    /// Lists what the pull request changed when `head_sha` was its newest commit and it was to be
    /// merged into `base_ref`.
    ///
    /// # Errors
    ///
    /// Returns an error for which [`GitHubError::is_not_found`] holds when the repository or the
    /// commit is gone.
    pub async fn changes_at(
        &self,
        number: i64,
        head_sha: &str,
        base_ref: &str,
    ) -> Result<CommitChanges, GitHubError> {
        let pull = self.commits_of(number).await?;
        if pull.head.sha == head_sha && pull.base.r#ref == base_ref {
            let files = self.changed_files(number).await?;
            // Someone may have pushed while the pages were read.
            if self.commits_of(number).await? == pull {
                let is_cut_off = files.len() < pull.changed_files;
                return Ok(CommitChanges { files, is_cut_off });
            }
        }
        // The branch itself contains the commit once it is merged, and would then show no changes.
        let base = if pull.base.r#ref == base_ref {
            &pull.base.sha
        } else {
            base_ref
        };
        self.compare(base, head_sha).await
    }

    async fn commits_of(&self, number: i64) -> Result<Pull, GitHubError> {
        let request = self.request(Method::GET, &format!("/pulls/{number}"));
        let response = self.send("reading the pull request", request).await?;
        Ok(response.json().await?)
    }

    async fn compare(&self, base: &str, head_sha: &str) -> Result<CommitChanges, GitHubError> {
        #[derive(Deserialize)]
        struct Comparison {
            #[serde(default)]
            files: Vec<ListedFile>,
        }
        // The other characters that a branch can contain are encoded with the whole address.
        let base = base
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23");
        // The files come with the first page of commits, however few those are.
        let request = self
            .request(Method::GET, &format!("/compare/{base}...{head_sha}"))
            .query(&[("per_page", "1")]);
        let response = self.send("comparing two commits", request).await?;
        let comparison: Comparison = response.json().await?;
        let files: Vec<_> = comparison.files.into_iter().map(PatchFile::from).collect();
        let is_cut_off = files.len() >= MAX_COMPARED_FILES;
        Ok(CommitChanges { files, is_cut_off })
    }
}

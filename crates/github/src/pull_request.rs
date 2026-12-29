use std::collections::HashMap;

use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::serde::rfc3339;

use crate::app::{GitHubError, RepoClient, is_name};

pub(crate) const CHECK_NAME: &str = "knightsaber";
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_LISTED_FILES: usize = 3_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct CheckRunId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(transparent)]
pub struct CommentId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestInfo {
    pub title: String,
    pub description: String,
    pub head_sha: String,
    /// The branch it comes from.
    pub head_ref: String,
    /// The branch it is to be merged into.
    pub base_ref: String,
    pub base_sha: String,
    /// It comes from another repository, or from one that was deleted. Such code must never run.
    pub is_fork: bool,
    /// Of the repository that it is to be merged into.
    pub default_branch: String,
    pub is_open: bool,
    pub is_merged: bool,
    /// Missing until it is merged.
    pub merge: Option<Merge>,
    pub is_draft: bool,
    /// Every changed file, including those that GitHub does not list.
    pub changed_files: usize,
    /// Missing when the account was deleted.
    pub author: Option<Author>,
}

/// How a pull request got into its base branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merge {
    pub at: OffsetDateTime,
    /// The state of the base branch right after it.
    pub commit: String,
}

/// Who opened a pull request, as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub login: String,
    pub is_bot: bool,
    /// GitHub names the author as owner, member or collaborator. It leaves out members of an
    /// organization who keep their membership private, so `false` proves nothing.
    pub is_known_member: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchFile {
    pub diff: FileDiff,
    /// Empty when GitHub does not name it.
    pub blob_sha: String,
    /// Changes with the content of the file and with what the pull request shows of it.
    /// Empty when GitHub does not name the content.
    pub version: String,
}

/// A file read from a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchFile {
    Missing,
    /// Larger than the limit, or not text.
    Unusable,
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub body: String,
}

/// A comment on a line that is on GitHub already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineComment {
    pub id: CommentId,
    /// Where a browser shows it.
    pub url: Option<String>,
    pub body: String,
    /// The commented code is no longer part of the diff.
    pub is_outdated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckConclusion {
    Success,
    Neutral,
    Cancelled,
}

/// A file or folder. The hash of a file changes with its content.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FolderEntry {
    pub path: String,
    pub sha: String,
}

/// Everything in a commit, also in its folders.
#[derive(Deserialize)]
pub(crate) struct Tree {
    pub tree: Vec<FolderEntry>,
    /// GitHub ends the list of a huge repository early.
    #[serde(default)]
    pub truncated: bool,
}

/// Files of a commit, each with a hash that changes with its content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Versions {
    pub files: HashMap<String, String>,
    /// GitHub ends the list of a huge repository early. Then a file can be there without being here.
    pub is_complete: bool,
}

impl RepoClient {
    pub async fn pull_request(&self, number: i64) -> Result<PullRequestInfo, GitHubError> {
        #[derive(Deserialize)]
        struct Pull {
            title: String,
            body: Option<String>,
            state: String,
            draft: bool,
            #[serde(default)]
            merged: bool,
            #[serde(default, with = "rfc3339::option")]
            merged_at: Option<OffsetDateTime>,
            merge_commit_sha: Option<String>,
            changed_files: usize,
            head: Head,
            base: Base,
            user: Option<Account>,
            #[serde(default)]
            author_association: String,
        }
        #[derive(Deserialize)]
        struct Head {
            sha: String,
            r#ref: String,
            /// Missing when it was deleted.
            repo: Option<Repo>,
        }
        #[derive(Deserialize)]
        struct Base {
            #[serde(default)]
            sha: String,
            r#ref: String,
            repo: Option<Repo>,
        }
        #[derive(Deserialize)]
        struct Repo {
            id: i64,
            default_branch: String,
        }
        let request = self.request(Method::GET, &format!("/pulls/{number}"));
        let response = self.send("reading the pull request", request).await?;
        let pull: Pull = response.json().await?;
        // A repository that is missing never counts as the same one.
        let is_same = match (&pull.head.repo, &pull.base.repo) {
            (Some(head), Some(base)) => head.id == base.id,
            _ => false,
        };
        Ok(PullRequestInfo {
            title: pull.title,
            description: pull.body.unwrap_or_default(),
            head_sha: pull.head.sha,
            head_ref: pull.head.r#ref,
            base_ref: pull.base.r#ref,
            base_sha: pull.base.sha,
            is_fork: !is_same,
            default_branch: pull
                .base
                .repo
                .map(|repo| repo.default_branch)
                .unwrap_or_default(),
            is_open: pull.state == "open",
            is_merged: pull.merged,
            // The commit alone proves nothing: before the merge, it is one that GitHub tries out.
            merge: pull
                .merged_at
                .zip(pull.merge_commit_sha)
                .map(|(at, commit)| Merge { at, commit }),
            is_draft: pull.draft,
            changed_files: pull.changed_files,
            author: pull
                .user
                .map(|user| user.into_author(&pull.author_association)),
        })
    }

    /// Whether this person can push, also through a team or as a member of the organization.
    ///
    /// `GET /collaborators/{login}` is no substitute. It denies members who have access only
    /// through their organization.
    pub async fn can_write(&self, login: &str) -> Result<bool, GitHubError> {
        #[derive(Deserialize)]
        struct Access {
            /// GitHub also reports custom and newer roles as one of the older ones here.
            permission: String,
        }
        if !is_name(login) {
            return Ok(false);
        }
        let path = format!("/collaborators/{login}/permission");
        let request = self.request(Method::GET, &path);
        match self.send("looking up a permission", request).await {
            Ok(response) => {
                let access: Access = response.json().await?;
                Ok(["admin", "write"].contains(&access.permission.as_str()))
            }
            Err(error) if error.is_not_found() => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Lists the changed files, up to the 3,000 that GitHub provides.
    pub async fn changed_files(&self, number: i64) -> Result<Vec<PatchFile>, GitHubError> {
        let listed: Vec<ListedFile> = self
            .list_up_to(
                MAX_LISTED_FILES,
                "listing changed files",
                &format!("/pulls/{number}/files"),
            )
            .await?;
        Ok(listed.into_iter().map(PatchFile::from).collect())
    }

    /// Returns `None` for content that GitHub does not serve, is too large or is not text.
    pub async fn file_content(&self, blob_sha: &str) -> Result<Option<String>, GitHubError> {
        let request = self
            .request(Method::GET, &format!("/git/blobs/{blob_sha}"))
            .headers(raw());
        match self.send("reading a file", request).await {
            // For example, a submodule points to a commit in another repository.
            Err(GitHubError::Rejected { status, .. }) if status.is_client_error() => Ok(None),
            response => read_text(response?, MAX_FILE_BYTES).await,
        }
    }

    pub async fn branch_file(
        &self,
        branch: &str,
        path: &str,
        max_bytes: usize,
    ) -> Result<BranchFile, GitHubError> {
        let request = self
            .request(Method::GET, &format!("/contents/{}", in_address(path)))
            .query(&[("ref", branch)])
            .headers(raw());
        let response = match self
            .send("reading a file of the base branch", request)
            .await
        {
            Err(error) if error.is_not_found() => return Ok(BranchFile::Missing),
            response => response?,
        };
        let text = read_text(response, max_bytes).await?;
        Ok(text.map_or(BranchFile::Unusable, BranchFile::Text))
    }

    /// Returns the newest commit of the default branch, or `None` for an empty repository.
    pub async fn default_commit(&self) -> Result<Option<String>, GitHubError> {
        self.newest_commit(None).await
    }

    /// Returns the newest commit of a branch, or `None` when there is no such branch.
    pub async fn branch_commit(&self, branch: &str) -> Result<Option<String>, GitHubError> {
        match self.newest_commit(Some(branch)).await {
            Err(error) if error.is_not_found() => Ok(None),
            result => result,
        }
    }

    /// Without a branch, GitHub lists the default one.
    async fn newest_commit(&self, branch: Option<&str>) -> Result<Option<String>, GitHubError> {
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        let request = self
            .request(Method::GET, "/commits")
            .query(&[("per_page", "1")])
            .query(&branch.map(|branch| [("sha", branch)]));
        match self.send("reading a branch", request).await {
            Err(GitHubError::Rejected { status, .. }) if status == StatusCode::CONFLICT => Ok(None),
            response => {
                let commits: Vec<Commit> = response?.json().await?;
                Ok(commits.into_iter().next().map(|commit| commit.sha))
            }
        }
    }

    /// Lists what is directly in a folder of the default branch, and nothing for a missing one.
    pub async fn folder(&self, folder: &str) -> Result<Vec<FolderEntry>, GitHubError> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Listing {
            Folder(Vec<FolderEntry>),
            /// A file, a link or a submodule, so there is no such folder.
            Other {},
        }
        let request = self.request(Method::GET, &format!("/contents/{}", in_address(folder)));
        match self.send("listing a folder", request).await {
            Err(error) if error.is_not_found() => Ok(Vec::new()),
            response => match response?.json().await? {
                Listing::Folder(entries) => Ok(entries),
                Listing::Other {} => Ok(Vec::new()),
            },
        }
    }

    pub(crate) fn all_files(&self, commit: &str) -> RequestBuilder {
        self.request(Method::GET, &format!("/git/trees/{commit}"))
            .query(&[("recursive", "1")])
    }

    /// Lists the wanted files of a commit, each with its version.
    pub async fn versions(
        &self,
        commit: &str,
        is_wanted: impl Fn(&str) -> bool,
    ) -> Result<Versions, GitHubError> {
        let response = self
            .send("listing the files", self.all_files(commit))
            .await?;
        let Tree { tree, truncated } = response.json().await?;
        let wanted = tree.into_iter();
        let wanted = wanted.filter(|entry| is_wanted(&entry.path));
        Ok(Versions {
            files: wanted.map(|entry| (entry.path, entry.sha)).collect(),
            is_complete: !truncated,
        })
    }

    /// Lists every folder of the default branch. GitHub ends the list of a huge repository early.
    pub async fn all_folders(&self) -> Result<Vec<String>, GitHubError> {
        #[derive(Deserialize)]
        struct Tree {
            tree: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            path: String,
            #[serde(rename = "type")]
            kind: String,
        }
        let Some(commit) = self.default_commit().await? else {
            return Ok(Vec::new());
        };
        let request = self
            .request(Method::GET, &format!("/git/trees/{commit}"))
            .query(&[("recursive", "1")]);
        let response = self.send("listing the folders", request).await?;
        let Tree { tree } = response.json().await?;
        let folders = tree.into_iter().filter(|entry| entry.kind == "tree");
        Ok(folders.map(|entry| entry.path).collect())
    }

    /// `external_id` lets [`Self::unfinished_check`] find the check again.
    pub async fn start_check(
        &self,
        head_sha: &str,
        external_id: &str,
    ) -> Result<CheckRunId, GitHubError> {
        self.create(
            "starting the check",
            "/check-runs",
            &json!({
                "name": CHECK_NAME,
                "head_sha": head_sha,
                "external_id": external_id,
                "status": "in_progress",
            }),
        )
        .await
        .map(CheckRunId)
    }

    pub async fn unfinished_check(
        &self,
        head_sha: &str,
        external_id: &str,
    ) -> Result<Option<CheckRunId>, GitHubError> {
        #[derive(Deserialize)]
        struct Page {
            check_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            id: CheckRunId,
            external_id: Option<String>,
            status: String,
        }
        let request = self
            .request(Method::GET, &format!("/commits/{head_sha}/check-runs"))
            .query(&[
                ("check_name", CHECK_NAME),
                ("filter", "all"),
                ("per_page", "100"),
            ]);
        let response = self.send("listing checks", request).await?;
        let page: Page = response.json().await?;
        let is_wanted = |run: &Run| {
            run.status != "completed" && run.external_id.as_deref() == Some(external_id)
        };
        Ok(page
            .check_runs
            .into_iter()
            .find(is_wanted)
            .map(|run| run.id))
    }

    /// Shows why a check is still open.
    pub async fn explain_check(
        &self,
        check: CheckRunId,
        title: &str,
        summary: &str,
    ) -> Result<(), GitHubError> {
        let request = self
            .request(Method::PATCH, &format!("/check-runs/{}", check.0))
            .json(&json!({
                "status": "in_progress",
                "output": {"title": title, "summary": summary},
            }));
        self.send("updating the check", request).await?;
        Ok(())
    }

    pub async fn finish_check(
        &self,
        check: CheckRunId,
        conclusion: CheckConclusion,
        title: &str,
        summary: &str,
    ) -> Result<(), GitHubError> {
        let request = self
            .request(Method::PATCH, &format!("/check-runs/{}", check.0))
            .json(&json!({
                "status": "completed",
                "conclusion": conclusion,
                "output": {"title": title, "summary": summary},
            }));
        self.send("finishing the check", request).await?;
        Ok(())
    }

    pub async fn post_comment(&self, number: i64, body: &str) -> Result<CommentId, GitHubError> {
        self.create(
            "posting the summary",
            &format!("/issues/{number}/comments"),
            &json!({"body": body}),
        )
        .await
        .map(CommentId)
    }

    /// Returns false when someone has deleted the comment, or when it belongs to an App that was used
    /// before this one.
    pub async fn edit_comment(&self, comment: CommentId, body: &str) -> Result<bool, GitHubError> {
        let request = self
            .request(Method::PATCH, &format!("/issues/comments/{}", comment.0))
            .json(&json!({"body": body}));
        match self.send("updating the summary", request).await {
            Ok(_) => Ok(true),
            Err(GitHubError::Rejected { status, .. })
                if [StatusCode::NOT_FOUND, StatusCode::FORBIDDEN].contains(&status) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether this client has written it and ended it with this marker. Without a known login, any
    /// bot counts.
    fn has_written(&self, posted: &Posted, marker: &str) -> bool {
        let is_own = posted.user.as_ref().is_some_and(|user| match self.login() {
            Some(login) => user.login == login,
            None => user.is_bot(),
        });
        let mut body = posted.body.iter();
        is_own && body.any(|body| body.ends_with(marker))
    }

    /// Finds a comment on the pull request that this client ended with this marker.
    pub async fn marked_comment(
        &self,
        number: i64,
        marker: &str,
    ) -> Result<Option<CommentId>, GitHubError> {
        let path = format!("/issues/{number}/comments");
        let comments: Vec<Posted> = self.list("listing comments", &path).await?;
        let found = comments
            .iter()
            .find(|comment| self.has_written(comment, marker));
        Ok(found.map(|comment| CommentId(comment.id)))
    }

    /// Tells whether this client has posted a review that ends with this marker.
    pub async fn has_marked_review(&self, number: i64, marker: &str) -> Result<bool, GitHubError> {
        let path = format!("/pulls/{number}/reviews");
        let reviews: Vec<Posted> = self.list("listing reviews", &path).await?;
        Ok(reviews
            .iter()
            .any(|review| self.has_written(review, marker)))
    }

    /// Lists the texts of the reviews that this client has posted, the oldest first.
    pub async fn own_reviews(&self, number: i64) -> Result<Vec<String>, GitHubError> {
        let path = format!("/pulls/{number}/reviews");
        let mut reviews: Vec<Posted> = self.list("listing reviews", &path).await?;
        reviews.retain(|review| self.has_written(review, ""));
        Ok(reviews.into_iter().filter_map(|own| own.body).collect())
    }

    pub async fn post_review(
        &self,
        number: i64,
        head_sha: &str,
        body: &str,
        comments: &[ReviewComment],
    ) -> Result<(), GitHubError> {
        let comments: Vec<Value> = comments.iter().map(comment_payload).collect();
        self.create(
            "posting the review",
            &format!("/pulls/{number}/reviews"),
            &json!({
                "commit_id": head_sha,
                "event": "COMMENT",
                "body": body,
                "comments": comments,
            }),
        )
        .await?;
        Ok(())
    }

    /// Lists the comments on lines of the pull request that this client ended with this marker.
    pub async fn marked_line_comments(
        &self,
        number: i64,
        marker: &str,
    ) -> Result<Vec<LineComment>, GitHubError> {
        let path = format!("/pulls/{number}/comments");
        let mut comments: Vec<Posted> = self.list("listing comments", &path).await?;
        comments.retain(|comment| self.has_written(comment, marker));
        let comments = comments.into_iter().map(|comment| LineComment {
            id: CommentId(comment.id),
            url: comment.html_url,
            body: comment.body.unwrap_or_default(),
            is_outdated: comment.line.is_none(),
        });
        Ok(comments.collect())
    }

    /// Adds a note to those of the comments whose code has changed since they were written.
    pub async fn note_outdated_comments(
        &self,
        comments: &[LineComment],
        marker: &str,
        note: &str,
    ) -> Result<(), GitHubError> {
        for comment in comments.iter().filter(|comment| comment.is_outdated) {
            let body = comment.body.strip_suffix(marker).unwrap_or(&comment.body);
            let request = self
                .request(Method::PATCH, &format!("/pulls/comments/{}", comment.id.0))
                .json(&json!({"body": format!("{note}\n\n{body}")}));
            match self.send("updating a comment", request).await {
                // Another bot can quote the marker, and its comments are not ours to change.
                Err(error) if !error.is_refusal() => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) async fn create(
        &self,
        action: &'static str,
        path: &str,
        body: &Value,
    ) -> Result<i64, GitHubError> {
        #[derive(Deserialize)]
        struct Created {
            id: i64,
        }
        let request = self.request(Method::POST, path).json(body);
        let created: Created = self.send(action, request).await?.json().await?;
        Ok(created.id)
    }
}

/// Prepares a path or the name of a branch for an address. The other characters that need it are
/// encoded with the whole address.
pub(crate) fn in_address(text: &str) -> String {
    text.replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23")
}

pub(crate) fn raw() -> HeaderMap {
    let raw = HeaderValue::from_static("application/vnd.github.raw+json");
    HeaderMap::from_iter([(ACCEPT, raw)])
}

/// Returns `None` for content over the limit or that is not text.
async fn read_text(
    mut response: Response,
    max_bytes: usize,
) -> Result<Option<String>, GitHubError> {
    let mut content = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if content.len() + chunk.len() > max_bytes {
            return Ok(None);
        }
        content.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(content).ok())
}

/// A comment or a review.
#[derive(Deserialize)]
struct Posted {
    id: i64,
    html_url: Option<String>,
    body: Option<String>,
    /// Missing when the account was deleted.
    user: Option<Account>,
    /// Empty once the commented code is no longer part of the diff.
    line: Option<u32>,
}

#[derive(Deserialize)]
pub(crate) struct Account {
    #[serde(default)]
    pub login: String,
    #[serde(rename = "type")]
    kind: String,
}

impl Account {
    pub fn into_author(self, association: &str) -> Author {
        Author {
            is_bot: self.is_bot(),
            login: self.login,
            is_known_member: ["OWNER", "MEMBER", "COLLABORATOR"].contains(&association),
        }
    }

    pub fn is_bot(&self) -> bool {
        self.kind == "Bot"
    }
}

#[derive(Deserialize)]
pub(crate) struct ListedFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    sha: Option<String>,
    changes: u32,
    patch: Option<String>,
}

impl From<ListedFile> for PatchFile {
    fn from(file: ListedFile) -> Self {
        let status = match file.status.as_str() {
            "added" | "copied" => FileStatus::Added,
            "removed" => FileStatus::Deleted,
            "renamed" => FileStatus::Renamed,
            _ => FileStatus::Modified,
        };
        let old_path = file
            .previous_filename
            .unwrap_or_else(|| file.filename.clone());
        let without_patch = FileDiff {
            old_path: old_path.clone(),
            path: file.filename.clone(),
            status,
            kind: if file.patch.is_none() && file.changes == 0 {
                PatchKind::Binary
            } else {
                PatchKind::TooLarge
            },
            hunks: Vec::new(),
        };
        let blob_sha = file.sha.unwrap_or_default();
        let version = if blob_sha.is_empty() {
            String::new()
        } else {
            let patch = file.patch.as_deref().unwrap_or_default();
            format!("{blob_sha}:{}", hex::encode(Sha256::digest(patch)))
        };
        // One patch that cannot be read must not stop the review of the other files.
        let diff = file
            .patch
            .and_then(|patch| FileDiff::from_hunks(old_path, file.filename, status, &patch).ok())
            .unwrap_or(without_patch);
        Self {
            diff,
            blob_sha,
            version,
        }
    }
}

fn comment_payload(comment: &ReviewComment) -> Value {
    let mut payload = json!({
        "path": comment.path,
        "line": comment.end_line,
        "side": "RIGHT",
        "body": comment.body,
    });
    if comment.start_line < comment.end_line {
        payload["start_line"] = json!(comment.start_line);
        payload["start_side"] = json!("RIGHT");
    }
    payload
}

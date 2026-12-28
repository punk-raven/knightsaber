//! Finds pull requests across everything the App is installed on.

use std::sync::Arc;

use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;
use time::serde::rfc3339;

use crate::app::{GitHubApp, GitHubError, InstallationId, PAGE_SIZE, Scope};

#[derive(Debug, Clone, Deserialize)]
pub struct Installation {
    pub id: InstallationId,
    account: Account,
    #[serde(with = "rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(default, with = "rfc3339::option")]
    suspended_at: Option<OffsetDateTime>,
    /// Where an owner changes the repositories.
    html_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Account {
    login: String,
}

impl Installation {
    /// The name of the user or organization that installed the App.
    #[must_use]
    pub fn account(&self) -> &str {
        &self.account.login
    }

    #[must_use]
    pub fn html_url(&self) -> Option<&str> {
        self.html_url.as_deref()
    }

    /// Whether GitHub keeps the App out until the account allows it again.
    #[must_use]
    pub fn is_suspended(&self) -> bool {
        self.suspended_at.is_some()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct InstalledRepo {
    /// Stays the same when the repository is renamed.
    pub id: i64,
    pub full_name: String,
    /// Nobody can work on an archived repository.
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OpenPullRequest {
    pub number: i64,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub title: String,
    /// Missing when the account was deleted.
    user: Option<Account>,
    head: Head,
    base: Base,
    #[serde(with = "rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, Deserialize)]
struct Head {
    sha: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Base {
    r#ref: String,
}

/// A pull request that is in its base branch now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPullRequest {
    pub number: i64,
    pub description: String,
}

#[derive(Deserialize)]
struct ClosedPullRequest {
    number: i64,
    body: Option<String>,
    #[serde(default, with = "rfc3339::option")]
    merged_at: Option<OffsetDateTime>,
    #[serde(with = "rfc3339")]
    updated_at: OffsetDateTime,
}

/// A comment in the conversation of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedComment {
    pub id: i64,
    pub number: i64,
    pub author: String,
    pub body: String,
}

#[derive(Deserialize)]
struct ListedComment {
    id: i64,
    body: Option<String>,
    /// Missing when the account was deleted.
    user: Option<Account>,
    html_url: String,
    issue_url: String,
    #[serde(with = "rfc3339")]
    created_at: OffsetDateTime,
}

impl ListedComment {
    /// Returns `None` for a comment on an issue.
    fn on_pull_request(self) -> Option<PostedComment> {
        if !self.html_url.contains("/pull/") {
            return None;
        }
        Some(PostedComment {
            id: self.id,
            number: self.issue_url.rsplit('/').next()?.parse().ok()?,
            author: self.user?.login,
            body: self.body?,
        })
    }
}

impl OpenPullRequest {
    #[must_use]
    pub fn head_sha(&self) -> &str {
        &self.head.sha
    }

    #[must_use]
    pub fn author(&self) -> Option<&str> {
        self.user.as_ref().map(|user| user.login.as_str())
    }

    #[must_use]
    pub fn base_ref(&self) -> &str {
        &self.base.r#ref
    }
}

impl GitHubApp {
    /// Lists the events that GitHub sends to this App.
    pub async fn events(self: &Arc<Self>) -> Result<Vec<String>, GitHubError> {
        #[derive(Deserialize)]
        struct App {
            events: Vec<String>,
        }
        let client = self.client(Scope::App);
        let request = client.request(Method::GET, "/app");
        let app: App = client
            .send("reading the App", request)
            .await?
            .json()
            .await?;
        Ok(app.events)
    }

    /// Lists the accounts that installed this App, also suspended ones.
    pub async fn installations(self: &Arc<Self>) -> Result<Vec<Installation>, GitHubError> {
        self.client(Scope::App)
            .list("listing installations", "/app/installations")
            .await
    }

    pub async fn installed_repos(
        self: &Arc<Self>,
        installation: InstallationId,
    ) -> Result<Vec<InstalledRepo>, GitHubError> {
        #[derive(Deserialize)]
        struct Page {
            repositories: Vec<InstalledRepo>,
        }
        let mut repos = Vec::new();
        self.client(Scope::Installation(installation))
            .pages(
                "listing repositories",
                "/installation/repositories",
                &[],
                |mut page: Page| {
                    let is_full = page.repositories.len() == PAGE_SIZE;
                    repos.append(&mut page.repositories);
                    is_full
                },
            )
            .await?;
        Ok(repos)
    }

    /// Lists open pull requests that changed after `since`, newest change first.
    pub async fn updated_pull_requests(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: &InstalledRepo,
        since: OffsetDateTime,
    ) -> Result<Vec<OpenPullRequest>, GitHubError> {
        self.updated_pulls(installation, repo, "open", |pull: &OpenPullRequest| {
            pull.updated_at > since
        })
        .await
    }

    /// Lists merged pull requests that changed after `since`, newest change first.
    pub async fn merged_pull_requests(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: &InstalledRepo,
        since: OffsetDateTime,
    ) -> Result<Vec<MergedPullRequest>, GitHubError> {
        let closed = self
            .updated_pulls(installation, repo, "closed", |pull: &ClosedPullRequest| {
                pull.updated_at > since
            })
            .await?;
        let merged = closed.into_iter().filter(|pull| pull.merged_at.is_some());
        let merged = merged.map(|pull| MergedPullRequest {
            number: pull.number,
            description: pull.body.unwrap_or_default(),
        });
        Ok(merged.collect())
    }

    /// Reads pages until one has a pull request that is not new, because the newest come first.
    async fn updated_pulls<T: DeserializeOwned>(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: &InstalledRepo,
        state: &str,
        is_new: impl Fn(&T) -> bool,
    ) -> Result<Vec<T>, GitHubError> {
        let mut found = Vec::new();
        self.client(Scope::Installation(installation))
            .pages(
                "listing pull requests",
                &format!("/repos/{}/pulls", repo.full_name),
                &[("state", state), ("sort", "updated"), ("direction", "desc")],
                |page: Vec<T>| {
                    let listed = page.len();
                    let before = found.len();
                    found.extend(page.into_iter().filter(&is_new));
                    listed == PAGE_SIZE && found.len() == before + listed
                },
            )
            .await?;
        Ok(found)
    }

    /// Lists comments on pull requests that were written after `since`.
    pub async fn new_comments(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: &InstalledRepo,
        since: OffsetDateTime,
    ) -> Result<Vec<PostedComment>, GitHubError> {
        let mut found = Vec::new();
        self.client(Scope::Installation(installation))
            .pages(
                "listing comments",
                &format!("/repos/{}/issues/comments", repo.full_name),
                &[("sort", "created"), ("direction", "desc")],
                |page: Vec<ListedComment>| {
                    let listed = page.len();
                    let new = page
                        .into_iter()
                        .filter(|comment| comment.created_at > since);
                    let new: Vec<ListedComment> = new.collect();
                    let has_more = listed == PAGE_SIZE && new.len() == listed;
                    found.extend(new.into_iter().filter_map(ListedComment::on_pull_request));
                    has_more
                },
            )
            .await?;
        Ok(found)
    }
}

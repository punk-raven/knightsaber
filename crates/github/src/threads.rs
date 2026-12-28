//! The conversations below comments on lines of a pull request.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use time::OffsetDateTime;
use time::serde::rfc3339;

use crate::app::{GitHubApp, GitHubError, InstallationId, PAGE_SIZE, RepoClient, Scope};
use crate::installation::InstalledRepo;
use crate::pull_request::{Account, CommentId};

/// The event that tells about these comments. Without it, everything but fast answers works.
pub const REPLY_EVENT: &str = "pull_request_review_comment";

/// One comment of a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadComment {
    pub id: CommentId,
    /// Empty when the account was deleted.
    pub author: String,
    pub is_bot: bool,
    pub body: String,
}

/// A comment on the code of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeComment {
    pub id: CommentId,
    /// The one that began the conversation, which can be gone.
    pub first: CommentId,
    pub path: String,
    /// Empty when the account was deleted.
    pub author: String,
    pub is_bot: bool,
    pub body: String,
    pub created_at: OffsetDateTime,
}

/// A reply that was found by searching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundReply {
    pub id: CommentId,
    pub replies_to: CommentId,
    pub number: i64,
    pub author: String,
    pub is_bot: bool,
}

#[derive(Deserialize)]
struct Listed {
    id: i64,
    in_reply_to_id: Option<i64>,
    #[serde(default)]
    path: String,
    body: Option<String>,
    user: Option<Account>,
    #[serde(default)]
    pull_request_url: String,
    #[serde(with = "rfc3339")]
    created_at: OffsetDateTime,
}

impl Listed {
    fn into_reply(self) -> Option<FoundReply> {
        let user = self.user?;
        Some(FoundReply {
            id: CommentId(self.id),
            replies_to: CommentId(self.in_reply_to_id?),
            number: self.pull_request_url.rsplit('/').next()?.parse().ok()?,
            is_bot: user.is_bot(),
            author: user.login,
        })
    }
}

/// Finds the first comment of each conversation.
struct Parents(HashMap<i64, Option<i64>>);

impl Parents {
    fn of(listed: &[Listed]) -> Self {
        let parents = listed.iter();
        Self(
            parents
                .map(|comment| (comment.id, comment.in_reply_to_id))
                .collect(),
        )
    }

    fn has(&self, id: i64) -> bool {
        self.0.contains_key(&id)
    }

    fn first_of(&self, mut id: i64) -> i64 {
        // A comment only replies to an older one, so this ends.
        while let Some(parent) = self.0.get(&id).copied().flatten().filter(|up| *up < id) {
            id = parent;
        }
        id
    }
}

impl RepoClient {
    /// Lists all comments on the code of a pull request, the oldest first.
    pub async fn code_comments(&self, number: i64) -> Result<Vec<CodeComment>, GitHubError> {
        let mut listed = self.listed_comments(number).await?;
        listed.sort_by_key(|comment| (comment.created_at, comment.id));
        let parents = Parents::of(&listed);
        let comments = listed.into_iter().map(|comment| CodeComment {
            id: CommentId(comment.id),
            first: CommentId(parents.first_of(comment.id)),
            path: comment.path,
            is_bot: comment.user.as_ref().is_some_and(Account::is_bot),
            author: comment.user.map(|user| user.login).unwrap_or_default(),
            body: comment.body.unwrap_or_default(),
            created_at: comment.created_at,
        });
        Ok(comments.collect())
    }

    async fn listed_comments(&self, number: i64) -> Result<Vec<Listed>, GitHubError> {
        let path = format!("/pulls/{number}/comments");
        self.list("reading a conversation", &path).await
    }

    /// Returns the conversation that a comment belongs to, the oldest comment first. It is empty
    /// when the comment or the first one is gone.
    pub async fn review_thread(
        &self,
        number: i64,
        comment: CommentId,
    ) -> Result<Vec<ThreadComment>, GitHubError> {
        let mut listed = self.listed_comments(number).await?;
        let parents = Parents::of(&listed);
        let first = parents.first_of(comment.0);
        if !parents.has(comment.0) || !parents.has(first) {
            return Ok(Vec::new());
        }
        listed.retain(|other| parents.first_of(other.id) == first);
        listed.sort_by_key(|comment| (comment.created_at, comment.id));
        let thread = listed.into_iter().map(|comment| ThreadComment {
            id: CommentId(comment.id),
            is_bot: comment.user.as_ref().is_some_and(Account::is_bot),
            author: comment.user.map(|user| user.login).unwrap_or_default(),
            body: comment.body.unwrap_or_default(),
        });
        Ok(thread.collect())
    }

    /// GitHub only takes the number of the first comment of a conversation.
    pub async fn reply(
        &self,
        number: i64,
        first: CommentId,
        body: &str,
    ) -> Result<CommentId, GitHubError> {
        let path = format!("/pulls/{number}/comments/{}/replies", first.0);
        self.create("posting an answer", &path, &json!({"body": body}))
            .await
            .map(CommentId)
    }
}

impl GitHubApp {
    /// Lists replies on lines of pull requests that were written after `since`.
    pub async fn new_replies(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: &InstalledRepo,
        since: OffsetDateTime,
    ) -> Result<Vec<FoundReply>, GitHubError> {
        let mut found = Vec::new();
        self.client(Scope::Installation(installation))
            .pages(
                "listing replies",
                &format!("/repos/{}/pulls/comments", repo.full_name),
                &[("sort", "created"), ("direction", "desc")],
                |page: Vec<Listed>| {
                    let listed = page.len();
                    let new = page.into_iter().filter(|reply| reply.created_at > since);
                    let new: Vec<Listed> = new.collect();
                    let has_more = listed == PAGE_SIZE && new.len() == listed;
                    found.extend(new.into_iter().filter_map(Listed::into_reply));
                    has_more
                },
            )
            .await?;
        Ok(found)
    }
}

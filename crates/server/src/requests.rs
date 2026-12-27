//! Comments that ask for a review. Only people with write access can ask, because each review of a
//! stranger's pull request costs money.

use std::sync::Arc;

use anyhow::Result;
use knightsaber_github::{GitHubApp, GitHubError, InstallationId};
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::queue::{NewReview, Queue};

/// Has to stand alone on a line.
const COMMAND: &str = "/review";

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ReviewRequest {
    pub comment_id: i64,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub commenter: String,
}

/// Whether a comment has the command on a line of its own.
pub fn asks_for_review(comment: &str) -> bool {
    comment.lines().any(|line| line.trim() == COMMAND)
}

#[derive(Debug, Clone)]
pub(crate) struct Requests {
    pool: PgPool,
    added: Arc<Notify>,
}

impl Requests {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            added: Arc::default(),
        }
    }

    /// Keeps a request until it is answered. The same comment counts only once.
    pub async fn add(&self, request: &ReviewRequest) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO review_requests
                 (comment_id, installation_id, repo_id, repo, number, commenter)
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
        )
        .bind(request.comment_id)
        .bind(request.installation_id)
        .bind(request.repo_id)
        .bind(&request.repo)
        .bind(request.number)
        .bind(&request.commenter)
        .execute(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(())
    }

    /// Resolves when this process has added a request.
    pub async fn wait_for_one(&self) {
        self.added.notified().await;
    }

    /// Asks GitHub who may have a review, and queues it. What fails is tried again for a day.
    pub async fn answer(&self, github: &Arc<GitHubApp>, queue: &Queue) -> sqlx::Result<()> {
        for request in self.due().await? {
            if let Err(error) = queue_if_allowed(&request, github, queue).await {
                let is_final = error
                    .downcast_ref::<GitHubError>()
                    .is_some_and(|error| !error.is_transient());
                let error = format!("{error:#}");
                let ReviewRequest { repo, number, .. } = &request;
                tracing::warn!(
                    error,
                    repo,
                    number,
                    "could not answer a request for a review"
                );
                if !is_final {
                    continue;
                }
            }
            sqlx::query("UPDATE review_requests SET answered_at = now() WHERE comment_id = $1")
                .bind(request.comment_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Takes open requests. Each comes back after a minute until it is answered.
    async fn due(&self) -> sqlx::Result<Vec<ReviewRequest>> {
        sqlx::query_as(
            "UPDATE review_requests SET available_at = now() + interval '1 minute'
             WHERE comment_id IN (
                 SELECT comment_id FROM review_requests
                 WHERE answered_at IS NULL AND available_at <= now()
                   AND created_at > now() - interval '1 day'
                 ORDER BY available_at
                 FOR UPDATE SKIP LOCKED
                 LIMIT 10
             )
             RETURNING comment_id, installation_id, repo_id, repo, number, commenter",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn forget_old(&self) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM review_requests WHERE created_at < now() - interval '30 days'")
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

async fn queue_if_allowed(
    request: &ReviewRequest,
    github: &Arc<GitHubApp>,
    queue: &Queue,
) -> Result<()> {
    let repo = github
        .repo(
            InstallationId(request.installation_id),
            request.repo.parse()?,
        )
        .await?;
    let ReviewRequest {
        commenter, number, ..
    } = request;
    if !repo.can_write(commenter).await? {
        tracing::info!(
            repo = request.repo,
            number,
            commenter,
            "only people with write access can ask for a review"
        );
        return Ok(());
    }
    let pull = repo.pull_request(*number).await?;
    if pull.is_open {
        queue
            .push_approved(&NewReview {
                installation_id: request.installation_id,
                repo_id: request.repo_id,
                repo: request.repo.clone(),
                number: *number,
                head_sha: pull.head_sha,
                base_ref: pull.base_ref,
            })
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_has_to_stand_alone_on_a_line() {
        for asks in [
            "/review",
            "Looks safe.\r\n\r\n /review \r\nThanks",
            "/review\n",
        ] {
            assert!(asks_for_review(asks), "{asks:?}");
        }
        for says_nothing in [
            "",
            "please /review",
            "> /review",
            "/review now",
            "/reviews",
            "`/review`",
        ] {
            assert!(!asks_for_review(says_nothing), "{says_nothing:?}");
        }
    }
}

//! Comments that ask for a review or to remember something. Only people with write access can ask,
//! because each review of a stranger's pull request costs money, and what is remembered can become
//! something that reviews know.

use std::sync::Arc;

use anyhow::Result;
use knightsaber_engine::hide_tokens;
use knightsaber_github::{GitHubApp, GitHubError, InstallationId};
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::answers::{Lessons, Place};
use crate::knowledge::MAX_TEXT_CHARS;
use crate::queue::{Added, NewReview, PullId, Queue};

/// Has to stand alone on a line.
const COMMAND: &str = "/review";
/// Begins a line that says what to remember.
const REMEMBER: &str = "/remember";
const NOTHING_LEFT: &str = "The newest commit is already reviewed, and its results are in the summary \
     above. The next push gets a new review. To discuss a finding, reply to its comment.";
/// The rest of a comment that asks for more is ignored.
const MOST_REMEMBERED: usize = 5;

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ReviewRequest {
    pub comment_id: i64,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub commenter: String,
    pub wants_review: bool,
    /// What to remember, without known forms of keys.
    pub remember: Vec<String>,
}

/// Whether a comment has the command for a review on a line of its own.
pub fn asks_for_review(comment: &str) -> bool {
    comment.lines().any(|line| line.trim() == COMMAND)
}

/// What a comment asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    pub wants_review: bool,
    pub remember: Vec<String>,
}

impl Asked {
    /// Returns `None` for a comment that asks for nothing.
    pub fn read(comment: &str) -> Option<Self> {
        let asked = Self {
            wants_review: asks_for_review(comment),
            remember: comment
                .lines()
                .filter_map(to_remember)
                .take(MOST_REMEMBERED)
                .collect(),
        };
        (asked.wants_review || !asked.remember.is_empty()).then_some(asked)
    }
}

/// Reads what a line wants to be remembered, no longer than an entry of the knowledge can be.
fn to_remember(line: &str) -> Option<String> {
    let text = line.trim().strip_prefix(REMEMBER)?;
    if !text.starts_with(char::is_whitespace) {
        return None;
    }
    // Before the cut, which could leave a part of a key that nothing recognizes.
    let text = hide_tokens(text.trim()).replace('\0', "");
    let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[derive(Debug, Clone)]
pub(crate) struct Requests {
    pool: PgPool,
    lessons: Lessons,
    added: Arc<Notify>,
}

impl Requests {
    pub fn new(pool: PgPool) -> Self {
        Self {
            lessons: Lessons::new(pool.clone()),
            pool,
            added: Arc::default(),
        }
    }

    /// Keeps a request until it is answered. The same comment counts only once.
    pub async fn add(&self, request: &ReviewRequest) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO review_requests
                 (comment_id, installation_id, repo_id, repo, number, commenter, wants_review,
                  remember)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING",
        )
        .bind(request.comment_id)
        .bind(request.installation_id)
        .bind(request.repo_id)
        .bind(&request.repo)
        .bind(request.number)
        .bind(&request.commenter)
        .bind(request.wants_review)
        .bind(&request.remember)
        .execute(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(())
    }

    /// Resolves when this process has added a request.
    pub async fn wait_for_one(&self) {
        self.added.notified().await;
    }

    /// Asks GitHub who may ask, and does it. What fails is tried again for a day.
    pub async fn answer(&self, github: &Arc<GitHubApp>, queue: &Queue) -> sqlx::Result<()> {
        for request in self.due().await? {
            if let Err(error) = self.grant(&request, github, queue).await {
                let is_final = error
                    .downcast_ref::<GitHubError>()
                    .is_some_and(|error| !error.is_transient());
                let error = format!("{error:#}");
                let ReviewRequest { repo, number, .. } = &request;
                tracing::warn!(
                    error,
                    repo,
                    number,
                    "could not answer a request in a comment"
                );
                if !is_final {
                    continue;
                }
            }
            sqlx::query(
                "UPDATE review_requests SET answered_at = now(), remember = '{}'
                 WHERE comment_id = $1",
            )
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
             RETURNING comment_id, installation_id, repo_id, repo, number, commenter,
                       wants_review, remember",
        )
        .fetch_all(&self.pool)
        .await
    }

    async fn grant(
        &self,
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
                "only people with write access can ask for something in a comment"
            );
            return Ok(());
        }
        let place = Place {
            installation_id: request.installation_id,
            repo: &request.repo,
            pull: PullId {
                repo_id: request.repo_id,
                number: *number,
            },
        };
        for text in &request.remember {
            self.lessons.remember(place, text, commenter).await?;
        }
        if !request.wants_review {
            return Ok(());
        }
        let pull = repo.pull_request(*number).await?;
        if pull.is_open {
            let added = queue
                .push_approved(&NewReview {
                    installation_id: request.installation_id,
                    repo_id: request.repo_id,
                    repo: request.repo.clone(),
                    number: *number,
                    head_sha: pull.head_sha,
                    base_ref: pull.base_ref,
                })
                .await?;
            // In silent mode nothing is written on GitHub, so this is not either.
            if added == Added::Posted {
                repo.post_comment(*number, NOTHING_LEFT).await?;
            }
        }
        Ok(())
    }

    /// Those that were never answered lose their text after the day in which they were tried.
    pub async fn forget_old(&self) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE review_requests SET remember = '{}'
             WHERE remember <> '{}' AND created_at < now() - interval '1 day'",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("DELETE FROM review_requests WHERE created_at < now() - interval '30 days'")
            .execute(&self.pool)
            .await?;
        Ok(())
    }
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

    #[test]
    fn what_to_remember_is_the_rest_of_its_line() {
        let remembered =
            |comment: &str| Asked::read(comment).map_or(Vec::new(), |asked| asked.remember);
        let text = "Sure.\r\n /remember  Migrations may use raw SQL \r\n/review\n/remember b";
        assert_eq!(remembered(text), ["Migrations may use raw SQL", "b"]);
        assert!(Asked::read(text).unwrap().wants_review);
        for nothing in [
            "",
            "/remember",
            "/remember  ",
            "/remembers a",
            "> /remember a",
        ] {
            assert_eq!(Asked::read(nothing), None, "{nothing:?}");
        }
        let long = format!("/remember {}", "ä".repeat(600));
        assert_eq!(remembered(&long)[0].chars().count(), MAX_TEXT_CHARS);
        assert_eq!(
            remembered(&"/remember a\n".repeat(9)).len(),
            MOST_REMEMBERED
        );
        let key = format!("/remember use ghp_{}", "a1B2".repeat(9));
        assert!(
            !remembered(&key)[0].contains("a1B2"),
            "{:?}",
            remembered(&key)
        );
    }
}

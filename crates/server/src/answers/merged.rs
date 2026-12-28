//! Learns from the review comments that people wrote themselves, once their pull request is merged.
//! It is off until an admin switches it on, because it sends the comments to a model.
//!
//! What it finds goes to the same [`Lessons`] as the reasons in replies to findings. When something
//! goes wrong, it is tried again a few times and then dropped. Nothing else waits for it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use knightsaber_engine::learn::{MAX_REMARKS, Remark, can_teach, learn};
use knightsaber_engine::{Crew, ReviewError};
use knightsaber_github::{CodeComment, CommentId, InstallationId, RepoClient, RepoName};
use knightsaber_llm::{CallStep, LlmError, ModelClient};

use super::Answers;
use super::lessons::{Lessons, Place};
use crate::calls::{AttemptLog, Payer};
use crate::memory::Merge;
use crate::publish::is_ours;
use crate::queue::PullId;
use crate::reviewer::{Reviewer, limit_wait, retry_wait};
use crate::settings::{CommentLearning, Settings};

const MAX_ATTEMPTS: i32 = 5;
/// Shorter than the 15 minutes after which another worker takes over.
const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

/// A merged pull request whose comments are still to be read.
#[derive(Debug, sqlx::FromRow)]
struct Job {
    id: i64,
    #[sqlx(flatten)]
    merge: Merge,
    attempts: i32,
}

pub(crate) struct CommentLearner {
    lessons: Lessons,
    reviewer: Arc<Reviewer>,
}

impl Answers {
    /// Notes a merge, so that its comments are read. The same one counts only once.
    pub async fn note_merge(&self, merge: &Merge) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO merged_comments (installation_id, repo_id, repo, number)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(merge.installation_id)
        .bind(merge.repo_id)
        .bind(&merge.repo)
        .bind(merge.number)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

/// Picks what may be learned from: comments that can say something general, in conversations that a
/// person began. Those below a finding are answered already, and other bots need no teaching.
fn worth_reading(comments: Vec<CodeComment>, learning: CommentLearning) -> Vec<CodeComment> {
    let by_person = |comment: &CodeComment| !comment.is_bot && !is_ours(&comment.body);
    let begun: HashSet<CommentId> = comments
        .iter()
        .filter(|comment| comment.id == comment.first && by_person(comment))
        .map(|comment| comment.id)
        .collect();
    let mut comments = comments;
    comments.retain(|comment| {
        by_person(comment)
            && begun.contains(&comment.first)
            && learning.covers(comment.created_at)
            && can_teach(&comment.body)
    });
    comments
}

/// Whether the model was paid for an answer that nobody can use. Another one would cost again.
fn is_unusable(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref(),
        Some(ReviewError::Model(
            LlmError::SchemaNotFollowed | LlmError::InvalidOutput(_)
        ))
    )
}

impl CommentLearner {
    pub fn new(reviewer: Arc<Reviewer>) -> Self {
        Self {
            lessons: Lessons::new(reviewer.pool.clone()),
            reviewer,
        }
    }

    /// Reads one after the other, so that the second one can find what the first one taught.
    pub async fn work_on_due(&self) {
        loop {
            match self.claim().await {
                Ok(Some(job)) => self.work(&job).await,
                Ok(None) => return,
                Err(error) => {
                    tracing::error!(%error, "could not look for comments to learn from");
                    return;
                }
            }
        }
    }

    async fn claim(&self) -> sqlx::Result<Option<Job>> {
        sqlx::query("DELETE FROM merged_comments WHERE created_at < now() - interval '30 days'")
            .execute(&self.reviewer.pool)
            .await?;
        sqlx::query_as(
            "UPDATE merged_comments
             SET attempts = attempts + 1, available_at = now() + interval '15 minutes'
             WHERE id = (
                 SELECT id FROM merged_comments
                 WHERE NOT is_done AND available_at <= now()
                 ORDER BY available_at, id FOR UPDATE SKIP LOCKED LIMIT 1
             )
             RETURNING id, installation_id, repo_id, repo, number, attempts",
        )
        .fetch_optional(&self.reviewer.pool)
        .await
    }

    async fn work(&self, job: &Job) {
        let result = if job.attempts > MAX_ATTEMPTS {
            Ok(())
        } else {
            let read = tokio::time::timeout(TIME_LIMIT, self.read(job)).await;
            read.context("it took too long").flatten()
        };
        let stored = match result {
            Ok(()) => self.finish(job).await,
            Err(error) => self.fail(job, &error).await,
        };
        if let Err(error) = stored {
            tracing::error!(%error, "could not note that comments were read");
        }
    }

    async fn finish(&self, job: &Job) -> sqlx::Result<()> {
        sqlx::query("UPDATE merged_comments SET is_done = true WHERE id = $1")
            .bind(job.id)
            .execute(&self.reviewer.pool)
            .await?;
        Ok(())
    }

    async fn fail(&self, job: &Job, error: &anyhow::Error) -> sqlx::Result<()> {
        let Merge { repo, number, .. } = &job.merge;
        let message = format!("{error:#}");
        tracing::warn!(
            error = message,
            repo,
            number,
            "could not learn from comments"
        );
        let is_over_limit = limit_wait(error).is_some();
        let wait = retry_wait(error, job.attempts)
            .filter(|_| is_over_limit || job.attempts < MAX_ATTEMPTS)
            .filter(|_| !is_unusable(error));
        let Some(wait) = wait else {
            return self.finish(job).await;
        };
        // Waiting for money is no failure, but it has an end too.
        sqlx::query(
            "UPDATE merged_comments
             SET available_at = now() + make_interval(secs => $2), attempts = attempts - $3,
                 is_done = now() + make_interval(secs => $2) > created_at + interval '3 days'
             WHERE id = $1",
        )
        .bind(job.id)
        .bind(wait.as_secs_f64())
        .bind(i32::from(is_over_limit))
        .execute(&self.reviewer.pool)
        .await?;
        Ok(())
    }

    async fn read(&self, job: &Job) -> Result<()> {
        let Merge {
            installation_id,
            repo_id,
            repo,
            number,
        } = &job.merge;
        let name: RepoName = repo.parse()?;
        let settings = self.reviewer.settings.load_for(*repo_id).await?;
        let learning = settings.memory.comments;
        if !learning.is_on || !self.reviewer.accounts.allows_repo(&name) {
            return Ok(());
        }
        let app = self.reviewer.github.client()?;
        let client = app.repo(InstallationId(*installation_id), name).await?;
        let comments = worth_reading(client.code_comments(*number).await?, learning);
        let remarks = of_writers(&client, comments).await?;
        if remarks.is_empty() {
            return Ok(());
        }
        let known = self.lessons.known(*repo_id).await?;
        let texts: Vec<String> = known.iter().map(|own| own.text.clone()).collect();
        let crew = self.crew(job, &settings).await?;
        let learned = learn(&crew, &remarks, &texts).await;
        let place = Place {
            installation_id: *installation_id,
            repo,
            pull: PullId {
                repo_id: *repo_id,
                number: *number,
            },
        };
        for lesson in learned.map_err(ReviewError::Model)? {
            self.lessons.learn(place, &lesson, &known).await?;
        }
        Ok(())
    }

    async fn crew(&self, job: &Job, settings: &Settings) -> Result<Crew> {
        let Reviewer {
            pool,
            providers,
            http,
            spending,
            ..
        } = &*self.reviewer;
        let log = AttemptLog::start(
            pool.clone(),
            providers.clone(),
            Payer::Comments(job.id),
            job.attempts,
            settings.prompts.used(),
        );
        let repo_id = job.merge.repo_id;
        let (list, settings) = self.reviewer.current_models(settings, repo_id).await?;
        let gateways = settings.gateways(CallStep::LearnFromComments, &list)?;
        let client = ModelClient::new(http.clone(), gateways)
            .with_budget(spending.server_budget(settings.limits))
            .with_log(log);
        Ok(Crew::from(client).with_prompts(settings.prompts.texts()))
    }
}

/// Keeps the comments of people with write access, as many as are looked at.
async fn of_writers(repo: &RepoClient, comments: Vec<CodeComment>) -> Result<Vec<Remark>> {
    let mut rights: HashMap<String, bool> = HashMap::new();
    let mut remarks = Vec::new();
    for comment in comments {
        if remarks.len() == MAX_REMARKS {
            break;
        }
        let may_write = match rights.get(&comment.author) {
            Some(known) => *known,
            None => repo.can_write(&comment.author).await?,
        };
        rights.insert(comment.author, may_write);
        if may_write {
            remarks.push(Remark {
                path: comment.path,
                text: comment.body,
            });
        }
    }
    Ok(remarks)
}

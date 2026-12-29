use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::{Fingerprint, hide_tokens};
use knightsaber_github::{CommentId, FoundReply};
use sqlx::PgPool;
use tokio::sync::Notify;

use super::Verdict;
use crate::locks::begin_locked;
use crate::queue::PullId;

/// People often write several comments in a row. They get one answer.
const WAIT_FOR_MORE: Duration = Duration::from_secs(20);
/// Taken by every claim, so that two workers never both answer in one pull request.
const CLAIM_LOCK: i64 = 0x616e_7377_6572_7321;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "answer_status", rename_all = "snake_case")]
pub(crate) enum AnswerStatus {
    Queued,
    Running,
    /// The answer is decided and may already be on GitHub.
    Posting,
    Posted,
    /// Only the panel shows it.
    Saved,
    /// It gets no answer.
    Ignored,
    Failed,
}

/// A reply below a line comment, about which nothing else is known yet.
#[derive(Debug)]
pub(crate) struct Reply {
    pub comment_id: i64,
    pub thread_id: i64,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub commenter: String,
}

impl Reply {
    pub fn found(reply: FoundReply, installation_id: i64, repo_id: i64, repo: &str) -> Self {
        Self {
            comment_id: reply.id.0,
            thread_id: reply.replies_to.0,
            installation_id,
            repo_id,
            repo: repo.to_owned(),
            number: reply.number,
            commenter: reply.author,
        }
    }
}

/// A text that is only tried in the panel.
#[derive(Debug)]
pub(crate) struct Trial<'a> {
    /// The review whose finding it is about.
    pub review_id: i64,
    pub fingerprint: &'a Fingerprint,
    pub question: &'a str,
}

/// Why a comment has no answer of its own.
const COVERED: &str = "It was answered together with a newer comment.";

/// An answer that one worker is making.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Job {
    pub id: i64,
    pub claim: i32,
    pub attempts: i32,
    /// Missing when it is only tried in the panel.
    pub comment_id: Option<i64>,
    pub thread_id: Option<i64>,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub fingerprint: Option<String>,
    pub question: String,
    pub status: AnswerStatus,
    pub reply: Option<String>,
    pub covers: Option<i64>,
    /// The comment that the stored answer is for.
    pub asked_id: Option<i64>,
    /// It has waited long enough for a review that is under way.
    pub is_late: bool,
}

impl Job {
    pub fn pull(&self) -> PullId {
        PullId {
            repo_id: self.repo_id,
            number: self.number,
        }
    }
}

/// An answer as the panel shows it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct StoredAnswer {
    pub fingerprint: String,
    pub is_trial: bool,
    pub commenter: String,
    pub question: String,
    pub is_silent: bool,
    pub status: AnswerStatus,
    #[sqlx(rename = "outcome")]
    pub verdict: Option<Verdict>,
    pub reply: Option<String>,
    pub note: Option<String>,
    pub was_edited: bool,
    pub was_deleted: bool,
    pub calls: i64,
    pub tokens: i64,
    pub usd: f64,
}

/// What a worker found out.
#[derive(Debug)]
pub(super) struct Finished<'a> {
    pub verdict: Verdict,
    pub fingerprint: &'a str,
    pub commenter: &'a str,
    pub question: &'a str,
    pub reply: &'a str,
    /// The newest comment that it answers too.
    pub covers: Option<CommentId>,
    /// The comment that `question` is the text of. Missing when it is only tried in the panel.
    pub asked: Option<CommentId>,
    /// Every comment of people that it read or covers.
    pub read: &'a [CommentId],
}

#[derive(Debug, Clone)]
pub(crate) struct Answers {
    pool: PgPool,
    added: Arc<Notify>,
    /// Wakes whoever learns from the comments of merged pull requests.
    pub(super) merged: Arc<Notify>,
}

impl Answers {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            added: Arc::default(),
            merged: Arc::default(),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Keeps a reply until a worker has looked at it. The same comment counts only once.
    pub async fn add(&self, reply: &Reply) -> sqlx::Result<()> {
        sqlx::query(
            "WITH added AS (
                 INSERT INTO answers (comment_id, thread_id, installation_id, repo_id, repo,
                                      number, commenter, available_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8))
                 ON CONFLICT DO NOTHING
                 RETURNING available_at
             )
             UPDATE answers SET available_at = added.available_at FROM added
             WHERE thread_id = $2 AND repo_id = $4 AND status = 'queued'
               AND NOT over_limit AND attempts = 0",
        )
        .bind(reply.comment_id)
        .bind(reply.thread_id)
        .bind(reply.installation_id)
        .bind(reply.repo_id)
        .bind(&reply.repo)
        .bind(reply.number)
        .bind(&reply.commenter)
        .bind(WAIT_FOR_MORE.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Notes that a comment has changed. Until it is answered, its newest text counts anyway. The
    /// answer can stand in the row of another comment of its conversation.
    pub async fn edited(&self, comment_id: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers SET was_edited = true
             WHERE thread_id = (SELECT thread_id FROM answers WHERE comment_id = $1)
               AND COALESCE(asked_id, comment_id) = $1 AND status IN ('posting', 'posted', 'saved')",
        )
        .bind(comment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forgets the text of a comment that was deleted, and every answer that read or covers it. What
    /// was decided because of it stays.
    ///
    /// What a running answer has read is not known yet, so [`Self::finish`] looks at `deleted_ids`.
    /// An answer from before migration 31 does not say whose text it holds. It loses all texts.
    pub async fn deleted(&self, comment_id: i64, thread_id: Option<i64>) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers
             SET question = CASE WHEN asked_id <> $1 THEN question ELSE '' END,
                 was_deleted = was_deleted OR comment_id = $1,
                 deleted_ids = array_append(deleted_ids, $1),
                 reply = CASE WHEN status = 'posting' THEN reply END,
                 note = CASE WHEN status = 'queued' THEN 'The comment was deleted.' ELSE note END,
                 finished_at = CASE WHEN status = 'queued' THEN now() ELSE finished_at END,
                 status = CASE WHEN status = 'queued' THEN 'ignored' ELSE status END
             WHERE comment_id = $1
                OR thread_id = COALESCE(
                    (SELECT thread_id FROM answers WHERE comment_id = $1), $2
                ) AND (
                    status = 'running' OR $1 = ANY(read_ids)
                    OR read_ids IS NULL AND covers >= $1
                )",
        )
        .bind(comment_id)
        .bind(thread_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Queues a text that is only tried. Returns false when there is no such finding, or when
    /// another one of this pull request is still being tried.
    pub async fn try_out(&self, trial: Trial<'_>) -> sqlx::Result<bool> {
        let added = sqlx::query(
            "INSERT INTO answers (installation_id, repo_id, repo, number, commenter, fingerprint,
                                  question)
             SELECT installation_id, repo_id, repo, number, '', $2, $3 FROM reviews AS own
             WHERE id = $1 AND findings @> jsonb_build_array(jsonb_build_object('fingerprint', $2))
               AND NOT EXISTS (
                   SELECT FROM answers WHERE repo_id = own.repo_id AND number = own.number
                      AND fingerprint = $2 AND comment_id IS NULL AND finished_at IS NULL
               )",
        )
        .bind(trial.review_id)
        .bind(trial.fingerprint.to_string())
        .bind(hide_tokens(trial.question).replace('\0', ""))
        .execute(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(added.rows_affected() > 0)
    }

    /// Resolves when this process has added something that need not wait.
    pub async fn wait_for_one(&self) {
        self.added.notified().await;
    }

    /// Takes the next answer. A pull request gets one at a time, so that every answer knows what
    /// the one before has decided.
    pub async fn claim(&self, lease: Duration) -> sqlx::Result<Option<Job>> {
        let mut transaction = begin_locked(&self.pool, CLAIM_LOCK).await?;
        let job = sqlx::query_as(
            "UPDATE answers
             SET status = CASE WHEN status = 'posting' THEN status ELSE 'running' END,
                 claim = claim + 1, attempts = attempts + 1,
                 leased_until = now() + make_interval(secs => $1)
             WHERE id = (
                 SELECT id FROM answers AS waiting
                 WHERE status IN ('queued', 'running', 'posting') AND available_at <= now()
                   AND (leased_until IS NULL OR leased_until < now())
                   AND NOT EXISTS (
                       SELECT FROM answers AS other
                       WHERE other.repo_id = waiting.repo_id AND other.number = waiting.number
                         AND other.status IN ('running', 'posting') AND other.id <> waiting.id
                         AND (other.status = 'posting' OR other.leased_until >= now())
                   )
                 -- What may already be on GitHub goes first, and then the oldest.
                 ORDER BY status = 'posting' DESC, available_at, id
                 LIMIT 1
             )
             RETURNING id, claim, attempts, comment_id, thread_id, installation_id, repo_id, repo,
                       number, fingerprint, question, status, reply, covers, asked_id,
                       created_at < now() - interval '15 minutes' AS is_late",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(job)
    }

    /// Returns false when this worker no longer holds the answer.
    pub(super) async fn renew(&self, job: &Job, lease: Duration) -> sqlx::Result<bool> {
        let renewed = sqlx::query(
            "UPDATE answers SET leased_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND claim = $2 AND leased_until IS NOT NULL",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(lease.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(renewed.rows_affected() > 0)
    }

    /// Which attempt this is. Storing the answer counts from the start again, for posting it.
    pub(super) async fn attempts(&self, job: &Job) -> sqlx::Result<i32> {
        let stored: Option<i32> =
            sqlx::query_scalar("SELECT attempts FROM answers WHERE id = $1 AND claim = $2")
                .bind(job.id)
                .bind(job.claim)
                .fetch_optional(&self.pool)
                .await?;
        Ok(stored.unwrap_or(job.attempts).max(1))
    }

    /// Lists the comments of a conversation that wait for an answer.
    pub(super) async fn waiting(&self, job: &Job) -> sqlx::Result<Vec<CommentId>> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT comment_id FROM answers
             WHERE repo_id = $1 AND thread_id = $2 AND comment_id IS NOT NULL
               AND (id = $3 OR status = 'queued')",
        )
        .bind(job.repo_id)
        .bind(job.thread_id)
        .bind(job.id)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(CommentId).collect())
    }

    /// Ends the other comments that this answer covers. One that arrived later stays.
    pub(super) async fn cover(&self, job: &Job, newest: CommentId) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers SET status = 'ignored', finished_at = now(), over_limit = false,
                                note = $5
             WHERE repo_id = $1 AND thread_id = $2 AND id <> $3 AND comment_id <= $4
               AND status = 'queued'",
        )
        .bind(job.repo_id)
        .bind(job.thread_id)
        .bind(job.id)
        .bind(newest.0)
        .bind(COVERED)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Drops an answer that nobody has seen, because its comment is gone. The other comments that it
    /// covers wait for an answer again, as far as they are among those on GitHub.
    pub(super) async fn take_back(&self, job: &Job, there: &[CommentId]) -> sqlx::Result<()> {
        sqlx::query(
            "WITH own AS (
                 UPDATE answers
                 SET status = CASE WHEN comment_id = ANY($3) THEN 'queued'::answer_status
                                   ELSE 'ignored' END,
                     note = CASE WHEN comment_id = ANY($3) THEN NULL
                                 ELSE 'The comment was deleted.' END,
                     finished_at = CASE WHEN comment_id = ANY($3) THEN NULL ELSE now() END,
                     was_deleted = NOT comment_id = ANY($3),
                     outcome = NULL, question = '', reply = NULL, covers = NULL, asked_id = NULL,
                     read_ids = NULL, attempts = 0, available_at = now(), leased_until = NULL
                 WHERE id = $1 AND claim = $2
                 RETURNING id, repo_id, thread_id
             )
             UPDATE answers SET status = 'queued', note = NULL, finished_at = NULL,
                                available_at = now()
             FROM own
             WHERE answers.repo_id = own.repo_id AND answers.thread_id = own.thread_id
               AND answers.id <> own.id AND answers.comment_id = ANY($3)
               AND answers.comment_id <= $4 AND answers.status = 'ignored' AND answers.note = $5",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(there.iter().map(|comment| comment.0).collect::<Vec<_>>())
        .bind(job.covers)
        .bind(COVERED)
        .execute(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(())
    }

    /// Tries again after a while. An attempt that failed counts, and waiting does not.
    pub(super) async fn release(
        &self,
        job: &Job,
        wait: Duration,
        has_failed: bool,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers
             SET status = CASE WHEN status = 'posting' THEN status ELSE 'queued' END,
                 available_at = now() + make_interval(secs => $3), leased_until = NULL,
                 attempts = attempts - CASE WHEN $4 THEN 0 ELSE 1 END
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(wait.as_secs_f64())
        .bind(has_failed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether no answer of the pull request waits for money yet, this one included, so that people
    /// are told only once. False when this worker no longer holds the answer.
    pub(super) async fn is_first_to_wait(&self, job: &Job) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM answers WHERE id = $1 AND claim = $2) AND NOT EXISTS (
                 SELECT FROM answers WHERE repo_id = $3 AND number = $4
                    AND over_limit AND finished_at IS NULL AND comment_id IS NOT NULL
             )",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(job.repo_id)
        .bind(job.number)
        .fetch_one(&self.pool)
        .await
    }

    /// Notes that the answer waits for money.
    pub(super) async fn hold(&self, job: &Job) -> sqlx::Result<()> {
        sqlx::query("UPDATE answers SET over_limit = true WHERE id = $1 AND claim = $2")
            .bind(job.id)
            .bind(job.claim)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Leaves a comment without an answer. Its text is not kept.
    pub(super) async fn ignore(&self, job: &Job, note: &str) -> sqlx::Result<()> {
        self.end(job, AnswerStatus::Ignored, note).await
    }

    pub(super) async fn fail(&self, job: &Job, note: &str) -> sqlx::Result<()> {
        self.end(job, AnswerStatus::Failed, note).await
    }

    async fn end(&self, job: &Job, status: AnswerStatus, note: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers SET status = $3, note = $4, finished_at = now(), leased_until = NULL,
                                reply = CASE WHEN was_deleted OR deleted_ids IS NOT NULL
                                             THEN NULL ELSE reply END
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(status)
        .bind(note)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Keeps why somebody without write access gets no answer, for the panel.
    pub(super) async fn refuse(
        &self,
        job: &Job,
        fingerprint: &str,
        commenter: &str,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers SET fingerprint = $3, commenter = $4, outcome = $5
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(fingerprint)
        .bind(commenter)
        .bind(Verdict::NoAccess)
        .execute(&self.pool)
        .await?;
        self.ignore(job, "Only people with write access get an answer.")
            .await
    }

    /// How often the model was asked in this conversation before.
    pub(super) async fn count_answered(&self, job: &Job) -> sqlx::Result<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM answers
             WHERE repo_id = $1 AND thread_id = $2 AND id <> $3
               AND EXISTS (SELECT FROM model_calls WHERE answer_id = answers.id)",
        )
        .bind(job.repo_id)
        .bind(job.thread_id)
        .bind(job.id)
        .fetch_one(&self.pool)
        .await
    }

    /// Whether people were told about a limit before: in this conversation, or today in this pull
    /// request.
    pub(super) async fn was_told(&self, job: &Job, verdict: Verdict) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT FROM answers WHERE repo_id = $1 AND number = $2 AND outcome = $4
                    AND id <> $5 AND status IN ('posting', 'posted', 'saved')
                    AND CASE WHEN $4 = 'pull_limit' THEN created_at >= utc_today()
                             ELSE thread_id = $3 END
             )",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .bind(job.thread_id)
        .bind(verdict)
        .bind(job.id)
        .fetch_one(&self.pool)
        .await
    }

    /// Stores the answer before anybody can see it. Returns false when this worker no longer holds
    /// it.
    pub(super) async fn finish(
        &self,
        job: &Job,
        status: AnswerStatus,
        finished: &Finished<'_>,
        database: impl sqlx::PgExecutor<'_>,
    ) -> sqlx::Result<bool> {
        let stored = sqlx::query(
            "UPDATE answers
             SET status = $3, outcome = $4, fingerprint = $5, commenter = $6,
                 question = CASE WHEN $10 = ANY(deleted_ids) OR was_deleted AND $10 = comment_id
                                 THEN '' ELSE $7 END,
                 reply = CASE WHEN (was_deleted OR deleted_ids && $11) AND $3 <> 'posting'
                              THEN NULL ELSE $8 END,
                 covers = $9, asked_id = $10, read_ids = $11,
                 deleted_ids = CASE WHEN deleted_ids && $11 THEN deleted_ids END,
                 is_silent = $3 <> 'posting', over_limit = false, attempts = 0,
                 finished_at = CASE WHEN $3 = 'posting' THEN NULL ELSE now() END,
                 leased_until = CASE WHEN $3 = 'posting' THEN leased_until END
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(status)
        .bind(finished.verdict)
        .bind(finished.fingerprint)
        .bind(finished.commenter)
        .bind(hide_tokens(finished.question).replace('\0', ""))
        .bind(finished.reply)
        .bind(finished.covers.map(|newest| newest.0))
        .bind(finished.asked.map(|asked| asked.0))
        .bind(finished.read.iter().map(|read| read.0).collect::<Vec<_>>())
        .execute(database)
        .await?;
        Ok(stored.rows_affected() > 0)
    }

    /// Notes that the answer is on GitHub.
    pub(super) async fn posted(&self, job: &Job, reply: CommentId) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE answers SET status = 'posted', reply_id = $3, finished_at = now(),
                                leased_until = NULL,
                                reply = CASE WHEN was_deleted OR deleted_ids IS NOT NULL
                                             THEN NULL ELSE reply END
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(reply.0)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lists the answers about findings of a pull request, the oldest first.
    pub async fn of_pull(&self, pull: PullId) -> sqlx::Result<Vec<StoredAnswer>> {
        sqlx::query_as(
            "SELECT fingerprint, comment_id IS NULL AS is_trial, commenter, question, is_silent,
                    status, outcome, note, was_edited,
                    -- It stays until it is posted, but nobody has to see it here.
                    CASE WHEN was_deleted OR deleted_ids IS NOT NULL THEN NULL
                         ELSE reply END AS reply,
                    COALESCE((SELECT asked.was_deleted FROM answers AS asked
                              WHERE asked.comment_id = answers.asked_id), was_deleted) AS was_deleted,
                    COALESCE(calls, 0) AS calls, COALESCE(tokens, 0)::int8 AS tokens,
                    spent_usd AS usd
             FROM answers LEFT JOIN LATERAL (
                 SELECT count(*) AS calls, sum(input_tokens + output_tokens) AS tokens
                 FROM model_calls WHERE answer_id = answers.id
             ) AS made ON true
             WHERE repo_id = $1 AND number = $2 AND fingerprint IS NOT NULL
             ORDER BY id",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .fetch_all(&self.pool)
        .await
    }
}

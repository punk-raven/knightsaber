use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::{FinderMemory, Fingerprint, Review};
use knightsaber_github::{CommentId, Installation, InstalledRepo, PullRequestInfo};
use sqlx::PgPool;
use sqlx::types::Json;
use time::OffsetDateTime;
use tokio::sync::Notify;

use crate::publish::Draft;
use crate::record::{self, FindingKind, Mark, StoredFinding, StoredList};
use crate::reviewer::MAX_ATTEMPTS;
use crate::summary::Report;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "review_status", rename_all = "snake_case")]
pub(crate) enum ReviewStatus {
    Queued,
    Running,
    /// Comments are being posted, so it must not be interrupted.
    Publishing,
    Posted,
    Saved,
    /// Nothing changed that needs a review.
    Skipped,
    /// The pull request is closed or a draft.
    Closed,
    Superseded,
    Failed,
    /// It costs nothing until someone with write access asks for it.
    Waiting,
}

#[derive(Debug, Clone)]
pub struct NewReview {
    pub installation_id: i64,
    pub repo_id: i64,
    /// Only for calling GitHub and for display, because it can change.
    pub repo: String,
    pub number: i64,
    pub head_sha: String,
    /// The branch it is to be merged into.
    pub base_ref: String,
}

/// A review held by one worker. `claim` stops a worker that lost its lease from changing it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Job {
    pub id: i64,
    pub claim: i32,
    pub attempts: i32,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub head_sha: String,
    pub base_ref: String,
    /// Someone with write access asked for it.
    pub approved: bool,
}

/// How far back to look for missed pull requests of a repository.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Sweep {
    pub repo_id: i64,
    pub since: OffsetDateTime,
    /// A first search takes only new requests, because it may have been there before and has
    /// forgotten which ones it has answered.
    pub comments_since: OffsetDateTime,
    until: OffsetDateTime,
    /// The repository was searched before.
    pub searched: bool,
}

/// An ended review that GitHub may not show correctly.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Unsettled {
    #[sqlx(flatten)]
    pub job: Job,
    pub check_open: bool,
}

/// File paths mapped to the version that was reviewed.
pub(crate) type FileVersions = HashMap<String, String>;

/// What earlier reviews of the same pull request covered.
#[derive(Debug, Default)]
pub(crate) struct History {
    pub reviewed_files: FileVersions,
    /// Without the minor findings, which count only while they are open.
    pub reported: HashMap<Fingerprint, StoredFinding>,
    /// All that the last review listed.
    pub listed: Vec<StoredFinding>,
}

/// The marks of what one finder model reported, for one place where findings end up.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct MarkTotal {
    pub finder: String,
    /// 1 for comments, 2 for minor findings and 3 for what was left out.
    pub place: i32,
    pub useful: i64,
    pub trivial: i64,
    pub wrong: i64,
    pub unmarked: i64,
}

/// Why a review is queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    Event,
    /// Nobody asked for it again, so what failed or found nothing to do is not repeated.
    Search,
    /// Someone with write access asked for it.
    Request,
}

/// An attempt that failed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Failure<'a> {
    pub error: &'a str,
    /// `None` when trying again cannot help.
    pub retry_in: Option<Duration>,
    /// GitHub certainly did not carry out the last request.
    pub was_refused: bool,
    /// Nothing went wrong, so it does not count as an attempt.
    pub over_limit: bool,
}

#[derive(Debug, Clone)]
pub struct Queue {
    pool: PgPool,
    added: Arc<Notify>,
}

impl Queue {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            added: Arc::default(),
        }
    }

    /// Queues a commit once for each branch it is to be merged into, and replaces unfinished reviews
    /// of the same pull request.
    pub async fn push(&self, review: &NewReview) -> sqlx::Result<()> {
        self.add(review, Cause::Event).await
    }

    /// Like [`Self::push`], for a pull request that was found by searching.
    pub(crate) async fn push_missed(&self, review: &NewReview) -> sqlx::Result<()> {
        self.add(review, Cause::Search).await
    }

    /// Like [`Self::push`], for this one commit even if its author is a stranger.
    pub(crate) async fn push_approved(&self, review: &NewReview) -> sqlx::Result<()> {
        self.add(review, Cause::Request).await
    }

    /// Stores a pull request that is only reviewed once someone asks or a new commit arrives.
    pub(crate) async fn add_waiting(&self, review: &NewReview, note: &str) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref,
                                  status, finished_at, notes)
             VALUES ($1, $2, $3, $4, $5, $6, 'waiting', now(), ARRAY[$7])
             ON CONFLICT DO NOTHING",
        )
        .bind(review.installation_id)
        .bind(review.repo_id)
        .bind(&review.repo)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .bind(note)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn add(&self, review: &NewReview, cause: Cause) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        // Events for one pull request arrive together and would otherwise lock each other's rows.
        sqlx::query("SELECT pg_advisory_xact_lock(hashint8extended($1, $2))")
            .bind(review.repo_id)
            .bind(review.number)
            .execute(&mut *transaction)
            .await?;
        if cause == Cause::Request {
            // A worker may be finding out at this moment that nobody has asked yet.
            sqlx::query(
                "UPDATE reviews SET approved = true
                 WHERE repo_id = $1 AND number = $2 AND head_sha = $3 AND base_ref = $4",
            )
            .bind(review.repo_id)
            .bind(review.number)
            .bind(&review.head_sha)
            .bind(&review.base_ref)
            .execute(&mut *transaction)
            .await?;
        }
        let queued: bool = sqlx::query_scalar(
            "WITH queued AS (
                 INSERT INTO reviews AS r
                     (installation_id, repo_id, repo, number, head_sha, base_ref, approved)
                 VALUES ($1, $2, $3, $4, $5, $6, $8)
                 ON CONFLICT (repo_id, number, head_sha, base_ref) DO UPDATE
                 SET status = 'queued', attempts = 0, claim = r.claim + 1, available_at = now(),
                     leased_until = NULL, error = NULL, finished_at = NULL, draft = NULL,
                     found = NULL, over_limit = false, notes = '{}',
                     spent_usd = CASE WHEN $8 THEN 0 ELSE r.spent_usd END,
                     installation_id = excluded.installation_id, repo = excluded.repo
                 WHERE r.status IN ('superseded', 'closed')
                    OR $7 AND r.status IN ('failed', 'skipped', 'waiting')
                 RETURNING id
             ), replaced AS (
                 UPDATE reviews
                 SET status = 'superseded', finished_at = now(), draft = NULL, found = NULL
                 WHERE repo_id = $2 AND number = $4 AND (head_sha, base_ref) <> ($5, $6)
                   AND status IN ('queued', 'running', 'waiting') AND EXISTS (SELECT FROM queued)
             )
             SELECT EXISTS (SELECT FROM queued)",
        )
        .bind(review.installation_id)
        .bind(review.repo_id)
        .bind(&review.repo)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .bind(cause != Cause::Search)
        .bind(cause == Cause::Request)
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        if queued {
            self.added.notify_one();
        }
        Ok(())
    }

    /// Keeps what a person knows the pull request by. The review does not wait for a locked row,
    /// because this is done again before it is published.
    pub(crate) async fn describe(&self, job: &Job, info: &PullRequestInfo) -> sqlx::Result<()> {
        // Postgres does not accept this character.
        let plain = |text: &str| text.replace('\0', "");
        sqlx::query(
            "UPDATE reviews SET title = $3, author = $4, head_ref = $5
             WHERE id = (SELECT id FROM reviews WHERE id = $1 AND claim = $2
                         FOR NO KEY UPDATE SKIP LOCKED)",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(plain(&info.title))
        .bind(info.author.as_ref().map(|author| &author.login))
        .bind(plain(&info.head_ref))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Resolves when this process has queued a review.
    pub(crate) async fn wait_for_push(&self) {
        self.added.notified().await;
    }

    /// Leaves out pull requests that are being posted to, so the next review knows what was reported.
    pub(crate) async fn claim(&self, lease: Duration) -> sqlx::Result<Option<Job>> {
        sqlx::query_as(
            "UPDATE reviews
             SET status = 'running', attempts = attempts + 1, claim = claim + 1,
                 over_limit = false,
                 leased_until = now() + make_interval(secs => $1)
             WHERE id = (
                 SELECT id FROM reviews AS waiting
                 WHERE status = 'queued' AND available_at <= now() AND NOT EXISTS (
                     SELECT FROM reviews AS other
                     WHERE other.repo_id = waiting.repo_id AND other.number = waiting.number
                       AND other.status = 'publishing'
                 )
                 ORDER BY available_at
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
             )
             RETURNING id, claim, attempts, installation_id, repo_id, repo, number, head_sha, base_ref,
                       approved",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Queues reviews whose worker died. The next one asks GitHub what was already posted.
    pub(crate) async fn recover_abandoned(&self) -> sqlx::Result<u64> {
        let result = sqlx::query(
            "UPDATE reviews
             SET status = CASE WHEN attempts < $1 THEN 'queued' ELSE 'failed' END::review_status,
                 finished_at = CASE WHEN attempts < $1 THEN NULL ELSE now() END,
                 draft = CASE WHEN attempts < $1 THEN draft END,
                 found = CASE WHEN attempts < $1 THEN found END,
                 error = 'The reviewer stopped unexpectedly', leased_until = NULL
             WHERE id IN (
                 SELECT id FROM reviews
                 WHERE status IN ('running', 'publishing') AND leased_until < now()
                 FOR UPDATE SKIP LOCKED
             )",
        )
        .bind(MAX_ATTEMPTS)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Returns false when this worker no longer holds the review.
    pub(crate) async fn renew(&self, job: &Job, lease: Duration) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE reviews SET leased_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND claim = $2 AND status IN ('running', 'publishing')",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(lease.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Returns false when a newer commit has replaced this review.
    pub(crate) async fn start_publishing(
        &self,
        job: &Job,
        has_findings: bool,
    ) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE reviews SET status = 'publishing', posting = $3
             WHERE id = $1 AND claim = $2 AND status = 'running'",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(has_findings)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// A review that would wait for someone to ask starts over when that has just happened.
    pub(crate) async fn finish(&self, job: &Job, status: ReviewStatus) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews
             SET status = CASE WHEN $3 = 'waiting' AND approved THEN 'queued' ELSE $3 END,
                 finished_at = CASE WHEN $3 = 'waiting' AND approved THEN NULL ELSE now() END,
                 error = NULL, leased_until = NULL, draft = NULL, found = NULL,
                 posting = posting AND $3 <> 'posted'
             WHERE id = $1 AND claim = $2 AND status IN ('running', 'publishing')",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Gives an unfinished review back without using up an attempt.
    ///
    /// Returns false when it is being posted, which must not be interrupted.
    pub(crate) async fn release(&self, job: &Job) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE reviews
             SET status = 'queued', attempts = attempts - 1, available_at = now(),
                 leased_until = NULL
             WHERE id = $1 AND claim = $2 AND status = 'running'",
        )
        .bind(job.id)
        .bind(job.claim)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Queues the review again after `retry_in`, or ends it.
    pub(crate) async fn fail(&self, job: &Job, failure: Failure<'_>) -> sqlx::Result<()> {
        // The random part keeps reviews that failed together from all coming back together.
        sqlx::query(
            "UPDATE reviews
             SET status = CASE WHEN $4 IS NULL THEN 'failed' ELSE 'queued' END::review_status,
                 finished_at = CASE WHEN $4 IS NULL THEN now() END,
                 available_at = COALESCE(
                     now() + make_interval(secs => $4 + random() * LEAST($4 / 4, 600)),
                     available_at),
                 draft = CASE WHEN $4 IS NOT NULL THEN draft END,
                 found = CASE WHEN $4 IS NOT NULL THEN found END,
                 over_limit = $6, attempts = attempts - $6::int,
                 error = $3, leased_until = NULL, posting = posting AND NOT $5
             WHERE id = $1 AND claim = $2 AND status IN ('running', 'publishing')",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(failure.error)
        .bind(failure.retry_in.map(|wait| wait.as_secs_f64()))
        .bind(failure.was_refused)
        .bind(failure.over_limit)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lets reviews that wait for the next day try again now, because the limit may be higher.
    pub(crate) async fn resume_over_limit(&self) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews SET available_at = now() WHERE status = 'queued' AND over_limit",
        )
        .execute(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(())
    }

    /// Counts the reviews that wait until there is money to spend again.
    pub(crate) async fn count_over_limit(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM reviews WHERE status = 'queued' AND over_limit")
            .fetch_one(&self.pool)
            .await
    }

    /// Keeps what the finder answered, for the next attempt.
    pub(crate) async fn keep_found(&self, job: &Job, found: &FinderMemory) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews SET found = $3
             WHERE id = $1 AND claim = $2 AND status IN ('queued', 'running')",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(Json(found))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns what the finder answered in earlier attempts.
    pub(crate) async fn found(&self, job: &Job) -> sqlx::Result<FinderMemory> {
        let found: Option<Json<FinderMemory>> =
            sqlx::query_scalar("SELECT found FROM reviews WHERE id = $1 AND claim = $2")
                .bind(job.id)
                .bind(job.claim)
                .fetch_optional(&self.pool)
                .await?
                .flatten();
        Ok(found.map(|Json(found)| found).unwrap_or_default())
    }

    /// Stores the result. Only the draft quotes code, and it goes away with the last attempt.
    pub(crate) async fn record(
        &self,
        job: &Job,
        review: &Review,
        findings: &[StoredFinding],
        reviewed_files: &FileVersions,
        notes: &[String],
        draft: Option<&Draft>,
    ) -> sqlx::Result<()> {
        let gateways: Vec<_> = review.gateways.iter().map(|gateway| gateway.id()).collect();
        sqlx::query(
            "UPDATE reviews
             SET summary = $3, findings = $4, reviewed_files = $5, gateways = $6,
                 input_tokens = $7, output_tokens = $8, cost_usd = $9, unpriced_calls = $10,
                 dropped = $11, notes = $12, draft = $13, finder_models = $14,
                 is_partial = $15
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(Json(&review.summary))
        .bind(Json(findings))
        .bind(Json(reviewed_files))
        .bind(gateways)
        .bind(i64::try_from(review.usage.input_tokens).unwrap_or(i64::MAX))
        .bind(i64::try_from(review.usage.output_tokens).unwrap_or(i64::MAX))
        .bind(review.usage.cost_usd)
        .bind(i32::try_from(review.usage.unpriced_calls).unwrap_or(i32::MAX))
        .bind(Json(record::dropped(review)))
        .bind(notes)
        .bind(draft.map(Json))
        .bind(Vec::from_iter(&review.finder_models))
        .bind(review.is_cut_short || !review.not_reviewed.is_empty())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns the texts of an earlier attempt that could not be posted.
    pub(crate) async fn draft(&self, job: &Job) -> sqlx::Result<Option<Draft>> {
        let draft: Option<Json<Draft>> =
            sqlx::query_scalar("SELECT draft FROM reviews WHERE id = $1 AND claim = $2")
                .bind(job.id)
                .bind(job.claim)
                .fetch_optional(&self.pool)
                .await?
                .flatten();
        Ok(draft.map(|Json(draft)| draft))
    }

    /// Looks only at reviews that ended the same way, so saved reviews never hide unposted findings.
    pub(crate) async fn history(&self, job: &Job, ended: ReviewStatus) -> sqlx::Result<History> {
        let earlier: Vec<(Json<FileVersions>, Json<Vec<StoredFinding>>)> = sqlx::query_as(
            "SELECT reviewed_files, findings FROM reviews
             WHERE repo_id = $1 AND number = $2 AND status = $3
             ORDER BY finished_at DESC",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .bind(ended)
        .fetch_all(&self.pool)
        .await?;
        let mut history = History::default();
        for (index, (Json(files), Json(findings))) in earlier.into_iter().enumerate() {
            if index == 0 {
                history.reviewed_files = files;
                history.listed.clone_from(&findings);
            }
            for finding in findings {
                if finding.kind != FindingKind::Minor {
                    let fingerprint = finding.fingerprint.clone();
                    history.reported.entry(fingerprint).or_insert(finding);
                }
            }
        }
        Ok(history)
    }

    /// Changes or clears the mark of one finding.
    ///
    /// Returns false when there is no such finding, or when the review has run again since `claim`.
    pub(crate) async fn mark(
        &self,
        id: i64,
        claim: i32,
        list: StoredList,
        position: u16,
        mark: Option<Mark>,
    ) -> sqlx::Result<bool> {
        let query = match list {
            StoredList::Findings => {
                "UPDATE reviews SET findings = jsonb_set(findings, ARRAY[$3::int::text, 'mark'], $4)
                 WHERE id = $1 AND claim = $2 AND finished_at IS NOT NULL
                   AND jsonb_array_length(findings) > $3"
            }
            StoredList::Dropped => {
                "UPDATE reviews SET dropped = jsonb_set(dropped, ARRAY[$3::int::text, 'mark'], $4)
                 WHERE id = $1 AND claim = $2 AND finished_at IS NOT NULL
                   AND jsonb_array_length(dropped) > $3"
            }
        };
        let result = sqlx::query(query)
            .bind(id)
            .bind(claim)
            .bind(i32::from(position))
            .bind(Json(mark))
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Counts the marks of all stored reviews. A finding counts once, where it was first reported.
    pub(crate) async fn mark_totals(&self) -> sqlx::Result<Vec<MarkTotal>> {
        sqlx::query_as(
            "WITH marked AS (
                 SELECT finder_models, item ->> 'mark' AS mark,
                        CASE item ->> 'kind' WHEN 'minor' THEN 2 ELSE 1 END AS place
                 FROM reviews, jsonb_array_elements(findings) AS item
                 WHERE finished_at IS NOT NULL AND item -> 'carried' IS DISTINCT FROM 'true'
                 UNION ALL
                 SELECT finder_models, item ->> 'mark', 3
                 FROM reviews, jsonb_array_elements(dropped) AS item
                 WHERE finished_at IS NOT NULL
             )
             SELECT array_to_string(finder_models, ' + ') AS finder, place,
                    count(*) FILTER (WHERE mark = 'useful') AS useful,
                    count(*) FILTER (WHERE mark = 'trivial') AS trivial,
                    count(*) FILTER (WHERE mark = 'wrong') AS wrong,
                    count(*) FILTER (WHERE mark IS NULL) AS unmarked
             FROM marked GROUP BY 1, 2 ORDER BY 1, 2",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Returns the summary comment with what it says apart from the findings, if that was kept.
    pub(crate) async fn summary_comment(
        &self,
        job: &Job,
    ) -> sqlx::Result<Option<(CommentId, Option<Report>)>> {
        let known: Option<(i64, Option<Json<Report>>)> = sqlx::query_as(
            "SELECT comment_id, report FROM summary_comments
             WHERE repo_id = $1 AND number = $2",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .fetch_optional(&self.pool)
        .await?;
        Ok(known.map(|(id, report)| (CommentId(id), report.map(|Json(report)| report))))
    }

    pub(crate) async fn remember_summary_comment(
        &self,
        job: &Job,
        comment: CommentId,
        report: &Report,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO summary_comments (repo_id, number, comment_id, report)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (repo_id, number) DO UPDATE
             SET comment_id = excluded.comment_id, report = excluded.report",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .bind(comment.0)
        .bind(Json(report))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records whether GitHub may show an unfinished check for this review.
    pub(crate) async fn set_check_open(&self, job: &Job, open: bool) -> sqlx::Result<()> {
        sqlx::query("UPDATE reviews SET check_open = $3 WHERE id = $1 AND claim = $2")
            .bind(job.id)
            .bind(job.claim)
            .bind(open)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Lists reviews of the pull request, this one included, that GitHub may have accepted.
    pub(crate) async fn maybe_posted(&self, job: &Job) -> sqlx::Result<Vec<(i64, String)>> {
        sqlx::query_as(
            "SELECT id, head_sha FROM reviews
             WHERE repo_id = $1 AND number = $2 AND posting
               AND (id = $3 OR finished_at IS NOT NULL)",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .bind(job.id)
        .fetch_all(&self.pool)
        .await
    }

    /// Ends the doubt about one of the reviews from [`Self::maybe_posted`].
    pub(crate) async fn resolve_posting(&self, id: i64, was_posted: bool) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews
             SET posting = false,
                 error = CASE WHEN $2 THEN NULL ELSE error END,
                 status = CASE WHEN $2 AND finished_at IS NOT NULL
                          THEN 'posted' ELSE status END
             WHERE id = $1",
        )
        .bind(id)
        .bind(was_posted)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Takes ended reviews that GitHub may not show correctly. Each comes back until it is settled.
    pub(crate) async fn unsettled(&self) -> sqlx::Result<Vec<Unsettled>> {
        sqlx::query_as(
            "UPDATE reviews SET available_at = now() + interval '1 minute'
             WHERE id IN (
                 SELECT id FROM reviews
                 WHERE (check_open OR posting) AND available_at <= now()
                   AND finished_at < now() - interval '1 minute'
                 ORDER BY available_at
                 FOR UPDATE SKIP LOCKED
                 LIMIT 10
             )
             RETURNING id, claim, attempts, installation_id, repo_id, repo, number, head_sha,
                       base_ref, approved, check_open",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub(crate) async fn give_up_settling(&self, job: &Job) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews SET check_open = false, posting = false WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn status(&self, job: &Job) -> sqlx::Result<ReviewStatus> {
        sqlx::query_scalar("SELECT status FROM reviews WHERE id = $1")
            .bind(job.id)
            .fetch_one(&self.pool)
            .await
    }

    /// Deletes pull requests without a review for this long, so the tables stop growing.
    pub(crate) async fn forget_idle(&self, days: u32) -> sqlx::Result<u64> {
        let result = sqlx::query(
            "WITH idle AS (
                 DELETE FROM reviews AS old
                 WHERE finished_at < now() - make_interval(days => $1) AND NOT EXISTS (
                     SELECT FROM reviews AS newer
                     WHERE newer.repo_id = old.repo_id AND newer.number = old.number
                       AND (newer.finished_at IS NULL
                            OR newer.finished_at >= now() - make_interval(days => $1))
                 )
                 RETURNING repo_id, number
             ), comments AS (
                 DELETE FROM summary_comments USING idle
                 WHERE summary_comments.repo_id = idle.repo_id
                   AND summary_comments.number = idle.number
             )
             SELECT FROM idle",
        )
        .bind(i32::try_from(days).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Lists where to look for missed pull requests, starting with what has waited longest.
    ///
    /// A new installation starts at the time it was made, and a repository that joins it later starts
    /// at the previous search, so that older pull requests are left alone.
    pub(crate) async fn sweeps(
        &self,
        installation: &Installation,
        repos: &[InstalledRepo],
    ) -> sqlx::Result<Vec<Sweep>> {
        let (ids, names): (Vec<i64>, Vec<&str>) = repos
            .iter()
            .map(|repo| (repo.id, repo.full_name.as_str()))
            .unzip();
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO sweeps (repo_id, installation_id, repo, swept_until)
             SELECT id, $1, name, COALESCE(
                 (SELECT max(swept_until) FROM sweeps WHERE installation_id = $1), $4)
             FROM unnest($2::bigint[], $3::text[]) AS own (id, name)
             ON CONFLICT (repo_id) DO UPDATE
             SET installation_id = excluded.installation_id, repo = excluded.repo",
        )
        .bind(installation.id.0)
        .bind(&ids)
        .bind(names)
        .bind(installation.created_at)
        .execute(&mut *transaction)
        .await?;
        // Those that are left are archived. A missing one may come back, and goes on where it was.
        sqlx::query(
            "DELETE FROM sweeps WHERE installation_id = $1 AND repo_id <> ALL($2)
               AND NOT EXISTS (SELECT FROM missing_repos AS m WHERE m.repo_id = sweeps.repo_id)",
        )
        .bind(installation.id.0)
        .bind(&ids)
        .execute(&mut *transaction)
        .await?;
        // The clocks of GitHub and the database may differ a little.
        let sweeps = sqlx::query_as(
            "SELECT repo_id, searched, swept_until AS since,
                    CASE WHEN searched THEN swept_until
                         ELSE greatest(swept_until, now() - interval '1 day') END AS comments_since,
                    greatest(swept_until, now() - interval '5 minutes') AS until
             FROM sweeps WHERE installation_id = $1 ORDER BY swept_until",
        )
        .bind(installation.id.0)
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(sweeps)
    }

    pub(crate) async fn finish_sweep(&self, sweep: &Sweep) -> sqlx::Result<()> {
        sqlx::query("UPDATE sweeps SET swept_until = $2, searched = true WHERE repo_id = $1")
            .bind(sweep.repo_id)
            .bind(sweep.until)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether any review of the pull request is stored.
    pub(crate) async fn knows(&self, repo_id: i64, number: i64) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM reviews WHERE repo_id = $1 AND number = $2)")
            .bind(repo_id)
            .bind(number)
            .fetch_one(&self.pool)
            .await
    }
}

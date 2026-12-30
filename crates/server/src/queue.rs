use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::{Clarity, FinderMemory, Fingerprint, NotReviewed, Review};
use knightsaber_github::{CommentId, Installation, InstalledRepo, PullRequestInfo};
use sqlx::PgPool;
use sqlx::postgres::PgTransaction;
use sqlx::types::Json;
use time::OffsetDateTime;
use tokio::sync::Notify;

use crate::publish::{Draft, remove_nul_in};
use crate::record::{FindingKind, Mark, StoredDrop, StoredFinding, StoredList};
use crate::reviewer::MAX_ATTEMPTS;
use crate::scans::{Placed, Scanner, Scans};
use crate::summary::Report;

/// Why a pull request waits while reviews are started by hand.
pub(crate) const STARTED_BY_HAND: &str = "Reviews are set to Manual, so it waits. Someone with write access \
     can comment /review on the pull request, or you press \"Start review\" here.";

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

/// A pull request that waits until someone starts its review.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Held<'a> {
    pub review: &'a NewReview,
    pub title: &'a str,
    pub author: Option<&'a str>,
    /// Why it waits.
    pub note: &'a str,
}

/// Names a pull request for good, because its repository can get another name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PullId {
    pub repo_id: i64,
    pub number: i64,
}

/// What is known about the summary comment of a pull request.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SummaryComment {
    pub comment_id: i64,
    /// What it says apart from the findings.
    pub report: Json<Report>,
    /// The findings that it is about, with those that were decided.
    pub open: Json<Vec<StoredFinding>>,
    /// Changes with everything that the comment has to say.
    pub version: i32,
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

impl Job {
    pub fn pull(&self) -> PullId {
        PullId {
            repo_id: self.repo_id,
            number: self.number,
        }
    }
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
    /// Missing before the first review.
    pub last: Option<LastReview>,
    /// What a person marked as wrong or trivial. The other lists leave it out.
    pub rejected: Vec<StoredFinding>,
    /// What reviews did not tell.
    pub left_out: Vec<StoredDrop>,
}

/// The commit that the last review looked at, and the branch it was to be merged into.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct LastReview {
    pub head_sha: String,
    pub base_ref: String,
}

impl History {
    /// Tells apart what the scanners found and what the models found, in this order. Each of them
    /// decides in its own way what is still open.
    pub fn split(self) -> (Self, Self) {
        let is_scanned = |finding: &StoredFinding| finding.scanner.is_some();
        let (scanned, reported) = self
            .reported
            .into_iter()
            .partition(|(_, finding)| is_scanned(finding));
        let (listed_scanned, listed) = self.listed.into_iter().partition(is_scanned);
        let of_scanners = Self {
            reviewed_files: FileVersions::new(),
            reported: scanned,
            listed: listed_scanned,
            ..Self::default()
        };
        let of_models = Self {
            reported,
            listed,
            ..self
        };
        (of_scanners, of_models)
    }

    /// Everything that people were told, with the minor findings that are still open.
    pub fn told(self) -> HashMap<Fingerprint, StoredFinding> {
        let mut told = self.reported;
        for finding in self.listed {
            told.entry(finding.fingerprint.clone()).or_insert(finding);
        }
        told
    }
}

/// What a review keeps for the panel and for later reviews.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kept<'a> {
    pub findings: &'a [StoredFinding],
    pub dropped: &'a [StoredDrop],
    pub reviewed_files: &'a FileVersions,
    pub notes: &'a [String],
    /// How easily the changed code can be read.
    pub clarity: &'a Clarity,
}

/// The marks of what one finder model or scanner reported, for one place where findings end up.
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

/// What became of a review that someone asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Added {
    /// It is queued, under way or being posted.
    Coming,
    /// The commit has a posted review, and nothing is left for another one.
    Posted,
    /// The same, but nothing was posted.
    Saved,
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

/// Postgres does not accept this character.
fn plain(text: &str) -> String {
    text.replace('\0', "")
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

    /// Like [`Self::push`], for this one commit even if its author is a stranger. Goes on with a
    /// review that a limit has kept from some of the files.
    pub(crate) async fn push_approved(&self, review: &NewReview) -> sqlx::Result<Added> {
        self.add(review, Cause::Request).await?;
        let status: Option<ReviewStatus> = sqlx::query_scalar(
            "SELECT status FROM reviews
             WHERE repo_id = $1 AND number = $2 AND head_sha = $3 AND base_ref = $4
               AND NOT is_continued",
        )
        .bind(review.repo_id)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match status {
            Some(ReviewStatus::Posted) => Added::Posted,
            Some(ReviewStatus::Saved) => Added::Saved,
            _ => Added::Coming,
        })
    }

    /// Stores a pull request that is only reviewed once someone asks. A review that is under way
    /// moves on to the new commit, because it was started already.
    pub(crate) async fn add_waiting(&self, held: Held<'_>) -> sqlx::Result<()> {
        let Held {
            review,
            title,
            author,
            note,
        } = held;
        let mut transaction = self.lock(review).await?;
        let is_under_way: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM reviews
                            WHERE repo_id = $1 AND number = $2 AND (head_sha, base_ref) <> ($3, $4)
                              AND status IN ('queued', 'running'))",
        )
        .bind(review.repo_id)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .fetch_one(&mut *transaction)
        .await?;
        if is_under_way {
            return self.add_locked(transaction, review, Cause::Event).await;
        }
        sqlx::query(
            "WITH stored AS (
                 INSERT INTO reviews AS r (installation_id, repo_id, repo, number, head_sha,
                                           base_ref, status, finished_at, notes, title, author)
                 VALUES ($1, $2, $3, $4, $5, $6, 'waiting', now(), ARRAY[$7], $8, $9)
                 ON CONFLICT (repo_id, number, head_sha, base_ref) WHERE NOT is_continued DO UPDATE
                 SET status = 'waiting', finished_at = now(), available_at = now(),
                     claim = r.claim + 1, error = NULL, notes = excluded.notes,
                     title = excluded.title, author = excluded.author,
                     installation_id = excluded.installation_id, repo = excluded.repo
                 WHERE r.status IN ('superseded', 'closed')
                 RETURNING id
             )
             UPDATE reviews SET status = 'superseded', finished_at = now()
             WHERE repo_id = $2 AND number = $4 AND (head_sha, base_ref) <> ($5, $6)
               AND status = 'waiting' AND EXISTS (SELECT FROM stored)",
        )
        .bind(review.installation_id)
        .bind(review.repo_id)
        .bind(&review.repo)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .bind(note)
        .bind(plain(title))
        .bind(author)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    /// Events for one pull request arrive together and would otherwise lock each other's rows.
    async fn lock(&self, review: &NewReview) -> sqlx::Result<PgTransaction<'static>> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashint8extended($1, $2))")
            .bind(review.repo_id)
            .bind(review.number)
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }

    async fn add(&self, review: &NewReview, cause: Cause) -> sqlx::Result<()> {
        let transaction = self.lock(review).await?;
        self.add_locked(transaction, review, cause).await
    }

    async fn add_locked(
        &self,
        mut transaction: PgTransaction<'static>,
        review: &NewReview,
        cause: Cause,
    ) -> sqlx::Result<()> {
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
            // The earlier one keeps its results, and the new one reads only what it left out.
            sqlx::query(
                "UPDATE reviews SET is_continued = true
                 WHERE repo_id = $1 AND number = $2 AND head_sha = $3 AND base_ref = $4
                   AND has_more AND status IN ('posted', 'saved') AND NOT is_continued",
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
                 ON CONFLICT (repo_id, number, head_sha, base_ref) WHERE NOT is_continued DO UPDATE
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

    /// Lets reviews and answers that wait for the next day try again now, because the limit may be
    /// higher.
    pub(crate) async fn resume_over_limit(&self) -> sqlx::Result<()> {
        sqlx::query(
            "WITH answered AS (
                 UPDATE answers SET available_at = now() WHERE status = 'queued' AND over_limit
             )
             UPDATE reviews SET available_at = now() WHERE status = 'queued' AND over_limit",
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
        let mut found =
            serde_json::to_value(found).map_err(|error| sqlx::Error::Encode(error.into()))?;
        remove_nul_in(&mut found);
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
        kept: Kept<'_>,
        draft: Option<&Draft>,
    ) -> sqlx::Result<()> {
        let gateways: Vec<_> = review.gateways.iter().map(|gateway| gateway.id()).collect();
        sqlx::query(
            "UPDATE reviews
             SET summary = $3, findings = $4, reviewed_files = $5, gateways = $6,
                 input_tokens = $7, output_tokens = $8, dropped = $9, notes = $10, draft = $11,
                 finder_models = $12, is_partial = $13, clarity = $14, has_more = $15
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(Json(&review.summary))
        .bind(Json(kept.findings))
        .bind(Json(kept.reviewed_files))
        .bind(gateways)
        .bind(i64::try_from(review.usage.input_tokens).unwrap_or(i64::MAX))
        .bind(i64::try_from(review.usage.output_tokens).unwrap_or(i64::MAX))
        .bind(Json(kept.dropped))
        .bind(kept.notes)
        .bind(draft.map(Json))
        .bind(Vec::from_iter(&review.finder_models))
        .bind(review.is_cut_short || !review.not_reviewed.is_empty())
        .bind(Json(kept.clarity))
        .bind(review.not_reviewed.iter().any(NotReviewed::can_be_next))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores what the scanners did and found, while the models still work or after they failed.
    /// Later reviews build only on what [`Self::record`] stores.
    pub(crate) async fn record_scans(
        &self,
        job: &Job,
        scans: &Scans,
        placed: &Placed,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE reviews SET scans = $3, findings = $4, dropped = $5
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(Json(scans))
        .bind(Json(&placed.open))
        .bind(Json(&placed.dropped))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores what the panel says about a review that has nothing to [`Self::record`].
    pub(crate) async fn note(&self, job: &Job, notes: &[String]) -> sqlx::Result<()> {
        sqlx::query("UPDATE reviews SET notes = $3 WHERE id = $1 AND claim = $2")
            .bind(job.id)
            .bind(job.claim)
            .bind(notes)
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

    /// What the last review that ended this way said about how easily the code can be read.
    pub(crate) async fn last_clarity(
        &self,
        pull: PullId,
        ended: ReviewStatus,
    ) -> sqlx::Result<Clarity> {
        let clarity: Option<Option<Json<Clarity>>> = sqlx::query_scalar(
            "SELECT clarity FROM reviews WHERE repo_id = $1 AND number = $2 AND status = $3
             ORDER BY finished_at DESC LIMIT 1",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(ended)
        .fetch_optional(&self.pool)
        .await?;
        let clarity = clarity.flatten().map(|Json(clarity)| clarity);
        Ok(clarity.unwrap_or_default())
    }

    /// Looks only at reviews that ended the same way, so saved reviews never hide unposted findings.
    pub(crate) async fn history(&self, pull: PullId, ended: ReviewStatus) -> sqlx::Result<History> {
        #[derive(sqlx::FromRow)]
        struct Earlier {
            #[sqlx(flatten)]
            subject: LastReview,
            reviewed_files: Json<FileVersions>,
            findings: Json<Vec<StoredFinding>>,
            dropped: Json<Vec<StoredDrop>>,
        }
        let earlier: Vec<Earlier> = sqlx::query_as(
            "SELECT head_sha, base_ref, reviewed_files, findings, dropped FROM reviews
             WHERE repo_id = $1 AND number = $2 AND status = $3
             ORDER BY finished_at DESC",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(ended)
        .fetch_all(&self.pool)
        .await?;
        // A mark is kept where the finding was new, and counts wherever it is still open.
        let id = |finding: &StoredFinding| (finding.fingerprint.clone(), finding.title.clone());
        let findings = earlier.iter().flat_map(|review| &review.findings.0);
        let rejected: HashSet<_> = findings
            .filter(|finding| finding.is_rejected())
            .map(id)
            .collect();
        let mut history = History::default();
        for review in earlier {
            let Json(findings) = review.findings;
            let (marked, findings): (Vec<_>, Vec<_>) = findings
                .into_iter()
                .partition(|finding| rejected.contains(&id(finding)));
            let marked = marked.into_iter().filter(StoredFinding::is_rejected);
            history.rejected.extend(marked);
            let Json(dropped) = review.dropped;
            let left_out = dropped.into_iter().filter(StoredDrop::stays_left_out);
            history.left_out.extend(left_out);
            if history.last.is_none() {
                history.last = Some(review.subject);
                history.reviewed_files = review.reviewed_files.0;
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

    /// Finds what any finished review of the pull request has listed, as the newest one had it.
    pub(crate) async fn finding(
        &self,
        pull: PullId,
        fingerprint: &Fingerprint,
    ) -> sqlx::Result<Option<StoredFinding>> {
        let found: Option<Json<StoredFinding>> = sqlx::query_scalar(
            "SELECT finding FROM reviews, jsonb_array_elements(findings) AS finding
             WHERE repo_id = $1 AND number = $2 AND finished_at IS NOT NULL
               AND finding ->> 'fingerprint' = $3
             ORDER BY finished_at DESC LIMIT 1",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(fingerprint.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.map(|Json(finding)| finding))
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
                 SELECT finder_models, item ->> 'scanner' AS scanner, item ->> 'mark' AS mark,
                        CASE item ->> 'kind' WHEN 'minor' THEN 2 ELSE 1 END AS place
                 FROM reviews, jsonb_array_elements(findings) AS item
                 WHERE finished_at IS NOT NULL AND item -> 'carried' IS DISTINCT FROM 'true'
                 UNION ALL
                 SELECT finder_models, item ->> 'scanner', item ->> 'mark', 3
                 FROM reviews, jsonb_array_elements(dropped) AS item
                 WHERE finished_at IS NOT NULL
             )
             SELECT CASE scanner WHEN 'secrets' THEN $1 WHEN 'packages' THEN $2
                    WHEN 'patterns' THEN $3 WHEN 'setup' THEN $4
                    WHEN 'shortcuts' THEN $5 WHEN 'names' THEN $6
                    ELSE array_to_string(finder_models, ' + ') END AS finder, place,
                    count(*) FILTER (WHERE mark = 'useful') AS useful,
                    count(*) FILTER (WHERE mark = 'trivial') AS trivial,
                    count(*) FILTER (WHERE mark = 'wrong') AS wrong,
                    count(*) FILTER (WHERE mark IS NULL) AS unmarked
             FROM marked GROUP BY 1, 2 ORDER BY 1, 2",
        )
        .bind(Scanner::Secrets.name())
        .bind(Scanner::Packages.name())
        .bind(Scanner::Patterns.name())
        .bind(Scanner::Setup.name())
        .bind(Scanner::Shortcuts.name())
        .bind(Scanner::Names.name())
        .fetch_all(&self.pool)
        .await
    }

    pub(crate) async fn summary_comment(
        &self,
        pull: PullId,
    ) -> sqlx::Result<Option<SummaryComment>> {
        sqlx::query_as(
            "SELECT comment_id, report, open, version FROM summary_comments
             WHERE repo_id = $1 AND number = $2",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .fetch_optional(&self.pool)
        .await
    }

    /// Notes that the summary has to be written again, because people have decided something.
    pub(crate) async fn outdate_summary(&self, pull: PullId) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE summary_comments SET version = version + 1 WHERE repo_id = $1 AND number = $2",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether a review of the pull request is under way or about to begin.
    pub(crate) async fn is_reviewing(&self, pull: PullId) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM reviews WHERE repo_id = $1 AND number = $2 AND NOT over_limit
                            AND status IN ('queued', 'running', 'publishing'))",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .fetch_one(&self.pool)
        .await
    }

    /// Whether this commit was reviewed to the end.
    pub(crate) async fn has_reviewed(&self, pull: PullId, head_sha: &str) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM reviews WHERE repo_id = $1 AND number = $2
                            AND head_sha = $3 AND status IN ('posted', 'saved', 'skipped'))",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(head_sha)
        .fetch_one(&self.pool)
        .await
    }

    /// Keeps what the summary has to say.
    pub(crate) async fn remember_summary_comment(
        &self,
        pull: PullId,
        comment: CommentId,
        report: &Report,
        open: &[StoredFinding],
    ) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO summary_comments (repo_id, number, comment_id, report, open)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (repo_id, number) DO UPDATE
             SET comment_id = excluded.comment_id, report = excluded.report, open = excluded.open,
                 version = summary_comments.version + 1",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(comment.0)
        .bind(Json(report))
        .bind(Json(open))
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
             ), searches AS (
                 DELETE FROM secret_searches USING idle
                 WHERE secret_searches.repo_id = idle.repo_id
                   AND secret_searches.number = idle.number
             ), answered AS (
                 DELETE FROM answers USING idle
                 WHERE answers.repo_id = idle.repo_id AND answers.number = idle.number
             ), decided AS (
                 DELETE FROM finding_decisions USING idle
                 WHERE finding_decisions.repo_id = idle.repo_id
                   AND finding_decisions.number = idle.number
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

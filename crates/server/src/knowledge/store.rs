use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::knowledge::{Claim, Evidence, Kind, LeftOut, Part, Rationale, RuleFiles};
use knightsaber_llm::CallStep;
use sha2::{Digest, Sha256};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use tokio::sync::Notify;

use super::guides::GuideVersions;
use crate::queue::Failure;
use crate::repos::KnownRepo;
use crate::reviewer::MAX_ATTEMPTS;

/// More places than this are not an exception but another way of doing things.
const MAX_ALLOWED_FILES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "reading_status", rename_all = "snake_case")]
pub(crate) enum ReadingStatus {
    Queued,
    Running,
    Done,
    /// A spending limit ended it early.
    Partial,
    Failed,
    Cancelled,
}

/// What a reading looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum ReadingKind {
    Written,
    /// Rules that the code keeps to although nobody wrote them down.
    Unwritten,
}

impl ReadingKind {
    /// The steps that ask a model.
    pub const fn steps(self) -> &'static [CallStep] {
        match self {
            Self::Written => &[
                CallStep::ExtractRules,
                CallStep::SearchRules,
                CallStep::JudgeRules,
                CallStep::DoubtBreaks,
            ],
            Self::Unwritten => &[CallStep::FindUnwritten, CallStep::CheckUnwritten],
        }
    }
}

/// A reading held by one worker. `claim` stops a worker that lost its lease from changing it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct ReadingJob {
    pub id: i64,
    pub claim: i32,
    pub attempts: i32,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub kind: ReadingKind,
    pub limit_usd: f64,
}

/// A reading as the dashboard shows it.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Reading {
    pub status: ReadingStatus,
    pub commit_sha: Option<String>,
    pub files: Vec<String>,
    pub left_out: Json<Vec<LeftOut>>,
    pub error: Option<String>,
    pub created_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    /// How many rules it read, compared or suggests.
    pub rule_count: Option<i32>,
}

/// The readings of one kind that a page shows.
#[derive(Debug, Default)]
pub(crate) struct Readings {
    pub newest: Option<Reading>,
    /// The newest one that has a result.
    pub complete: Option<Reading>,
}

impl Readings {
    pub fn is_running(&self) -> bool {
        let newest = self.newest.as_ref();
        newest.is_some_and(|reading| {
            matches!(
                reading.status,
                ReadingStatus::Queued | ReadingStatus::Running
            )
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "rule_decision", rename_all = "snake_case")]
pub(crate) enum Decision {
    Open,
    InUse,
    NotUsed,
}

/// Why a rule is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum Reason {
    Unwanted,
    Outdated,
    /// It was in use, and a reading found that its text is gone.
    Replaced,
}

/// Why a confirmed rule is not used for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum Paused {
    Changed,
    Missing,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct StoredRule {
    pub id: i64,
    pub claim: Json<Claim>,
    pub evidence: Option<Json<Evidence>>,
    pub decision: Decision,
    pub reason: Option<Reason>,
    pub allowed_files: Vec<String>,
    pub decided_by: Option<String>,
    pub decided_at: Option<OffsetDateTime>,
    pub paused: Option<Paused>,
}

/// A decision about all chosen rules of one list.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Bulk {
    ConfirmAgreed,
    /// For rules that the code neither shows to be kept nor to be broken.
    UseUnconfirmed,
    DropUnconfirmed,
}

/// What the admin says about one rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Use,
    /// Use it, except in the files that break it now.
    UseWithExceptions,
    Drop(Reason),
    AskAgain,
}

/// A rule file as it was last seen.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct SeenFile {
    pub path: String,
    pub folder: String,
    pub blob_sha: String,
}

/// Where the text of a rule stands now, and what its file still says about it.
#[derive(Debug)]
pub(super) struct Standing {
    pub lines: (u32, u32),
    pub rationale: Rationale,
}

/// How a reading ended that was not interrupted.
#[derive(Debug, Default)]
pub(super) struct Outline {
    /// Why it is only a part.
    pub cut_short: Option<String>,
    pub left_out: Vec<LeftOut>,
}

#[derive(Debug, Clone)]
pub(crate) struct KnowledgeStore {
    pool: PgPool,
    added: Arc<Notify>,
}

/// The files that may be allowed to break the rule, if they are few enough to name.
pub(crate) fn allowable_files(evidence: &Evidence) -> Option<Vec<String>> {
    let is_complete = evidence.against.len() == evidence.tally.against as usize;
    let paths = evidence.against.iter().map(|place| place.path.clone());
    let paths: BTreeSet<String> = paths.collect();
    let fits = (1..=MAX_ALLOWED_FILES).contains(&paths.len());
    (is_complete && fits).then(|| paths.into_iter().collect())
}

impl KnowledgeStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            added: Arc::default(),
        }
    }

    pub(super) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Lists the repositories that the App is installed on.
    pub async fn repos(&self) -> sqlx::Result<Vec<KnownRepo>> {
        sqlx::query_as(
            "SELECT installation_id, repo_id, repo FROM sweeps
             WHERE repo IS NOT NULL AND repo_id NOT IN (SELECT repo_id FROM missing_repos)
             ORDER BY lower(repo), repo_id",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Counts the rules that need an answer in each repository that the App is installed on.
    pub async fn questions(&self) -> sqlx::Result<Vec<(i64, String, i64)>> {
        sqlx::query_as(
            "SELECT repo_id, sweeps.repo, count(*) FROM rules JOIN sweeps USING (repo_id)
             WHERE decision = 'open' AND evidence IS NOT NULL AND sweeps.repo IS NOT NULL
               AND repo_id NOT IN (SELECT repo_id FROM missing_repos)
             GROUP BY repo_id, sweeps.repo ORDER BY lower(sweeps.repo), repo_id",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Queues a reading unless one is under way. Returns false for an unknown repository.
    pub async fn request(
        &self,
        repo_id: i64,
        kind: ReadingKind,
        limit_usd: f64,
    ) -> sqlx::Result<bool> {
        let is_known: bool = sqlx::query_scalar(
            "WITH known AS (
                 SELECT installation_id, repo_id, repo FROM sweeps
                 WHERE repo_id = $1 AND repo IS NOT NULL
                   AND repo_id NOT IN (SELECT repo_id FROM missing_repos)
             ), added AS (
                 INSERT INTO rule_readings (installation_id, repo_id, repo, limit_usd, kind)
                 SELECT installation_id, repo_id, repo, $2, $3 FROM known
                 ON CONFLICT (repo_id) WHERE status IN ('queued', 'running') DO NOTHING
             )
             SELECT EXISTS (SELECT FROM known)",
        )
        .bind(repo_id)
        .bind(limit_usd)
        .bind(kind)
        .fetch_one(&self.pool)
        .await?;
        self.added.notify_one();
        Ok(is_known)
    }

    /// Ends an unfinished reading. What it has already saved stays.
    pub async fn cancel(&self, repo_id: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE rule_readings
             SET status = 'cancelled', claim = claim + 1, leased_until = NULL, finished_at = now(),
                 error = NULL
             WHERE repo_id = $1 AND status IN ('queued', 'running')",
        )
        .bind(repo_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Resolves when this process has queued a reading.
    pub async fn wait_for_request(&self) {
        self.added.notified().await;
    }

    pub(super) async fn claim(&self, lease: Duration) -> sqlx::Result<Option<ReadingJob>> {
        sqlx::query_as(
            "UPDATE rule_readings
             SET status = 'running', attempts = attempts + 1, claim = claim + 1,
                 leased_until = now() + make_interval(secs => $1)
             WHERE id = (
                 SELECT id FROM rule_readings
                 WHERE status = 'queued' AND available_at <= now()
                 ORDER BY available_at
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
             )
             RETURNING id, claim, attempts, installation_id, repo_id, repo, kind, limit_usd",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Queues readings whose worker died. What they saved is not read again.
    pub async fn recover_abandoned(&self) -> sqlx::Result<u64> {
        let result = sqlx::query(
            "UPDATE rule_readings
             SET status = CASE WHEN attempts < $1 THEN 'queued' ELSE 'failed' END::reading_status,
                 finished_at = CASE WHEN attempts < $1 THEN NULL ELSE now() END,
                 error = 'The reviewer stopped unexpectedly', leased_until = NULL
             WHERE status = 'running' AND leased_until < now()",
        )
        .bind(MAX_ATTEMPTS)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Returns false when this worker no longer holds the reading.
    pub(super) async fn renew(&self, job: &ReadingJob, lease: Duration) -> sqlx::Result<bool> {
        let result = sqlx::query(
            "UPDATE rule_readings SET leased_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND claim = $2 AND status = 'running'",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(lease.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Gives an unfinished reading back without using up an attempt.
    pub(super) async fn release(&self, job: &ReadingJob) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE rule_readings
             SET status = 'queued', attempts = attempts - 1, available_at = now(),
                 leased_until = NULL
             WHERE id = $1 AND claim = $2 AND status = 'running'",
        )
        .bind(job.id)
        .bind(job.claim)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Queues the reading again after a while, or ends it.
    pub(super) async fn fail(&self, job: &ReadingJob, failure: Failure<'_>) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE rule_readings
             SET status = CASE WHEN $4 IS NULL THEN 'failed' ELSE 'queued' END::reading_status,
                 finished_at = CASE WHEN $4 IS NULL THEN now() END,
                 available_at = COALESCE(now() + make_interval(secs => $4), available_at),
                 error = $3, leased_until = NULL
             WHERE id = $1 AND claim = $2 AND status = 'running'",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(failure.error)
        .bind(failure.retry_in.map(|wait| wait.as_secs_f64()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Chooses the version to read. Later attempts get the one that the first attempt chose.
    pub(super) async fn pin_commit(&self, job: &ReadingJob, commit: &str) -> sqlx::Result<String> {
        sqlx::query_scalar(
            "UPDATE rule_readings SET commit_sha = COALESCE(commit_sha, $2) WHERE id = $1
             RETURNING commit_sha",
        )
        .bind(job.id)
        .bind(commit)
        .fetch_one(&self.pool)
        .await
    }

    /// The paragraphs that were read before.
    pub(super) async fn known_blocks(&self, job: &ReadingJob) -> sqlx::Result<HashSet<String>> {
        let blocks: Vec<String> = sqlx::query_scalar(
            "SELECT block FROM rule_blocks WHERE repo_id = $1 AND installation_id = $2",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(blocks.into_iter().collect())
    }

    /// Rules without a decision that this reading has not compared with the code yet.
    pub(super) async fn open_claims(&self, job: &ReadingJob) -> sqlx::Result<Vec<Claim>> {
        let claims: Vec<Json<Claim>> = sqlx::query_scalar(
            "SELECT claim FROM rules
             WHERE repo_id = $1 AND installation_id = $2 AND decision = 'open'
               AND checked_in <> $3
             ORDER BY id",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .bind(job.id)
        .fetch_all(&self.pool)
        .await?;
        Ok(claims.into_iter().map(|Json(claim)| claim).collect())
    }

    /// Saves one part of a reading. Returns false when this worker no longer holds it.
    pub(super) async fn save_part(&self, job: &ReadingJob, part: &Part) -> sqlx::Result<bool> {
        let mut transaction = self.pool.begin().await?;
        if !holds(&mut transaction, job).await? {
            return Ok(false);
        }
        for checked in &part.claims {
            let decision = if checked.claim.kind == Kind::Review {
                Decision::Open
            } else {
                Decision::NotUsed
            };
            // A decision stays, unless it was only that the text had gone.
            sqlx::query(
                "INSERT INTO rules AS r (repo_id, installation_id, fingerprint, claim, evidence,
                                         decision, checked_in)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (repo_id, fingerprint) DO UPDATE
                 SET installation_id = excluded.installation_id, claim = excluded.claim,
                     evidence = excluded.evidence, checked_in = excluded.checked_in,
                     decision = excluded.decision, reason = NULL, allowed_files = '{}',
                     decided_by = NULL, decided_at = NULL, paused = NULL
                 WHERE r.decision = 'open' OR r.reason = 'replaced'",
            )
            .bind(job.repo_id)
            .bind(job.installation_id)
            .bind(fingerprint(&checked.claim))
            .bind(Json(&checked.claim))
            .bind(checked.evidence.as_ref().map(Json))
            .bind(decision)
            .bind(job.id)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query(
            "INSERT INTO rule_blocks (repo_id, installation_id, block)
             SELECT $1, $2, block FROM unnest($3::text[]) AS block
             ON CONFLICT (repo_id, block) DO UPDATE SET installation_id = excluded.installation_id",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .bind(
            part.blocks
                .iter()
                .collect::<HashSet<_>>()
                .into_iter()
                .collect::<Vec<_>>(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Ends a reading and compares every rule with the files as they are now. A confirmed rule whose
    /// text is gone is asked again as part of the new text, once all of that has been read. Then the
    /// guides count as read too, at the same moment, so that nobody sees one without the other.
    pub(super) async fn finish(
        &self,
        job: &ReadingJob,
        files: &RuleFiles,
        outline: &Outline,
        guides: &GuideVersions,
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        if !holds(&mut transaction, job).await? {
            return Ok(());
        }
        let is_complete = outline.cut_short.is_none();
        if is_complete {
            guides.were_read(&mut transaction).await?;
        }
        let rules: Vec<(i64, Json<Claim>, Decision)> = sqlx::query_as(
            "SELECT id, claim, decision FROM rules
             WHERE repo_id = $1 AND installation_id = $2 FOR UPDATE",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .fetch_all(&mut *transaction)
        .await?;
        for (id, Json(claim), decision) in rules {
            let place = files.locate(&claim.path, &claim.source);
            match (place, decision) {
                (Some((file, lines)), _) => {
                    sqlx::query(MOVE_RULE)
                        .bind(id)
                        .bind(&file.path)
                        .bind(Json(lines))
                        .bind(Json(claim.rationale.still_in(file)))
                        .execute(&mut *transaction)
                        .await?;
                }
                (None, Decision::InUse) if is_complete => {
                    sqlx::query(
                        "UPDATE rules SET decision = 'not_used', reason = 'replaced', paused = NULL
                         WHERE id = $1",
                    )
                    .bind(id)
                    .execute(&mut *transaction)
                    .await?;
                }
                (None, Decision::InUse) => {
                    let still_there = files.all().any(|file| file.path == claim.path);
                    sqlx::query("UPDATE rules SET paused = $2 WHERE id = $1")
                        .bind(id)
                        .bind(Paused::of_gone(still_there))
                        .execute(&mut *transaction)
                        .await?;
                }
                (None, Decision::Open | Decision::NotUsed) => {
                    // A rule that was in use until now stays listed, so that its end can be seen.
                    sqlx::query(
                        "DELETE FROM rules WHERE id = $1 AND reason IS DISTINCT FROM 'replaced'",
                    )
                    .bind(id)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        self.replace_files(&mut transaction, job, files).await?;
        let left_out: Vec<&LeftOut> = files.left_out.iter().chain(&outline.left_out).collect();
        let paths: Vec<&str> = files.all().map(|file| file.path.as_str()).collect();
        sqlx::query(
            "UPDATE rule_readings
             SET status = CASE WHEN $3::text IS NULL THEN 'done' ELSE 'partial' END::reading_status,
                 error = $3, files = $4, left_out = $5, leased_until = NULL, finished_at = now(),
                 rule_count = (SELECT count(*) FROM rules WHERE repo_id = $6 AND checked_in = $1)
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(&outline.cut_short)
        .bind(paths)
        .bind(Json(left_out))
        .bind(job.repo_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    async fn replace_files(
        &self,
        connection: &mut PgConnection,
        job: &ReadingJob,
        files: &RuleFiles,
    ) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM rule_blocks WHERE repo_id = $1 AND block <> ALL($2)")
            .bind(job.repo_id)
            .bind(files.blocks().collect::<Vec<_>>())
            .execute(&mut *connection)
            .await?;
        sqlx::query("DELETE FROM rule_files WHERE repo_id = $1")
            .bind(job.repo_id)
            .execute(&mut *connection)
            .await?;
        let (paths, folders): (Vec<&str>, Vec<&str>) = files
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.folder()))
            .unzip();
        sqlx::query(
            "INSERT INTO rule_files (repo_id, installation_id, path, folder)
             SELECT $1, $2, path, folder FROM unnest($3::text[], $4::text[]) AS f (path, folder)",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .bind(paths)
        .bind(folders)
        .execute(&mut *connection)
        .await?;
        Ok(())
    }

    pub async fn readings(&self, repo_id: i64, kind: ReadingKind) -> sqlx::Result<Readings> {
        const COLUMNS: &str = "status, commit_sha, files, left_out, error, created_at, finished_at,
                               rule_count";
        let read = async |condition: &str| -> sqlx::Result<Option<Reading>> {
            let query = format!(
                "SELECT {COLUMNS} FROM rule_readings WHERE repo_id = $1 AND kind = $2 {condition}
                 ORDER BY id DESC LIMIT 1"
            );
            sqlx::query_as(sqlx::AssertSqlSafe(query))
                .bind(repo_id)
                .bind(kind)
                .fetch_optional(&self.pool)
                .await
        };
        Ok(Readings {
            newest: read("").await?,
            complete: read("AND status IN ('done', 'partial')").await?,
        })
    }

    pub async fn rules(&self, repo_id: i64) -> sqlx::Result<Vec<StoredRule>> {
        sqlx::query_as(
            "SELECT id, claim, evidence, decision, reason, allowed_files, decided_by, decided_at,
                    paused
             FROM rules WHERE repo_id = $1
             ORDER BY claim ->> 'path', (claim -> 'lines' ->> 0)::int, id",
        )
        .bind(repo_id)
        .fetch_all(&self.pool)
        .await
    }

    /// The rules that a review may use.
    pub(super) async fn confirmed(
        &self,
        installation_id: i64,
        repo_id: i64,
    ) -> sqlx::Result<Vec<StoredRule>> {
        sqlx::query_as(
            "SELECT id, claim, evidence, decision, reason, allowed_files, decided_by, decided_at,
                    paused
             FROM rules
             WHERE repo_id = $1 AND installation_id = $2 AND decision = 'in_use'
             ORDER BY id",
        )
        .bind(repo_id)
        .bind(installation_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Stores what the admin decided. Returns false when the rule is gone or was already decided.
    pub async fn answer(
        &self,
        repo_id: i64,
        rule_id: i64,
        answer: Answer,
        by: &str,
    ) -> sqlx::Result<bool> {
        let mut transaction = self.pool.begin().await?;
        let rule: Option<(Json<Claim>, Option<Json<Evidence>>, Decision)> = sqlx::query_as(
            "SELECT claim, evidence, decision FROM rules
             WHERE repo_id = $1 AND id = $2 AND reason IS DISTINCT FROM 'replaced' FOR UPDATE",
        )
        .bind(repo_id)
        .bind(rule_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((Json(claim), evidence, before)) = rule else {
            return Ok(false);
        };
        let exceptions = evidence.and_then(|Json(evidence)| allowable_files(&evidence));
        let (decision, reason, allowed) = match answer {
            Answer::Use => (Decision::InUse, None, Vec::new()),
            Answer::UseWithExceptions => match exceptions {
                Some(files) => (Decision::InUse, None, files),
                None => return Ok(false),
            },
            Answer::Drop(reason) => (Decision::NotUsed, Some(reason), Vec::new()),
            Answer::AskAgain => (Decision::Open, None, Vec::new()),
        };
        let is_possible = claim.kind == Kind::Review
            && match before {
                Decision::Open => decision != Decision::Open,
                Decision::InUse => decision == Decision::NotUsed,
                Decision::NotUsed => decision == Decision::Open,
            };
        if !is_possible {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE rules
             SET decision = $2, reason = $3, allowed_files = $4, paused = NULL,
                 decided_by = CASE WHEN $2 <> 'open' THEN $5 END,
                 decided_at = CASE WHEN $2 <> 'open' THEN now() END
             WHERE id = $1",
        )
        .bind(rule_id)
        .bind(decision)
        .bind(reason)
        .bind(allowed)
        .bind(by)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Stores one decision about many open rules, and returns how many it was. Leaves out those
    /// that were not in the list the decision is about, whoever asks for them.
    pub async fn decide(
        &self,
        repo_id: i64,
        ids: &[i64],
        choice: Bulk,
        by: &str,
    ) -> sqlx::Result<u64> {
        let unconfirmed = &["no_code", "unchecked"][..];
        let (outcomes, decision, reason) = match choice {
            Bulk::ConfirmAgreed => (&["agrees"][..], Decision::InUse, None),
            Bulk::UseUnconfirmed => (unconfirmed, Decision::InUse, None),
            Bulk::DropUnconfirmed => (unconfirmed, Decision::NotUsed, Some(Reason::Unwanted)),
        };
        let done = sqlx::query(
            "UPDATE rules
             SET decision = $3, reason = $4, decided_by = $5, decided_at = now()
             WHERE repo_id = $1 AND id = ANY($2) AND decision = 'open'
               AND evidence ->> 'outcome' = ANY($6)",
        )
        .bind(repo_id)
        .bind(ids)
        .bind(decision)
        .bind(reason)
        .bind(by)
        .bind(outcomes)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// The files with confirmed rules, as they were last seen.
    pub(super) async fn seen_files(&self, repo_id: i64) -> sqlx::Result<Vec<SeenFile>> {
        sqlx::query_as(
            "SELECT path, folder, blob_sha FROM rule_files AS f
             WHERE repo_id = $1 AND EXISTS (
                 SELECT FROM rules WHERE rules.repo_id = f.repo_id AND decision = 'in_use'
                   AND claim ->> 'path' = f.path
             )",
        )
        .bind(repo_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Pauses rules whose text is not the confirmed one, and lets those go on whose text is back.
    pub(super) async fn update_places(
        &self,
        repo_id: i64,
        file: &SeenFile,
        places: &HashMap<i64, Result<Standing, Paused>>,
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        for (id, place) in places {
            match place {
                Ok(Standing { lines, rationale }) => {
                    sqlx::query(MOVE_RULE)
                        .bind(id)
                        .bind(&file.path)
                        .bind(Json(lines))
                        .bind(Json(rationale))
                        .execute(&mut *transaction)
                        .await?;
                }
                Err(paused) => {
                    sqlx::query(
                        "UPDATE rules SET paused = $2 WHERE id = $1 AND decision = 'in_use'",
                    )
                    .bind(id)
                    .bind(paused)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        sqlx::query("UPDATE rule_files SET blob_sha = $3 WHERE repo_id = $1 AND path = $2")
            .bind(repo_id)
            .bind(&file.path)
            .bind(&file.blob_sha)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await
    }

    /// Deletes readings that ended this long ago, except those that [`Self::readings`] returns.
    pub async fn forget_old(&self, days: u32) -> sqlx::Result<u64> {
        let result = sqlx::query(
            "DELETE FROM rule_readings AS old
             WHERE finished_at < now() - make_interval(days => $1)
               AND EXISTS (
                 SELECT FROM rule_readings AS newer
                 WHERE newer.repo_id = old.repo_id AND newer.kind = old.kind AND newer.id > old.id
               )
               AND (old.status NOT IN ('done', 'partial') OR EXISTS (
                 SELECT FROM rule_readings AS newer
                 WHERE newer.repo_id = old.repo_id AND newer.kind = old.kind AND newer.id > old.id
                   AND newer.status IN ('done', 'partial')
               ))",
        )
        .bind(i32::try_from(days).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}

/// Records where the text of a rule stands now, and what its file still says about it. It is the
/// confirmed text, so the rule goes on.
const MOVE_RULE: &str = "UPDATE rules
     SET claim = claim || jsonb_build_object('path', $2::text, 'lines', $3::jsonb,
                                             'rationale', $4::jsonb),
         paused = NULL
     WHERE id = $1";

/// Locks the reading, so that it cannot be cancelled halfway through a change.
///
/// The lock lets others refer to the reading, as a model call beside this does when it is noted.
pub(super) async fn holds(connection: &mut PgConnection, job: &ReadingJob) -> sqlx::Result<bool> {
    let held: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM rule_readings WHERE id = $1 AND claim = $2 AND status = 'running'
         FOR NO KEY UPDATE",
    )
    .bind(job.id)
    .bind(job.claim)
    .fetch_optional(connection)
    .await?;
    Ok(held.is_some())
}

impl Paused {
    pub(super) fn of_gone(file_is_there: bool) -> Self {
        if file_is_there {
            Self::Changed
        } else {
            Self::Missing
        }
    }
}

/// Changes with the source text and with what the rule says, but not with its place.
fn fingerprint(claim: &Claim) -> String {
    let mut hash = Sha256::new();
    for part in claim.source.iter().chain([&claim.text]) {
        hash.update(part);
        hash.update([0]);
    }
    hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_part_is_saved_while_a_model_call_is_being_noted(pool: PgPool) {
        sqlx::query(
            "INSERT INTO rule_readings (installation_id, repo_id, repo, limit_usd)
             VALUES (5, 9, 'acme/web', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = KnowledgeStore::new(pool.clone());
        let job = store.claim(Duration::from_secs(60)).await.unwrap().unwrap();
        let mut noting = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO model_calls (reading_id, claim, step, gateway, model, input_tokens,
                                      output_tokens, turns, offset_ms, duration_ms, cost_usd,
                                      estimated_usd)
             VALUES ($1, $2, 'extract_rules', 'groq', 'coder', 1, 1, 1, 0, 1, 0, 0)",
        )
        .bind(job.id)
        .bind(job.claim)
        .execute(&mut *noting)
        .await
        .unwrap();
        let part = Part::default();
        let saved = tokio::time::timeout(Duration::from_secs(60), store.save_part(&job, &part));
        assert!(saved.await.expect("nothing to wait for").unwrap());
    }
}

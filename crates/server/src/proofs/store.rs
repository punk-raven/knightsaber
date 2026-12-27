use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knightsaber_github::CiState;
use knightsaber_proof::{AppSettings, Plan, ProofResult};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use sqlx::types::Json;
use time::{Date, OffsetDateTime};
use tokio::sync::Notify;

use super::automatic::AutomaticProofs;
use super::runner::RunnerChoice;
use super::secret;
use crate::queue::NewReview;

const KEPT_DAYS: i32 = 30;
/// Of all recordings together. The oldest ones go first.
const KEPT_BYTES: i64 = 2 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "proof_status", rename_all = "snake_case")]
pub(crate) enum ProofStatus {
    /// Nobody has looked yet whether it may run and what to try.
    Queued,
    /// The plan is ready and a workflow has to be started.
    Starting,
    Running,
    /// The workflow has ended.
    Judging,
    /// The result is ready and has to be reported.
    Posting,
    Done,
    /// A newer request or a new commit took its place.
    Replaced,
}

/// A comment that asks for a proof.
#[derive(Debug)]
pub(crate) struct ProofRequest {
    pub comment_id: i64,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub commenter: String,
}

/// A proof with everything that a worker needs and changes.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Proof {
    pub id: i64,
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
    pub commenter: String,
    pub status: ProofStatus,
    pub attempts: i32,
    pub claim: i32,
    pub title: String,
    pub description: String,
    pub head_sha: String,
    pub base_sha: String,
    pub workflow_branch: String,
    pub workflow_sha: String,
    pub app: Option<Json<AppSettings>>,
    pub plan: Json<Plan>,
    pub result: Option<Json<ProofResult>>,
    pub ci: Option<Json<CiState>>,
    pub round: i32,
    pub runner: String,
    pub run_name: String,
    pub nonce: String,
    pub run_id: Option<i64>,
    pub run_url: Option<String>,
    pub dispatching: bool,
    pub run_open: bool,
    pub falling_back: bool,
    pub cancels: i32,
    pub dispatched_at: Option<OffsetDateTime>,
    pub deadline: Option<OffsetDateTime>,
    pub spent_usd: f64,
    pub preview_token: String,
    pub was_posted: bool,
    /// It started by itself.
    pub is_automatic: bool,
    /// Someone asked for it in the panel.
    pub from_panel: bool,
    /// The day whose limit it counts for.
    pub counts_on: Option<Date>,
    pub created_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
}

impl Proof {
    /// It should have started by itself, and could not.
    pub fn never_ran(&self) -> bool {
        let has_shown_something = self.run_id.is_some()
            || self
                .result
                .as_ref()
                .is_some_and(|result| !result.items.is_empty());
        self.is_automatic && self.status == ProofStatus::Done && !has_shown_something
    }
}

/// One line in the list of proofs.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ProofRow {
    pub id: i64,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub status: ProofStatus,
    pub result: Option<Json<ProofResult>>,
    pub is_automatic: bool,
    pub never_ran: bool,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProofSettings {
    pub runner: RunnerChoice,
    /// Whether anyone with the secret address can see the previews. GitHub needs that to show them.
    pub public_previews: bool,
    /// What the model calls of one proof may cost.
    pub limit_usd: f64,
    /// For all runs of one proof together. A proof that has started keeps the limit it had.
    pub limit_minutes: u32,
    pub automatic: AutomaticProofs,
}

impl ProofSettings {
    /// The runner program keeps 5 minutes for itself, so this leaves the app as many.
    pub const LOWEST_MINUTES: u32 = 10;
    /// Somebody waits for a proof. GitHub's own runners end a job after 6 hours.
    pub const HIGHEST_MINUTES: u32 = 120;
}

impl Default for ProofSettings {
    fn default() -> Self {
        Self {
            runner: RunnerChoice::Auto,
            public_previews: false,
            limit_usd: 2.0,
            limit_minutes: 30,
            automatic: AutomaticProofs::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProofStore {
    pool: PgPool,
    changed: Arc<Notify>,
}

impl ProofStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            changed: Arc::default(),
        }
    }

    pub(super) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Keeps a request until a worker has looked who asked.
    pub async fn ask(&self, request: &ProofRequest) -> Result<()> {
        sqlx::query(
            "INSERT INTO proofs
                 (comment_id, installation_id, repo_id, repo, number, commenter, preview_token)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (comment_id) DO NOTHING",
        )
        .bind(request.comment_id)
        .bind(request.installation_id)
        .bind(request.repo_id)
        .bind(&request.repo)
        .bind(request.number)
        .bind(&request.commenter)
        .bind(secret()?)
        .execute(&self.pool)
        .await?;
        self.changed.notify_one();
        Ok(())
    }

    /// Queues a proof that someone wants in the panel, unless one of this commit was asked for and
    /// is still going on.
    pub async fn ask_in_panel(&self, review: &NewReview, title: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO proofs
                 (installation_id, repo_id, repo, number, commenter, title, head_sha, from_panel,
                  preview_token)
             SELECT $1, $2, $3, $4, '', $5, $6, true, $7
             WHERE NOT EXISTS (
                 SELECT FROM proofs WHERE repo_id = $2 AND number = $4 AND head_sha = $6
                   AND NOT is_automatic AND status NOT IN ('done', 'replaced'))",
        )
        .bind(review.installation_id)
        .bind(review.repo_id)
        .bind(&review.repo)
        .bind(review.number)
        .bind(knightsaber_proof::clean_line(title, 300))
        .bind(&review.head_sha)
        .bind(secret()?)
        .execute(&self.pool)
        .await?;
        self.changed.notify_one();
        Ok(())
    }

    /// Resolves when this process has added a proof.
    pub async fn wait_for_one(&self) {
        self.changed.notified().await;
    }

    /// Starts over with the new commit when a proof of an older one is still going on. One that
    /// started by itself only ends, and the new commit has to wait for its review like any other.
    pub async fn pushed(&self, repo_id: i64, number: i64, head_sha: &str) -> Result<()> {
        let replaced = sqlx::query(
            "WITH old AS (
                 UPDATE proofs SET status = 'replaced', claim = claim + 1, finished_at = now()
                 WHERE repo_id = $1 AND number = $2 AND status NOT IN ('done', 'replaced')
                   AND head_sha NOT IN ('', $3)
                 RETURNING *
             )
             INSERT INTO proofs
                 (installation_id, repo_id, repo, number, commenter, from_panel, preview_token)
             SELECT installation_id, repo_id, repo, number, commenter, from_panel, $4
             FROM old WHERE NOT is_automatic ORDER BY id DESC LIMIT 1",
        )
        .bind(repo_id)
        .bind(number)
        .bind(head_sha)
        .bind(secret()?)
        .execute(&self.pool)
        .await?;
        if replaced.rows_affected() > 0 {
            self.changed.notify_one();
        }
        Ok(())
    }

    /// Ends the earlier proofs of the same pull request.
    pub async fn replace_older(&self, proof: &Proof) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE proofs SET status = 'replaced', claim = claim + 1, finished_at = now()
             WHERE repo_id = $1 AND number = $2 AND id < $3
               AND status NOT IN ('done', 'replaced')",
        )
        .bind(proof.repo_id)
        .bind(proof.number)
        .bind(proof.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Takes the next step of a proof. Nobody else gets it until the lease has run out.
    pub async fn claim(&self, lease: Duration) -> sqlx::Result<Option<Proof>> {
        sqlx::query_as(
            "UPDATE proofs SET claim = claim + 1,
                               leased_until = now() + make_interval(secs => $1)
             WHERE id = (
                 SELECT id FROM proofs
                 WHERE status NOT IN ('done', 'replaced') AND available_at <= now()
                   AND (leased_until IS NULL OR leased_until < now())
                 ORDER BY available_at
                 FOR UPDATE SKIP LOCKED LIMIT 1
             )
             RETURNING *",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Returns false when the proof was replaced, taken over or given back. A renewal that arrives
    /// after the step has ended must not lock the proof again.
    pub async fn renew(&self, proof: &Proof, lease: Duration) -> sqlx::Result<bool> {
        let renewed = sqlx::query(
            "UPDATE proofs SET leased_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND claim = $2 AND leased_until IS NOT NULL",
        )
        .bind(proof.id)
        .bind(proof.claim)
        .bind(lease.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(renewed.rows_affected() > 0)
    }

    /// Stores what a worker has changed. Returns false when the proof is no longer its own.
    pub async fn save(&self, proof: &Proof) -> sqlx::Result<bool> {
        self.write(proof, None).await
    }

    /// Also gives the proof back, for the next step after a while.
    pub async fn release(&self, proof: &Proof, wait: Duration) -> sqlx::Result<bool> {
        let is_ours = self.write(proof, Some(wait)).await?;
        if wait.is_zero() {
            self.changed.notify_one();
        }
        Ok(is_ours)
    }

    async fn write(&self, proof: &Proof, wait: Option<Duration>) -> sqlx::Result<bool> {
        let written = sqlx::query(
            "UPDATE proofs SET
                 status = $3, attempts = $4, title = $5, description = $6, head_sha = $7,
                 base_sha = $8, workflow_branch = $9, workflow_sha = $10, app = $11, plan = $12,
                 result = $13, ci = $14, round = $15, runner = $16, run_name = $17, nonce = $18,
                 run_id = $19, run_url = $20, dispatching = $21, run_open = $22,
                 falling_back = $23, cancels = $24, dispatched_at = $25, deadline = $26,
                 was_posted = $27,
                 finished_at = CASE WHEN $3 = 'done'::proof_status THEN now() END,
                 available_at = CASE WHEN $28::float8 IS NULL THEN available_at
                                     ELSE now() + make_interval(secs => $28) END,
                 leased_until = CASE WHEN $28 IS NULL THEN leased_until END
             WHERE id = $1 AND claim = $2",
        )
        .bind(proof.id)
        .bind(proof.claim)
        .bind(proof.status)
        .bind(proof.attempts)
        .bind(&proof.title)
        .bind(&proof.description)
        .bind(&proof.head_sha)
        .bind(&proof.base_sha)
        .bind(&proof.workflow_branch)
        .bind(&proof.workflow_sha)
        .bind(&proof.app)
        .bind(&proof.plan)
        .bind(&proof.result)
        .bind(proof.ci)
        .bind(proof.round)
        .bind(&proof.runner)
        .bind(&proof.run_name)
        .bind(&proof.nonce)
        .bind(proof.run_id)
        .bind(&proof.run_url)
        .bind(proof.dispatching)
        .bind(proof.run_open)
        .bind(proof.falling_back)
        .bind(proof.cancels)
        .bind(proof.dispatched_at)
        .bind(proof.deadline)
        .bind(proof.was_posted)
        .bind(wait.map(|wait| wait.as_secs_f64()))
        .execute(&self.pool)
        .await?;
        Ok(written.rows_affected() > 0)
    }

    /// Leaves no trace of a request by someone who may not ask.
    pub async fn forget(&self, proof: &Proof) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM proofs WHERE id = $1 AND claim = $2")
            .bind(proof.id)
            .bind(proof.claim)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Lists proofs that have ended while their workflow may still be running.
    pub async fn leftover_runs(&self) -> sqlx::Result<Vec<Proof>> {
        sqlx::query_as(
            "UPDATE proofs SET available_at = now() + interval '15 seconds'
             WHERE id IN (
                 SELECT id FROM proofs
                 WHERE status IN ('done', 'replaced') AND (run_open OR dispatching)
                   AND available_at <= now()
                 FOR UPDATE SKIP LOCKED LIMIT 10
             )
             RETURNING *",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Keeps what became of the run of a proof that has ended.
    pub async fn save_leftover(&self, proof: &Proof) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE proofs SET run_id = $2, run_open = $3, dispatching = $4, cancels = $5
             WHERE id = $1 AND status IN ('done', 'replaced')",
        )
        .bind(proof.id)
        .bind(proof.run_id)
        .bind(proof.run_open)
        .bind(proof.dispatching)
        .bind(proof.cancels)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores files in place of earlier ones with the same name.
    pub async fn save_files(
        &self,
        proof: &Proof,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        for (name, bytes) in files {
            sqlx::query(
                "INSERT INTO proof_files (proof_id, name, bytes)
                 SELECT id, $3, $4 FROM proofs WHERE id = $1 AND claim = $2
                 ON CONFLICT (proof_id, name) DO UPDATE SET bytes = excluded.bytes",
            )
            .bind(proof.id)
            .bind(proof.claim)
            .bind(name)
            .bind(bytes)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await
    }

    /// Returns the names of the stored files.
    pub async fn file_names(&self, proof_id: i64) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar("SELECT name FROM proof_files WHERE proof_id = $1 ORDER BY name")
            .bind(proof_id)
            .fetch_all(&self.pool)
            .await
    }

    /// Returns the size of a file and the wanted part of it, counted from 0.
    pub async fn file(
        &self,
        proof_id: i64,
        name: &str,
        part: Range<i32>,
    ) -> sqlx::Result<Option<(i32, Vec<u8>)>> {
        sqlx::query_as(
            "SELECT octet_length(bytes), substring(bytes FROM $3 + 1 FOR $4)
             FROM proof_files WHERE proof_id = $1 AND name = $2",
        )
        .bind(proof_id)
        .bind(name)
        .bind(part.start)
        .bind(part.end - part.start)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn preview(&self, token: &str, name: &str) -> sqlx::Result<Option<Vec<u8>>> {
        sqlx::query_scalar(
            "SELECT bytes FROM proof_files JOIN proofs ON proofs.id = proof_id
             WHERE preview_token = $1 AND name = $2 AND was_posted",
        )
        .bind(token)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get(&self, id: i64) -> sqlx::Result<Option<Proof>> {
        sqlx::query_as("SELECT * FROM proofs WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Lists the newest proofs. Requests that nobody has looked at yet are left out, because a
    /// stranger may have made them.
    pub async fn recent(
        &self,
        repo_id: Option<i64>,
        before: Option<i64>,
        limit: i64,
    ) -> sqlx::Result<Vec<ProofRow>> {
        sqlx::query_as(
            "SELECT id, repo, number, title, status, result, is_automatic, created_at,
                    is_automatic AND status = 'done' AND run_id IS NULL
                        AND jsonb_array_length(COALESCE(result -> 'items', '[]')) = 0 AS never_ran
             FROM proofs
             WHERE ($1::int8 IS NULL OR id < $1) AND head_sha <> ''
               AND ($3::int8 IS NULL OR repo_id = $3)
             ORDER BY id DESC LIMIT $2",
        )
        .bind(before)
        .bind(limit)
        .bind(repo_id)
        .fetch_all(&self.pool)
        .await
    }

    /// How many proofs `recent` can list.
    pub async fn count(&self, repo_id: Option<i64>) -> sqlx::Result<usize> {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM proofs
             WHERE head_sha <> '' AND ($1::int8 IS NULL OR repo_id = $1)",
        )
        .bind(repo_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(count).unwrap_or_default())
    }

    pub async fn comment(&self, proof: &Proof) -> sqlx::Result<Option<i64>> {
        sqlx::query_scalar(
            "SELECT comment_id FROM proof_comments WHERE repo_id = $1 AND number = $2",
        )
        .bind(proof.repo_id)
        .bind(proof.number)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn save_comment(&self, proof: &Proof, comment_id: i64) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO proof_comments (repo_id, number, comment_id) VALUES ($1, $2, $3)
             ON CONFLICT (repo_id, number) DO UPDATE SET comment_id = excluded.comment_id",
        )
        .bind(proof.repo_id)
        .bind(proof.number)
        .bind(comment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn settings(&self) -> sqlx::Result<ProofSettings> {
        let stored: Option<Json<ProofSettings>> =
            sqlx::query_scalar("SELECT data FROM proof_settings")
                .fetch_optional(&self.pool)
                .await?;
        Ok(stored.map(|Json(settings)| settings).unwrap_or_default())
    }

    /// Changes a part of the settings, without losing what is changed elsewhere at the same time.
    pub async fn change_settings(
        &self,
        change: impl FnOnce(&mut ProofSettings),
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("LOCK TABLE proof_settings IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        let stored: Option<Json<ProofSettings>> =
            sqlx::query_scalar("SELECT data FROM proof_settings")
                .fetch_optional(&mut *transaction)
                .await?;
        let mut settings = stored.map(|Json(settings)| settings).unwrap_or_default();
        change(&mut settings);
        sqlx::query(
            "INSERT INTO proof_settings (data) VALUES ($1)
             ON CONFLICT (id) DO UPDATE SET data = excluded.data",
        )
        .bind(Json(settings))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    /// Deletes old proofs, and the oldest recordings once there are too many.
    pub async fn forget_old(&self) -> sqlx::Result<u64> {
        let deleted = sqlx::query(
            "DELETE FROM proofs WHERE created_at < now() - make_interval(days => $1)
               AND status IN ('done', 'replaced') AND NOT run_open",
        )
        .bind(KEPT_DAYS)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "DELETE FROM proof_files USING (
                 SELECT id, sum(size) OVER (ORDER BY id DESC) AS total FROM (
                     SELECT proof_id AS id, sum(octet_length(bytes)) AS size
                     FROM proof_files GROUP BY proof_id
                 ) AS sizes
             ) AS kept
             WHERE proof_files.proof_id = kept.id AND kept.total > $1",
        )
        .bind(KEPT_BYTES)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_late_renewal_does_not_lock_a_proof_that_was_given_back(pool: PgPool) {
        sqlx::raw_sql(
            "INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token)
             VALUES (5, 9, 'acme/web', 7, 'dev', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let store = ProofStore::new(pool);
        let lease = Duration::from_secs(120);
        let proof = store.claim(lease).await.unwrap().unwrap();
        assert!(store.renew(&proof, lease).await.unwrap());

        assert!(store.release(&proof, Duration::ZERO).await.unwrap());
        assert!(!store.renew(&proof, lease).await.unwrap());
        assert!(store.claim(lease).await.unwrap().is_some());
    }
}

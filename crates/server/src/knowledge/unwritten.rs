//! Rules that nobody wrote down, as suggestions. Only what an admin adds becomes knowledge that
//! reviews get.

use knightsaber_engine::knowledge::{KnownRule, Unwritten, UnwrittenRule};
use sqlx::types::Json;

use super::store::{KnowledgeStore, ReadingJob, holds};

/// Settled ones count too, so the oldest are left out before a request gets too long.
const MAX_KNOWN: i64 = 200;

/// A rule that waits for an answer.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct SuggestedRule {
    pub id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub rule: Json<UnwrittenRule>,
    pub commit_sha: String,
}

impl KnowledgeStore {
    pub async fn suggested_rules(&self) -> sqlx::Result<Vec<SuggestedRule>> {
        sqlx::query_as(
            "SELECT id, repo_id, repo, rule, commit_sha FROM unwritten_rules
             WHERE NOT is_settled ORDER BY id",
        )
        .fetch_all(self.pool())
        .await
    }

    /// An admin has added it or does not want it.
    pub async fn settle_suggested(&self, id: i64) -> sqlx::Result<()> {
        sqlx::query("UPDATE unwritten_rules SET is_settled = true WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Everything that must not be suggested: what was before, whatever became of it, what the admin
    /// wrote, what people said, and the rules from files. The newest come first.
    pub(super) async fn known_rules(&self, job: &ReadingJob) -> sqlx::Result<Vec<KnownRule>> {
        let known: Vec<(String, String)> = sqlx::query_as(
            "SELECT text, keeps FROM (
                 SELECT 1 AS place, id, rule ->> 'text' AS text, rule ->> 'keeps' AS keeps
                 FROM unwritten_rules WHERE repo_id = $1
                 UNION ALL
                 SELECT 2, id, text, '' FROM own_knowledge WHERE is_for(repos, $1)
                 UNION ALL
                 SELECT 3, id, text, '' FROM lessons WHERE repo_id = $1
                 UNION ALL
                 SELECT 4, id, claim ->> 'text', '' FROM rules WHERE repo_id = $1
             ) AS known ORDER BY place, id DESC LIMIT $2",
        )
        .bind(job.repo_id)
        .bind(MAX_KNOWN)
        .fetch_all(self.pool())
        .await?;
        let known = known.into_iter();
        Ok(known
            .map(|(text, keeps)| KnownRule { text, keeps })
            .collect())
    }

    /// Ends a run and keeps what it found, unless it was cancelled in the meantime.
    pub(super) async fn finish_search(
        &self,
        job: &ReadingJob,
        commit: &str,
        found: &Unwritten,
        cut_short: Option<&str>,
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool().begin().await?;
        if !holds(&mut transaction, job).await? {
            return Ok(());
        }
        let rules: Vec<Json<&UnwrittenRule>> = found.rules.iter().map(Json).collect();
        sqlx::query(
            "WITH added AS (
                 INSERT INTO unwritten_rules (repo_id, installation_id, repo, rule, commit_sha)
                 SELECT $3, $4, $5, rule, $6 FROM unnest($7::jsonb[]) AS rule
                 ON CONFLICT DO NOTHING RETURNING id
             )
             UPDATE rule_readings
             SET status = CASE WHEN $8::text IS NULL THEN 'done' ELSE 'partial' END::reading_status,
                 error = $8, leased_until = NULL, finished_at = now(),
                 rule_count = (SELECT count(*) FROM added)
             WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(job.repo_id)
        .bind(job.installation_id)
        .bind(&job.repo)
        .bind(commit)
        .bind(rules)
        .bind(cut_short)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }
}

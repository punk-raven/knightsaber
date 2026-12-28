//! Deletes what is kept about repositories that the App is no longer installed on, but only after a
//! while. A single answer of GitHub can be wrong, and what people decided about rules cannot be
//! found out again.

use sqlx::{AssertSqlSafe, PgConnection, PgPool};

use crate::repos;

/// How long every look has to miss a repository.
const MISSING_DAYS: i32 = 7;
/// After a longer pause between two looks, for example while the server was off, the days are
/// counted from the start again.
const LONGEST_PAUSE_DAYS: i32 = 1;

/// The tables that name the repository and the installation of a row. What hangs on their rows goes
/// with them. Reviews are not here, because they are deleted by their age. Prompts, knowledge and
/// proofs for chosen repositories are not here either, see [`repos::forget`].
const TABLES: [&str; 15] = [
    "sweeps",
    "rules",
    "rule_blocks",
    "rule_files",
    "rule_guides",
    "rule_readings",
    "proofs",
    "repo_prompts",
    "secret_searches",
    "answers",
    "lessons",
    "unwritten_rules",
    "memories",
    "merges",
    "merged_comments",
];

/// These name them too. They are deleted by their age, but follow a repository to another
/// installation, which it also gets when the App is replaced.
const ONLY_MOVED: [&str; 2] = ["reviews", "review_requests"];

/// The only place that decides when a repository is gone.
#[derive(Debug, Clone)]
pub(crate) struct MissingRepos {
    pool: PgPool,
}

impl MissingRepos {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Takes in which installations there are. The repositories of all others are missing.
    pub async fn see_installations(&self, installed: &[i64]) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        mark(&mut transaction, "installation_id <> ALL($1)", installed, 0).await?;
        transaction.commit().await
    }

    /// Takes in which repositories an installation has, with the archived ones. What is known about
    /// them stays theirs when the App was installed anew or the repository has moved.
    pub async fn see_repos(&self, installation_id: i64, listed: &[i64]) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        for table in TABLES.into_iter().chain(ONLY_MOVED) {
            let query = format!(
                "UPDATE {table} SET installation_id = $1
                 WHERE repo_id = ANY($2) AND installation_id <> $1"
            );
            sqlx::query(AssertSqlSafe(query))
                .bind(installation_id)
                .bind(listed)
                .execute(&mut *transaction)
                .await?;
        }
        // After a long time, its open pull requests are treated like those of a new repository.
        sqlx::query(
            "WITH back AS (
                 DELETE FROM missing_repos WHERE repo_id = ANY($1) RETURNING repo_id, first_missed
             )
             UPDATE sweeps SET searched = false FROM back
             WHERE sweeps.repo_id = back.repo_id
               AND back.first_missed < now() - make_interval(days => $2)",
        )
        .bind(listed)
        .bind(LONGEST_PAUSE_DAYS)
        .execute(&mut *transaction)
        .await?;
        repos::welcome_back(&mut transaction, listed).await?;
        let is_gone = "installation_id = $2 AND repo_id <> ALL($1)";
        mark(&mut transaction, is_gone, listed, installation_id).await?;
        transaction.commit().await
    }

    /// Deletes everything about repositories that were missed for long enough, and returns how many
    /// repositories it was. One with a new event is not gone, whatever the last look has said.
    pub async fn delete_gone(&self) -> sqlx::Result<usize> {
        let mut transaction = self.pool.begin().await?;
        let gone: Vec<i64> = sqlx::query_scalar(
            "DELETE FROM missing_repos AS m
             WHERE last_missed >= first_missed + make_interval(days => $1)
               AND NOT EXISTS (SELECT FROM proofs WHERE repo_id = m.repo_id
                               AND created_at > now() - interval '1 hour')
               AND NOT EXISTS (SELECT FROM reviews WHERE repo_id = m.repo_id
                               AND created_at > now() - interval '1 hour')
             RETURNING repo_id",
        )
        .bind(MISSING_DAYS)
        .fetch_all(&mut *transaction)
        .await?;
        if gone.is_empty() {
            return Ok(0);
        }
        for table in
            TABLES
                .into_iter()
                .chain(["proof_comments", "own_proof_results", "finding_decisions"])
        {
            let query = format!("DELETE FROM {table} WHERE repo_id = ANY($1)");
            sqlx::query(AssertSqlSafe(query))
                .bind(&gone)
                .execute(&mut *transaction)
                .await?;
        }
        repos::forget(&mut transaction, &gone).await?;
        transaction.commit().await?;
        Ok(gone.len())
    }
}

/// Notes that this look has missed the repositories of all rows that meet the condition.
async fn mark(
    connection: &mut PgConnection,
    condition: &str,
    ids: &[i64],
    installation_id: i64,
) -> sqlx::Result<()> {
    let known = TABLES
        .map(|table| format!("SELECT repo_id FROM {table} WHERE {condition}"))
        .join(" UNION ");
    // In a fixed order, so that two servers cannot lock each other's rows.
    let query = format!(
        "INSERT INTO missing_repos AS m (repo_id)
         SELECT repo_id FROM ({known}) AS known ORDER BY repo_id
         ON CONFLICT (repo_id) DO UPDATE
         SET first_missed = CASE WHEN m.last_missed < now() - make_interval(days => $3)
                            THEN now() ELSE m.first_missed END,
             last_missed = now()"
    );
    sqlx::query(AssertSqlSafe(query))
        .bind(ids)
        .bind(installation_id)
        .bind(LONGEST_PAUSE_DAYS)
        .execute(connection)
        .await?;
    Ok(())
}

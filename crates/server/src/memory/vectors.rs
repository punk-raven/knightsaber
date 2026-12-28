//! Finds memories by what they mean, with pgvector. The server makes the table for it by itself, so
//! that a database without pgvector is missing this search and nothing else.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use knightsaber_llm::{Budget, GatewayConfig, HttpClient};
use sqlx::PgTransaction;

use super::Memories;
use super::search::{MOST_COMPARED, Question};
use crate::reviewer::Reviewer;
use crate::settings::ModelChoice;

/// How alike two texts have to be, from 0 to 1. This is a first guess. Only an evaluation with real
/// pull requests can tell a better one, for each model.
const LEAST_SIMILARITY: f64 = 0.4;
/// How many texts go into one call.
const BATCH: i64 = 32;
/// How long to leave a model alone that gave no answer.
const PAUSE: Duration = Duration::from_secs(10 * 60);
/// Longer than this, no review waits.
const MOST_WAIT: Duration = Duration::from_secs(3);
/// Keeps two servers from making the table at the same time.
const LOCK: i64 = 0x7665_6374_6f72_7321;

#[derive(Debug)]
pub(super) struct Trouble {
    model: String,
    error: String,
    until: Instant,
}

/// How far the search by meaning is, for the settings.
#[derive(Debug, Default)]
pub(crate) struct ByMeaning {
    /// Whether the database has pgvector.
    pub is_possible: bool,
    pub memories: i64,
    /// Those that have a vector of the model.
    pub ready: i64,
    /// Why the rest have none.
    pub error: Option<String>,
}

/// A model that makes vectors, and who pays for it.
pub(crate) struct Embedder {
    pub http: HttpClient,
    pub gateway: GatewayConfig,
    pub budget: Arc<dyn Budget>,
}

/// Vectors of different models have nothing to do with each other.
fn name_of(choice: &ModelChoice) -> String {
    format!("{}/{}", choice.provider().id(), choice.model())
}

/// As pgvector reads it.
fn written(vector: &[f32]) -> String {
    let numbers: Vec<_> = vector.iter().map(f32::to_string).collect();
    format!("[{}]", numbers.join(","))
}

impl Embedder {
    fn name(&self) -> String {
        let GatewayConfig {
            connection, model, ..
        } = &self.gateway;
        format!("{}/{model}", connection.kind.id())
    }

    async fn embed(&self, texts: &[&str]) -> Result<Vec<String>> {
        let vectors = self
            .http
            .embed(&self.gateway, texts, &*self.budget)
            .await
            .context("the model made no vectors")?;
        Ok(vectors.iter().map(|vector| written(vector)).collect())
    }
}

/// Deletes the vectors of what is forgotten. There is nothing to do before the table is there.
pub(super) async fn forget_vectors(
    transaction: &mut PgTransaction<'_>,
    repo_id: i64,
    numbers: &[i64],
) -> sqlx::Result<()> {
    let has_table: bool = sqlx::query_scalar(HAS_TABLE)
        .fetch_one(&mut **transaction)
        .await?;
    if has_table {
        sqlx::query("DELETE FROM memory_vectors WHERE repo_id = $1 AND number = ANY($2)")
            .bind(repo_id)
            .bind(numbers)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

const HAS_TABLE: &str = "SELECT to_regclass('memory_vectors') IS NOT NULL";

impl Memories {
    /// Those that mean something similar, the closest first.
    pub(super) async fn by_meaning(
        &self,
        question: &Question,
        embedder: &Embedder,
    ) -> Result<Vec<i64>> {
        let found = tokio::time::timeout(MOST_WAIT, self.close_to(question, embedder));
        found.await.context("the model took too long")?
    }

    async fn close_to(&self, question: &Question, embedder: &Embedder) -> Result<Vec<i64>> {
        let has_table: bool = sqlx::query_scalar(HAS_TABLE).fetch_one(&self.pool).await?;
        if !has_table {
            return Ok(Vec::new());
        }
        let model = embedder.name();
        let has_vectors: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT FROM memories JOIN memory_vectors USING (repo_id, number)
                 WHERE repo_id = $1 AND base_ref = $2 AND number <> $3 AND model = $4
             )",
        )
        .bind(question.pull.repo_id)
        .bind(&question.base_ref)
        .bind(question.pull.number)
        .bind(&model)
        .fetch_one(&self.pool)
        .await?;
        if !has_vectors {
            return Ok(Vec::new());
        }
        let vectors = embedder.embed(&[&question.text]).await?;
        // Every one is compared. An index would find too few, because it looks at the repository only
        // after it has searched.
        let close = sqlx::query_scalar(
            "WITH own AS (
                 SELECT number, merged_at,
                        CASE WHEN vector_dims(vector) = vector_dims($5::vector)
                             THEN 1 - (vector <=> $5::vector) END AS similarity
                 FROM memories JOIN memory_vectors USING (repo_id, number)
                 WHERE repo_id = $1 AND base_ref = $2 AND number <> $3 AND model = $4
                   AND summary IS NOT NULL
             )
             SELECT number FROM own WHERE similarity >= $6
             ORDER BY similarity DESC, merged_at DESC, number DESC LIMIT $7",
        )
        .bind(question.pull.repo_id)
        .bind(&question.base_ref)
        .bind(question.pull.number)
        .bind(&model)
        .bind(vectors.first())
        .bind(LEAST_SIMILARITY)
        .bind(MOST_COMPARED)
        .fetch_all(&self.pool)
        .await?;
        Ok(close)
    }

    async fn has_pgvector(&self) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_available_extensions WHERE name = 'vector')",
        )
        .fetch_one(&self.pool)
        .await
    }

    /// Returns false when the database has no pgvector.
    async fn make_table(&self) -> sqlx::Result<bool> {
        if sqlx::query_scalar(HAS_TABLE).fetch_one(&self.pool).await? {
            return Ok(true);
        }
        if !self.has_pgvector().await? {
            return Ok(false);
        }
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK)
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(
            "CREATE EXTENSION IF NOT EXISTS vector;
             CREATE TABLE IF NOT EXISTS memory_vectors (
                 repo_id bigint NOT NULL,
                 number bigint NOT NULL,
                 -- The provider and the model that made it.
                 model text NOT NULL,
                 vector vector NOT NULL,
                 PRIMARY KEY (repo_id, number),
                 FOREIGN KEY (repo_id, number) REFERENCES memories ON DELETE CASCADE
             );",
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn delete_vectors_except(&self, model: Option<&str>) -> sqlx::Result<()> {
        if sqlx::query_scalar(HAS_TABLE).fetch_one(&self.pool).await? {
            sqlx::query("DELETE FROM memory_vectors WHERE model IS DISTINCT FROM $1")
                .bind(model)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn without_vector(&self) -> sqlx::Result<Vec<(i64, i64, String)>> {
        sqlx::query_as(
            "SELECT repo_id, number, summary FROM memories
             WHERE summary IS NOT NULL
               AND NOT EXISTS (SELECT FROM memory_vectors AS own
                               WHERE (own.repo_id, own.number)
                                   = (memories.repo_id, memories.number))
             ORDER BY merged_at DESC LIMIT $1",
        )
        .bind(BATCH)
        .fetch_all(&self.pool)
        .await
    }

    async fn save_vectors(
        &self,
        model: &str,
        memories: &[(i64, i64, String)],
        vectors: &[String],
    ) -> sqlx::Result<()> {
        for ((repo_id, number, summary), vector) in memories.iter().zip(vectors) {
            // The lock waits for whoever is forgetting it, and then there is no text any more.
            sqlx::query(
                "INSERT INTO memory_vectors (repo_id, number, model, vector)
                 SELECT repo_id, number, $4, $5::vector FROM memories
                 WHERE repo_id = $1 AND number = $2 AND summary = $3 FOR SHARE
                 ON CONFLICT (repo_id, number) DO UPDATE
                 SET model = excluded.model, vector = excluded.vector",
            )
            .bind(repo_id)
            .bind(number)
            .bind(summary)
            .bind(model)
            .bind(vector)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Begins at once with what has changed in the settings.
    pub fn settings_changed(&self) {
        self.note_trouble(None);
        self.merged.notify_one();
    }

    fn note_trouble(&self, trouble: Option<Trouble>) {
        let mut noted = self.trouble.lock().unwrap_or_else(|held| held.into_inner());
        *noted = trouble;
    }

    /// What went wrong lately with this model, and whether to leave it alone for now.
    fn trouble_with(&self, model: &str) -> Option<(String, bool)> {
        let noted = self.trouble.lock().unwrap_or_else(|held| held.into_inner());
        let noted = noted.as_ref().filter(|trouble| trouble.model == model)?;
        Some((noted.error.clone(), Instant::now() < noted.until))
    }

    pub async fn progress(&self, choice: Option<&ModelChoice>) -> sqlx::Result<ByMeaning> {
        let model = choice.map(name_of).unwrap_or_default();
        let memories = "SELECT count(*) FROM memories WHERE summary IS NOT NULL";
        let ready = if sqlx::query_scalar(HAS_TABLE).fetch_one(&self.pool).await? {
            sqlx::query_scalar("SELECT count(*) FROM memory_vectors WHERE model = $1")
                .bind(&model)
                .fetch_one(&self.pool)
                .await?
        } else {
            0
        };
        Ok(ByMeaning {
            is_possible: self.has_pgvector().await?,
            memories: sqlx::query_scalar(memories).fetch_one(&self.pool).await?,
            ready,
            error: self.trouble_with(&model).map(|(error, _)| error),
        })
    }
}

impl Reviewer {
    /// Makes the vectors that are missing, and deletes those of a model that is no longer chosen.
    pub async fn update_vectors(&self) -> Result<()> {
        let settings = self.settings.load().await?;
        if !settings.memory.is_on {
            return Ok(());
        }
        let memories = &self.memories;
        let Some(choice) = settings.memory.embedding else {
            return Ok(memories.delete_vectors_except(None).await?);
        };
        let model = name_of(&choice);
        if memories
            .trouble_with(&model)
            .is_some_and(|(_, waits)| waits)
        {
            return Ok(());
        }
        let made = async {
            if !memories.make_table().await? {
                return Ok(());
            }
            memories.delete_vectors_except(Some(&model)).await?;
            loop {
                let missing = memories.without_vector().await?;
                if missing.is_empty() {
                    return Ok(());
                }
                let providers = self.providers.list().await?;
                // The settings say what is wrong with the provider.
                let Some(gateway) = choice.embedding_gateway(&providers) else {
                    return Ok(());
                };
                let embedder = Embedder {
                    http: self.http.clone(),
                    gateway,
                    budget: self.spending.server_budget(settings.limits),
                };
                let texts: Vec<_> = missing.iter().map(|(.., text)| text.as_str()).collect();
                let vectors = embedder.embed(&texts).await?;
                memories.save_vectors(&model, &missing, &vectors).await?;
            }
        };
        let result: Result<()> = made.await;
        memories.note_trouble(result.as_ref().err().map(|error| Trouble {
            model,
            error: format!("{error:#}"),
            until: Instant::now() + PAUSE,
        }));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vector_is_written_without_exponents() {
        assert_eq!(written(&[1.0, -0.5, 1e-7]), "[1,-0.5,0.0000001]");
    }
}

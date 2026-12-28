//! What merged pull requests changed. The search for bugs sees what is close to the change it looks
//! at, as something to know and never as a rule.

mod merges;
mod search;
mod vectors;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sqlx::PgPool;
use sqlx::types::Json;
use time::OffsetDateTime;
use tokio::sync::Notify;

pub(crate) use merges::Merge;
pub(crate) use search::{Found, Question};
use vectors::Trouble;
pub(crate) use vectors::{ByMeaning, Embedder};

/// The longest summary that is kept.
const MAX_SUMMARY_CHARS: usize = 1_000;
/// How many a repository keeps. The oldest merges go first, however often they were used.
const MAX_KEPT: i64 = 1_000;
/// How long after its merge a change is kept, however often it was used. Decisions last as long.
const KEPT_DAYS: i32 = 180;

#[derive(Debug, Clone)]
pub(crate) struct Memories {
    pool: PgPool,
    merged: Arc<Notify>,
    /// Why the last vectors could not be made.
    trouble: Arc<Mutex<Option<Trouble>>>,
}

/// A memory as the panel shows it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Entry {
    pub repo_id: i64,
    pub number: i64,
    pub repo: String,
    pub base_ref: String,
    pub merged_at: OffsetDateTime,
    pub summary: String,
    pub files: Json<BTreeMap<String, String>>,
    pub last_used_at: Option<OffsetDateTime>,
}

/// How many the panel lists.
pub(crate) const MOST_LISTED: i64 = 200;

impl Memories {
    /// Lists the newest ones of a repository or of all, and counts them.
    pub async fn entries(&self, repo_id: Option<i64>) -> sqlx::Result<(Vec<Entry>, i64)> {
        let count = sqlx::query_scalar(
            "SELECT count(*) FROM memories
             WHERE summary IS NOT NULL AND ($1::int8 IS NULL OR repo_id = $1)",
        );
        let count = count.bind(repo_id).fetch_one(&self.pool).await?;
        let entries = sqlx::query_as(
            "SELECT * FROM memories
             WHERE summary IS NOT NULL AND ($1::int8 IS NULL OR repo_id = $1)
             ORDER BY merged_at DESC, repo_id, number DESC LIMIT $2",
        );
        let entries = entries.bind(repo_id).bind(MOST_LISTED);
        Ok((entries.fetch_all(&self.pool).await?, count))
    }

    /// Those that somebody forgot keep their number, so that they do not come back.
    pub async fn forget_old(&self) -> sqlx::Result<u64> {
        let deleted = sqlx::query(
            "DELETE FROM memories
             WHERE summary IS NOT NULL AND merged_at < now() - make_interval(days => $1)",
        );
        let deleted = deleted.bind(KEPT_DAYS).execute(&self.pool).await?;
        Ok(deleted.rows_affected())
    }

    pub async fn entry(&self, repo_id: i64, number: i64) -> sqlx::Result<Option<Entry>> {
        sqlx::query_as(
            "SELECT * FROM memories WHERE repo_id = $1 AND number = $2 AND summary IS NOT NULL",
        )
        .bind(repo_id)
        .bind(number)
        .fetch_optional(&self.pool)
        .await
    }

    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            merged: Arc::default(),
            trouble: Arc::default(),
        }
    }
}

//! Reasons that people gave, which can become knowledge. The same one in two pull requests makes a
//! suggestion, and so does a single comment with /remember. Only an admin turns that into something
//! that reviews know.

use knightsaber_engine::answer::Lesson;
use sqlx::PgPool;

use crate::queue::PullId;

/// How many earlier lessons a model may compare a new one with.
const MAX_SHOWN: i64 = 20;
/// The oldest go first, because what comes up again is new.
const MAX_KEPT: i64 = 200;
const NEEDED: i64 = 2;

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct KnownLesson {
    pub id: i64,
    pub text: String,
}

/// A lesson that came up often enough.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Suggestion {
    pub id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub text: String,
    /// The pull requests that it comes from.
    pub numbers: Vec<i64>,
    /// Who asked for it with /remember.
    pub asked_by: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Lessons {
    pool: PgPool,
}

/// Where a lesson was given.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub installation_id: i64,
    pub repo: &'a str,
    pub pull: PullId,
}

impl Lessons {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Lists what a new lesson can be the same as, with those that an admin does not want, so that
    /// they do not come up again.
    pub(super) async fn known(&self, repo_id: i64) -> sqlx::Result<Vec<KnownLesson>> {
        sqlx::query_as("SELECT id, text FROM lessons WHERE repo_id = $1 ORDER BY id DESC LIMIT $2")
            .bind(repo_id)
            .bind(MAX_SHOWN)
            .fetch_all(&self.pool)
            .await
    }

    pub(super) async fn learn(
        &self,
        place: Place<'_>,
        lesson: &Lesson,
        known: &[KnownLesson],
    ) -> sqlx::Result<()> {
        let same = lesson.same_as.and_then(|at| known.get(at));
        let same = same.or_else(|| known.iter().find(|own| own.text == lesson.text));
        sqlx::query(
            "WITH added AS (
                 INSERT INTO lessons (repo_id, installation_id, repo, text)
                 SELECT $1, $2, $3, $4 WHERE $5::int8 IS NULL RETURNING id
             ), trimmed AS (
                 DELETE FROM lessons WHERE id IN (
                     SELECT id FROM lessons WHERE repo_id = $1 ORDER BY id DESC OFFSET $7
                 )
             )
             INSERT INTO lesson_sources (lesson_id, number)
             SELECT id, $6 FROM added
             UNION ALL SELECT id, $6 FROM lessons WHERE id = $5
             ON CONFLICT DO NOTHING",
        )
        .bind(place.pull.repo_id)
        .bind(place.installation_id)
        .bind(place.repo)
        .bind(&lesson.text)
        .bind(same.map(|own| own.id))
        .bind(place.pull.number)
        .bind(MAX_KEPT)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Suggests what somebody with write access asked to remember. What an admin has decided about
    /// already does not come up again.
    pub async fn remember(&self, place: Place<'_>, text: &str, by: &str) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        let known: Option<i64> = sqlx::query_scalar(
            "UPDATE lessons SET asked_by = COALESCE(asked_by, $3)
             WHERE id = (SELECT id FROM lessons WHERE repo_id = $1 AND text = $2 LIMIT 1)
             RETURNING id",
        )
        .bind(place.pull.repo_id)
        .bind(text)
        .bind(by)
        .fetch_optional(&mut *transaction)
        .await?;
        let id = match known {
            Some(id) => id,
            None => {
                sqlx::query_scalar(
                    "INSERT INTO lessons (repo_id, installation_id, repo, text, asked_by)
                     VALUES ($1, $2, $3, $4, $5) RETURNING id",
                )
                .bind(place.pull.repo_id)
                .bind(place.installation_id)
                .bind(place.repo)
                .bind(text)
                .bind(by)
                .fetch_one(&mut *transaction)
                .await?
            }
        };
        sqlx::query(
            "INSERT INTO lesson_sources (lesson_id, number) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(place.pull.number)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "DELETE FROM lessons WHERE id IN (
                 SELECT id FROM lessons WHERE repo_id = $1 ORDER BY id DESC OFFSET $2
             )",
        )
        .bind(place.pull.repo_id)
        .bind(MAX_KEPT)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    pub async fn suggestions(&self) -> sqlx::Result<Vec<Suggestion>> {
        sqlx::query_as(
            "SELECT id, repo_id, repo, text, asked_by, array_agg(number ORDER BY number) AS numbers
             FROM lessons JOIN lesson_sources ON lesson_id = id
             WHERE NOT is_settled GROUP BY id
             HAVING count(*) >= $1 OR asked_by IS NOT NULL ORDER BY id DESC",
        )
        .bind(NEEDED)
        .fetch_all(&self.pool)
        .await
    }

    /// An admin has added it or does not want it. It is kept, so that it does not come up again.
    pub async fn settle(&self, id: i64) -> sqlx::Result<()> {
        sqlx::query("UPDATE lessons SET is_settled = true WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

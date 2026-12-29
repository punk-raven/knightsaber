//! Locks of the database that last as long as a transaction.

use sqlx::PgPool;
use sqlx::postgres::PgTransaction;

/// Begins a transaction once no other one holds this `key`, and holds it until the end.
pub(crate) async fn begin_locked(pool: &PgPool, key: i64) -> sqlx::Result<PgTransaction<'static>> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(key)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

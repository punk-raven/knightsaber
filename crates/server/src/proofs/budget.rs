//! Keeps the model calls of a proof within its own limit, the daily one and those of the provider.

use std::time::Duration;

use knightsaber_llm::{Budget, Cost, LlmError, Pending, PlannedCall, ReservationId};
use sqlx::PgPool;

use crate::spending::{LOCK, provider_has_room};

const LOOK_AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(super) struct ProofBudget {
    pub pool: PgPool,
    pub proof_id: i64,
    pub daily_usd: f64,
    pub own_usd: f64,
}

impl ProofBudget {
    /// Returns nothing while calls that are still running might leave enough.
    async fn try_to_reserve(&self, call: PlannedCall<'_>) -> Result<Option<i64>, LlmError> {
        let mut transaction = self.pool.begin().await.map_err(accounting)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK)
            .execute(&mut *transaction)
            .await
            .map_err(accounting)?;
        let (today, held, own): (f64, f64, f64) = sqlx::query_as(
            "SELECT
                 COALESCE((SELECT sum(usd) FROM spending WHERE day = utc_today()), 0),
                 COALESCE((SELECT sum(usd) FROM reservations), 0),
                 COALESCE((SELECT spent_usd + held_usd FROM proofs WHERE id = $1), 0)",
        )
        .bind(self.proof_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(accounting)?;
        if own + call.most_usd > self.own_usd {
            return Err(LlmError::ReviewLimit {
                limit_usd: self.own_usd,
            });
        }
        if today + call.most_usd > self.daily_usd {
            return Err(LlmError::DailyLimit {
                limit_usd: self.daily_usd,
            });
        }
        if today + held + call.most_usd > self.daily_usd {
            return Ok(None);
        }
        if !provider_has_room(&mut transaction, call).await? {
            return Ok(None);
        }
        let id = sqlx::query_scalar(
            "WITH own AS (UPDATE proofs SET held_usd = held_usd + $4 WHERE id = $1)
             INSERT INTO reservations (proof_id, gateway, model, usd)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(self.proof_id)
        .bind(call.gateway.id())
        .bind(call.model)
        .bind(call.most_usd)
        .fetch_one(&mut *transaction)
        .await
        .map_err(accounting)?;
        transaction.commit().await.map_err(accounting)?;
        Ok(Some(id))
    }

    /// A call that is never recorded goes on counting for its proof at its full price.
    async fn record(&self, reservation: ReservationId, cost: Cost) -> sqlx::Result<()> {
        sqlx::query(
            "WITH settled AS (
                 DELETE FROM reservations WHERE id = $1 RETURNING proof_id, gateway, model, usd
             ), total AS (
                 INSERT INTO spending AS s (day, gateway, model, usd, estimated_usd)
                 SELECT utc_today(), gateway, model, $2, CASE WHEN $3 THEN $2 ELSE 0 END
                 FROM settled
                 ON CONFLICT (day, gateway, model) DO UPDATE
                 SET usd = s.usd + excluded.usd,
                     estimated_usd = s.estimated_usd + excluded.estimated_usd
             )
             UPDATE proofs SET spent_usd = spent_usd + $2,
                               held_usd = greatest(held_usd - settled.usd, 0)
             FROM settled WHERE proofs.id = settled.proof_id",
        )
        .bind(reservation.0)
        .bind(cost.usd)
        .bind(cost.is_estimate)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

impl Budget for ProofBudget {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            loop {
                if let Some(id) = self.try_to_reserve(call).await? {
                    return Ok(ReservationId(id));
                }
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        })
    }

    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.record(reservation, cost).await {
                tracing::error!(%error, "could not record what a model call cost");
            }
        })
    }
}

fn accounting(error: sqlx::Error) -> LlmError {
    LlmError::Accounting(error.into())
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::{GatewayKind, LimitPeriod};

    use super::*;

    const CALL: PlannedCall<'_> = PlannedCall {
        gateway: GatewayKind::Groq,
        model: "coder",
        most_usd: 1.0,
    };

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_proof_is_charged_to_its_provider_and_stops_at_its_limit(pool: PgPool) {
        sqlx::query("INSERT INTO providers (id, day_usd, month_usd) VALUES ('groq', 1.5, 50)")
            .execute(&pool)
            .await
            .unwrap();
        let proof_id = sqlx::query_scalar(
            "INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token)
             VALUES (5, 9, 'acme/web', 7, 'dev', 't') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let budget = ProofBudget {
            pool: pool.clone(),
            proof_id,
            daily_usd: 100.0,
            own_usd: 100.0,
        };
        let id = budget.reserve(CALL).await.unwrap();
        // A running call may leave enough, so the next one waits.
        assert!(budget.try_to_reserve(CALL).await.unwrap().is_none());
        let cost = Cost {
            usd: 1.0,
            is_estimate: false,
        };
        budget.settle(id, cost).await;
        let spent: (String, f64) = sqlx::query_as("SELECT gateway, usd FROM spending")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(spent, ("groq".to_owned(), 1.0));
        let refused = budget.reserve(CALL).await.unwrap_err();
        assert!(
            matches!(
                refused,
                LlmError::ProviderLimit {
                    gateway: GatewayKind::Groq,
                    period: LimitPeriod::Day,
                    may_use_backup: true,
                    ..
                }
            ),
            "{refused}"
        );
    }
}

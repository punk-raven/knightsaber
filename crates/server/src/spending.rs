//! Keeps all model calls within the spending limits.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::SHARE_FOR_LOOKS;
use knightsaber_llm::{
    Budget, CallStep, Cost, GatewayKind, LimitPeriod, LlmError, NamedGateway, Pending, PlannedCall,
    ReservationId,
};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Notify;

use crate::calls::{Payer, Work};
use crate::locks::begin_locked;
use crate::providers::Names;
use crate::settings::Limits;

/// Taken by every reservation, so that two never both take the last dollar.
pub(crate) const LOCK: i64 = 0x7370_656e_6469_6e67;
/// Notices calls that another server has settled.
pub(crate) const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// What the finder leaves of the limit of one review, so that its findings can still be checked and
/// sorted.
pub(crate) const SHARE_FOR_FINDING: f64 = 0.8;

#[derive(Debug, Clone)]
pub(crate) struct Spending {
    pool: PgPool,
    settled: Arc<Notify>,
}

/// What one model has cost since midnight UTC.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ModelSpending {
    gateway: String,
    /// The name of the provider for people.
    #[sqlx(skip)]
    pub provider: String,
    pub model: String,
    pub usd: f64,
    pub estimated_usd: f64,
}

#[derive(Debug, sqlx::FromRow)]
struct Spent {
    today: f64,
    today_held: f64,
    own: f64,
    own_held: f64,
}

/// What one provider has cost since the day and the month began, in UTC.
#[derive(Debug, Clone, Copy, Default, PartialEq, sqlx::FromRow)]
pub(crate) struct ProviderSpending {
    pub today: f64,
    pub month: f64,
}

/// The limits of the provider that is asked, and what it has cost.
#[derive(Debug, sqlx::FromRow)]
struct ProviderSpent {
    day_usd: f64,
    month_usd: f64,
    waits_at_limit: bool,
    /// What the operator calls it, if it is an own server.
    own_name: Option<String>,
    #[sqlx(flatten)]
    spent: ProviderSpending,
    held: f64,
}

/// The limits for one review or reading, or for one step of it. Answers of one pull request share
/// theirs.
#[derive(Debug)]
struct Allowance {
    spending: Spending,
    payer: Payer,
    daily_usd: f64,
    /// What it may spend in all steps together.
    own_usd: f64,
    /// What it may have spent by the end of this step.
    step_usd: f64,
}

enum Room {
    Reserved(ReservationId),
    /// Enough may be left once the running calls have turned out cheaper than they could be.
    Later,
}

impl Spending {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            settled: Arc::default(),
        }
    }

    pub fn budget(&self, review_id: i64, limits: Limits, step: CallStep) -> Arc<dyn Budget> {
        let share = match step {
            CallStep::Find => SHARE_FOR_FINDING,
            CallStep::CheckGuides
            | CallStep::Custom
            | CallStep::CheckComments
            | CallStep::DoubtComments
            | CallStep::ExtractRules
            | CallStep::SearchRules
            | CallStep::JudgeRules
            | CallStep::DoubtBreaks
            | CallStep::WeighRules => SHARE_FOR_LOOKS,
            _ => 1.0,
        };
        Arc::new(Allowance {
            spending: self.clone(),
            payer: Payer::Work(Work::Review(review_id)),
            daily_usd: limits.daily_usd,
            own_usd: limits.review_usd,
            step_usd: limits.review_usd * share,
        })
    }

    pub fn reading_budget(&self, id: i64, limit_usd: f64, limits: Limits) -> Arc<dyn Budget> {
        self.allowance(Payer::Work(Work::Reading(id)), limit_usd, limits)
    }

    /// `limit_usd` is for all answers of the pull request together, since midnight UTC.
    pub fn answer_budget(&self, id: i64, limit_usd: f64, limits: Limits) -> Arc<dyn Budget> {
        self.allowance(Payer::Answer(id), limit_usd, limits)
    }

    /// For work of the server that belongs to nothing on GitHub.
    pub fn server_budget(&self, limits: Limits) -> Arc<dyn Budget> {
        self.allowance(Payer::Server, limits.daily_usd, limits)
    }

    /// For work whose steps may all use the whole limit.
    fn allowance(&self, payer: Payer, own_usd: f64, limits: Limits) -> Arc<dyn Budget> {
        Arc::new(Allowance {
            spending: self.clone(),
            payer,
            daily_usd: limits.daily_usd,
            own_usd,
            step_usd: own_usd,
        })
    }

    /// Lists what was spent today, highest first.
    pub async fn today(&self) -> sqlx::Result<Vec<ModelSpending>> {
        let mut models: Vec<ModelSpending> = sqlx::query_as(
            "SELECT gateway, model, usd, estimated_usd FROM spending
             WHERE day = utc_today() ORDER BY usd DESC, gateway, model",
        )
        .fetch_all(&self.pool)
        .await?;
        let names = Names::load(&self.pool).await?;
        for spent in &mut models {
            spent.provider = names.of_id(&spent.gateway);
        }
        Ok(models)
    }

    /// Adds up what each provider has cost.
    pub async fn by_provider(&self) -> sqlx::Result<BTreeMap<GatewayKind, ProviderSpending>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            gateway: String,
            #[sqlx(flatten)]
            spent: ProviderSpending,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT gateway, COALESCE(sum(usd) FILTER (WHERE day = utc_today()), 0) AS today,
                    sum(usd) AS month
             FROM spending WHERE day >= date_trunc('month', utc_today())::date GROUP BY gateway",
        )
        .fetch_all(&self.pool)
        .await?;
        let known = |row: Row| Some((GatewayKind::from_id(&row.gateway)?, row.spent));
        Ok(rows.into_iter().filter_map(known).collect())
    }

    /// Counts calls that nobody waits for any more at what they probably cost. No call runs as long
    /// as the limit here.
    pub async fn count_lost_calls(&self) -> sqlx::Result<u64> {
        self.count_lost(LeftBy::default()).await
    }

    /// Counts the calls that an earlier attempt at the same work has left behind. Only the worker
    /// that has just taken it over may ask for this.
    pub async fn take_over(&self, left_by: LeftBy) {
        match self.count_lost(left_by).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "counted the calls of an interrupted attempt"),
            Err(error) => tracing::warn!(%error, "could not count the calls of an earlier attempt"),
        }
    }

    async fn count_lost(&self, left_by: LeftBy) -> sqlx::Result<u64> {
        let lost: i64 = sqlx::query_scalar(
            "WITH lost AS (
                 DELETE FROM reservations AS r
                 WHERE made_at < now() - interval '30 minutes'
                    OR review_id = $1 OR reading_id = $2 OR answer_id = $3 OR proof_id = $4
                    -- A newer commit has replaced the review, or it was given back to the queue.
                    OR EXISTS (SELECT FROM reviews WHERE id = r.review_id
                                 AND status NOT IN ('running', 'publishing'))
                 RETURNING review_id, reading_id, answer_id, proof_id, gateway, model, usd AS held,
                           COALESCE(likely_usd, usd) AS usd
             ), totals AS (
                 INSERT INTO spending AS s (day, gateway, model, usd, estimated_usd)
                 SELECT utc_today(), gateway, model, sum(usd), sum(usd)
                 FROM lost GROUP BY gateway, model
                 ON CONFLICT (day, gateway, model) DO UPDATE
                 SET usd = s.usd + excluded.usd,
                     estimated_usd = s.estimated_usd + excluded.estimated_usd
             ), reviewed AS (
                 UPDATE reviews SET spent_usd = spent_usd + own.usd
                 FROM (SELECT review_id, sum(usd) AS usd FROM lost GROUP BY review_id) AS own
                 WHERE reviews.id = own.review_id
             ), read AS (
                 UPDATE rule_readings SET spent_usd = spent_usd + own.usd
                 FROM (SELECT reading_id, sum(usd) AS usd FROM lost GROUP BY reading_id) AS own
                 WHERE rule_readings.id = own.reading_id
             ), answered AS (
                 UPDATE answers SET spent_usd = spent_usd + own.usd
                 FROM (SELECT answer_id, sum(usd) AS usd FROM lost GROUP BY answer_id) AS own
                 WHERE answers.id = own.answer_id
             ), proven AS (
                 UPDATE proofs SET spent_usd = spent_usd + own.usd,
                                   held_usd = greatest(held_usd - own.held, 0)
                 FROM (SELECT proof_id, sum(usd) AS usd, sum(held) AS held FROM lost
                       GROUP BY proof_id) AS own
                 WHERE proofs.id = own.proof_id
             )
             SELECT count(*) FROM lost",
        )
        .bind(left_by.review)
        .bind(left_by.reading)
        .bind(left_by.answer)
        .bind(left_by.proof)
        .fetch_one(&self.pool)
        .await?;
        if lost > 0 {
            self.settled.notify_waiters();
        }
        Ok(lost.unsigned_abs())
    }
}

/// The work whose earlier attempt has ended.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LeftBy {
    pub review: Option<i64>,
    pub reading: Option<i64>,
    pub answer: Option<i64>,
    pub proof: Option<i64>,
}

impl ProviderSpent {
    /// Returns false when there may be room once the running calls have ended.
    fn has_room(&self, call: PlannedCall<'_>) -> Result<bool, LlmError> {
        // The month first, because waiting for the next day would not help then.
        let limits = [
            (LimitPeriod::Month, self.month_usd, self.spent.month),
            (LimitPeriod::Day, self.day_usd, self.spent.today),
        ];
        for (period, limit_usd, spent) in limits {
            if spent + call.most_usd > limit_usd {
                return Err(LlmError::ProviderLimit {
                    gateway: NamedGateway {
                        kind: call.gateway,
                        own_name: self.own_name.as_deref().map(Into::into),
                    },
                    limit_usd,
                    period,
                    may_use_backup: !self.waits_at_limit,
                });
            }
        }
        let has_room = |(_, limit_usd, spent)| spent + self.held + call.most_usd <= limit_usd;
        Ok(limits.into_iter().all(has_room))
    }
}

/// Asks whether the provider of a call may still cost that much. Returns false when there may be
/// room once the running calls have ended. The caller holds the [`LOCK`].
pub(crate) async fn provider_has_room(
    connection: &mut PgConnection,
    call: PlannedCall<'_>,
) -> Result<bool, LlmError> {
    // Read at every call, so that a change counts at once.
    let provider: Option<ProviderSpent> = sqlx::query_as(
        "SELECT day_usd, month_usd, waits_at_limit,
             (SELECT name FROM own_servers WHERE number = $2) AS own_name,
             COALESCE((SELECT sum(usd) FROM spending
                       WHERE gateway = $1 AND day = utc_today()), 0) AS today,
             COALESCE((SELECT sum(usd) FROM spending
                       WHERE gateway = $1 AND day >= date_trunc('month', utc_today())::date),
                      0) AS month,
             COALESCE((SELECT sum(usd) FROM reservations WHERE gateway = $1), 0) AS held
         FROM providers WHERE id = $1",
    )
    .bind(call.gateway.id())
    .bind(Names::number(call.gateway))
    .fetch_optional(connection)
    .await
    .map_err(accounting)?;
    provider.map_or(Ok(true), |provider| provider.has_room(call))
}

impl Allowance {
    async fn try_to_reserve(&self, call: PlannedCall<'_>) -> Result<Room, LlmError> {
        let transaction = begin_locked(&self.spending.pool, LOCK).await;
        let mut transaction = transaction.map_err(accounting)?;
        let (review_id, reading_id, answer_id) = self.payer.ids();
        let spent: Spent = sqlx::query_as(
            "WITH answered AS (
                 SELECT other.id, other.spent_usd FROM answers AS other, answers AS own
                 WHERE own.id = $3 AND other.repo_id = own.repo_id
                   AND other.number = own.number AND other.created_at >= utc_today()
             )
             SELECT
                 COALESCE((SELECT sum(usd) FROM spending WHERE day = utc_today()), 0) AS today,
                 COALESCE((SELECT sum(usd) FROM reservations), 0) AS today_held,
                 COALESCE((SELECT spent_usd FROM reviews WHERE id = $1),
                          (SELECT spent_usd FROM rule_readings WHERE id = $2),
                          (SELECT sum(spent_usd) FROM answered), 0) AS own,
                 COALESCE((SELECT sum(usd) FROM reservations
                           WHERE review_id = $1 OR reading_id = $2
                              OR answer_id IN (SELECT id FROM answered)), 0) AS own_held",
        )
        .bind(review_id)
        .bind(reading_id)
        .bind(answer_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(accounting)?;
        let daily_usd = self.daily_usd;
        if spent.today + call.most_usd > daily_usd {
            return Err(LlmError::DailyLimit {
                limit_usd: daily_usd,
            });
        }
        if spent.own + call.most_usd > self.step_usd {
            return Err(LlmError::ReviewLimit {
                limit_usd: self.own_usd,
            });
        }
        if spent.today + spent.today_held + call.most_usd > daily_usd
            || spent.own + spent.own_held + call.most_usd > self.step_usd
        {
            return Ok(Room::Later);
        }
        if !provider_has_room(&mut transaction, call).await? {
            return Ok(Room::Later);
        }
        let id = sqlx::query_scalar(
            "INSERT INTO reservations (review_id, reading_id, gateway, model, usd, answer_id,
                                       likely_usd)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        )
        .bind(review_id)
        .bind(reading_id)
        .bind(call.gateway.id())
        .bind(call.model)
        .bind(call.most_usd)
        .bind(answer_id)
        .bind(call.likely_usd)
        .fetch_one(&mut *transaction)
        .await
        .map_err(accounting)?;
        transaction.commit().await.map_err(accounting)?;
        Ok(Room::Reserved(ReservationId(id)))
    }

    async fn record(&self, reservation: ReservationId, cost: Cost) -> sqlx::Result<()> {
        sqlx::query(
            "WITH settled AS (
                 DELETE FROM reservations WHERE id = $1
                 RETURNING review_id, reading_id, answer_id, gateway, model
             ), total AS (
                 INSERT INTO spending AS s (day, gateway, model, usd, estimated_usd)
                 SELECT utc_today(), gateway, model, $2, CASE WHEN $3 THEN $2 ELSE 0 END
                 FROM settled
                 ON CONFLICT (day, gateway, model) DO UPDATE
                 SET usd = s.usd + excluded.usd,
                     estimated_usd = s.estimated_usd + excluded.estimated_usd
             ), read AS (
                 UPDATE rule_readings SET spent_usd = spent_usd + $2 FROM settled
                 WHERE rule_readings.id = settled.reading_id
             ), answered AS (
                 UPDATE answers SET spent_usd = spent_usd + $2 FROM settled
                 WHERE answers.id = settled.answer_id
             )
             UPDATE reviews SET spent_usd = spent_usd + $2 FROM settled
             WHERE reviews.id = settled.review_id",
        )
        .bind(reservation.0)
        .bind(cost.usd)
        .bind(cost.is_estimate)
        .execute(&self.spending.pool)
        .await?;
        Ok(())
    }
}

impl Budget for Allowance {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            loop {
                // Before the look at the table, so that nothing settled in between is missed.
                let settled = self.spending.settled.notified();
                match self.try_to_reserve(call).await? {
                    Room::Reserved(id) => return Ok(id),
                    Room::Later => {
                        let _ = tokio::time::timeout(LOOK_AGAIN, settled).await;
                    }
                }
            }
        })
    }

    /// Without a record, the call counts at its likely price once nobody waits for it any more.
    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.record(reservation, cost).await {
                tracing::error!(%error, "could not record what a model call cost");
            }
            self.spending.settled.notify_waiters();
        })
    }
}

pub(crate) fn accounting(error: sqlx::Error) -> LlmError {
    LlmError::Accounting(error.into())
}

#[cfg(test)]
mod tests {
    use futures_util::future::join_all;

    use super::*;

    const CALL: PlannedCall<'_> = PlannedCall {
        gateway: GatewayKind::Groq,
        model: "coder",
        most_usd: 1.0,
        likely_usd: 0.25,
    };

    async fn provider(pool: &PgPool, day_usd: f64, month_usd: f64, waits: bool) {
        sqlx::query(
            "INSERT INTO providers (id, day_usd, month_usd, waits_at_limit)
             VALUES ('groq', $1, $2, $3)",
        )
        .bind(day_usd)
        .bind(month_usd)
        .bind(waits)
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn parallel_calls_never_pass_the_limit_of_their_provider(pool: PgPool) {
        provider(&pool, 5.0, 50.0, false).await;
        let limits = Limits::new(100.0, 100.0).unwrap();
        // Two servers, so that only the database can keep them within the limit.
        let servers = [Spending::new(pool.clone()), Spending::new(pool.clone())];
        let calls = (0..20).map(|number| {
            let budget = servers[number % 2].reading_budget(1, 100.0, limits);
            async move {
                let id = budget.reserve(CALL).await?;
                tokio::time::sleep(Duration::from_millis(10)).await;
                let is_estimate = false;
                let usd = CALL.most_usd;
                budget.settle(id, Cost { usd, is_estimate }).await;
                Ok::<_, LlmError>(())
            }
        });
        let answers = join_all(calls).await;
        assert_eq!(answers.iter().filter(|answer| answer.is_ok()).count(), 5);
        for refused in answers.into_iter().filter_map(Result::err) {
            assert!(
                matches!(
                    refused,
                    LlmError::ProviderLimit {
                        gateway: NamedGateway {
                            kind: GatewayKind::Groq,
                            ..
                        },
                        period: LimitPeriod::Day,
                        may_use_backup: true,
                        ..
                    }
                ),
                "{refused}"
            );
        }
        let spent = servers[0].by_provider().await.unwrap()[&GatewayKind::Groq];
        assert!((spent.today - 5.0).abs() < 1e-9, "{spent:?}");
        // Another provider is not held back.
        let other = PlannedCall {
            gateway: GatewayKind::Mistral,
            ..CALL
        };
        let budget = servers[0].reading_budget(1, 100.0, limits);
        assert!(budget.reserve(other).await.is_ok());
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_long_search_leaves_enough_to_sort_what_it_found(pool: PgPool) {
        let review: i64 = sqlx::query_scalar(
            "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref,
                                  spent_usd)
             VALUES (1, 1, 'o/r', 1, 'aaa', 'main', 7.5) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let spending = Spending::new(pool);
        let limits = Limits::new(100.0, 10.0).unwrap();
        let can = async |step| {
            let budget = spending.budget(review, limits, step);
            budget.reserve(CALL).await.is_ok()
        };
        assert!(!can(CallStep::Find).await);
        assert!(can(CallStep::Sort).await);
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_month_counts_its_earlier_days_and_not_the_month_before(pool: PgPool) {
        provider(&pool, 5.0, 10.0, true).await;
        sqlx::query(
            "INSERT INTO spending VALUES
                 (date_trunc('month', utc_today())::date - 1, 'groq', 'coder', 40, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let limits = Limits::new(100.0, 100.0).unwrap();
        let budget = Spending::new(pool.clone()).reading_budget(1, 100.0, limits);
        assert!(budget.reserve(CALL).await.is_ok());
        sqlx::query(
            "INSERT INTO spending VALUES
                 (date_trunc('month', utc_today())::date, 'groq', 'other', 9.5, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let refused = budget.reserve(CALL).await.unwrap_err();
        assert!(
            matches!(
                refused,
                LlmError::ProviderLimit {
                    period: LimitPeriod::Month,
                    may_use_backup: false,
                    ..
                }
            ),
            "{refused}"
        );
    }
}

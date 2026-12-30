//! Keeps what a command spends below a limit.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use knightsaber_llm::{Budget, Cost, LlmError, Pending, PlannedCall, ReservationId};
use tokio::sync::Notify;

/// A call that broke off is never settled, so nothing waits for it forever.
const MAX_WAIT: Duration = Duration::from_secs(20 * 60);

/// Whether something can be limited to this amount.
pub(crate) fn is_limit(usd: f64) -> bool {
    usd.is_finite() && usd > 0.0
}

/// Reads a limit from the command line.
pub fn dollars(text: &str) -> Result<f64, String> {
    let amount = text.parse().ok().filter(|usd| is_limit(*usd));
    amount.ok_or_else(|| "expected an amount above zero".to_owned())
}

/// Keeps the calls of one run below a limit.
#[derive(Debug)]
pub struct RunBudget {
    limit_usd: f64,
    calls: Mutex<Calls>,
    settled: Notify,
}

/// What the calls that have ended cost.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spent {
    pub usd: f64,
    /// A provider did not say what a call cost, so its price was worked out.
    pub is_estimate: bool,
    pub calls: u32,
}

#[derive(Debug, Default)]
struct Calls {
    next: i64,
    spent: Spent,
    /// The highest price of each call that is still running.
    running: HashMap<i64, f64>,
}

impl RunBudget {
    #[must_use]
    pub fn new(limit_usd: f64) -> Self {
        Self {
            limit_usd,
            calls: Mutex::default(),
            settled: Notify::new(),
        }
    }

    #[must_use]
    pub fn limit_usd(&self) -> f64 {
        self.limit_usd
    }

    #[must_use]
    pub fn spent(&self) -> Spent {
        self.calls().spent
    }

    /// What may have to be paid. A call that broke off counts at its highest price.
    #[must_use]
    pub fn most_usd(&self) -> f64 {
        let calls = self.calls();
        calls.spent.usd + calls.running.values().sum::<f64>()
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns nothing when there can be room once running calls have ended.
    fn try_to_reserve(&self, call: PlannedCall<'_>) -> Option<Result<ReservationId, LlmError>> {
        let mut calls = self.calls();
        let limit_usd = self.limit_usd;
        if calls.spent.usd + call.most_usd > limit_usd {
            return Some(Err(LlmError::ReviewLimit { limit_usd }));
        }
        let running: f64 = calls.running.values().sum();
        if calls.spent.usd + running + call.most_usd > limit_usd {
            return None;
        }
        calls.next += 1;
        let id = calls.next;
        calls.running.insert(id, call.most_usd);
        Some(Ok(ReservationId(id)))
    }
}

impl Budget for RunBudget {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            let room = async {
                loop {
                    let mut settled = std::pin::pin!(self.settled.notified());
                    // Before the look at the calls, so that nothing settled in between is missed.
                    settled.as_mut().enable();
                    if let Some(result) = self.try_to_reserve(call) {
                        return result;
                    }
                    settled.await;
                }
            };
            let limit_usd = self.limit_usd;
            tokio::time::timeout(MAX_WAIT, room)
                .await
                .unwrap_or(Err(LlmError::ReviewLimit { limit_usd }))
        })
    }

    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move {
            {
                let mut calls = self.calls();
                calls.running.remove(&reservation.0);
                calls.spent.usd += cost.usd;
                calls.spent.is_estimate |= cost.is_estimate;
                calls.spent.calls += 1;
            }
            self.settled.notify_waiters();
        })
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::GatewayKind;

    use super::*;

    #[tokio::test]
    async fn calls_wait_for_room_and_never_exceed_the_limit() {
        let budget = RunBudget::new(1.0);
        let call = |most_usd| PlannedCall {
            gateway: GatewayKind::OpenRouter,
            model: "m",
            most_usd,
            likely_usd: most_usd,
        };
        let cost = |usd| Cost {
            usd,
            is_estimate: false,
        };
        assert!(budget.reserve(call(1.5)).await.is_err());
        let first = budget.reserve(call(0.6)).await.unwrap();
        assert!(budget.try_to_reserve(call(0.6)).is_none());
        let (second, ()) = tokio::join!(budget.reserve(call(0.6)), budget.settle(first, cost(0.1)));
        assert!((budget.spent().usd - 0.1).abs() < 1e-9 && budget.spent().calls == 1);
        assert!((budget.most_usd() - 0.7).abs() < 1e-9);
        budget.settle(second.unwrap(), cost(0.5)).await;
        assert!(budget.reserve(call(0.6)).await.is_err());
        assert!(budget.reserve(call(0.4)).await.is_ok());
    }
}

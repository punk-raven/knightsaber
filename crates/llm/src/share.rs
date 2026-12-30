//! Keeps one piece of work from using up the money and the time of the work around it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::budget::{Budget, Cost, Pending, PlannedCall, ReservationId};
use crate::error::LlmError;

/// What kept a [`Share`] from making another call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsedUp {
    /// Its own part, or a limit of the whole work.
    Money,
    Time,
}

/// A part of the money and time of a larger piece of work.
///
/// Running calls are never broken off, so both can be passed by the calls that were already on
/// their way. The limits of the larger work still hold for every call.
#[derive(Debug)]
pub struct Share {
    whole: Option<Arc<dyn Budget>>,
    max_usd: f64,
    until: Instant,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    spent_usd: f64,
    used_up: Option<UsedUp>,
}

impl Share {
    pub(crate) fn new(whole: Option<Arc<dyn Budget>>, max_usd: f64, time: Duration) -> Self {
        Self {
            whole,
            max_usd,
            until: Instant::now() + time,
            state: Mutex::default(),
        }
    }

    /// Why a call was refused, if one was.
    #[must_use]
    pub fn used_up(&self) -> Option<UsedUp> {
        self.state().used_up
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn refuse(&self, reason: UsedUp) -> LlmError {
        self.state().used_up.get_or_insert(reason);
        LlmError::ReviewLimit {
            limit_usd: self.max_usd,
        }
    }
}

impl Budget for Share {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            if Instant::now() >= self.until {
                return Err(self.refuse(UsedUp::Time));
            }
            let spent_usd = self.state().spent_usd;
            if spent_usd >= self.max_usd {
                return Err(self.refuse(UsedUp::Money));
            }
            let Some(whole) = &self.whole else {
                return Ok(ReservationId(0));
            };
            let reserved = whole.reserve(call).await;
            if reserved.as_ref().is_err_and(LlmError::is_own_limit) {
                self.state().used_up.get_or_insert(UsedUp::Money);
            }
            reserved
        })
    }

    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()> {
        self.state().spent_usd += cost.usd;
        match &self.whole {
            Some(whole) => whole.settle(reservation, cost),
            None => Box::pin(std::future::ready(())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::GatewayKind;

    const CALL: PlannedCall<'_> = PlannedCall {
        gateway: GatewayKind::OpenRouter,
        model: "m",
        most_usd: 1.0,
        likely_usd: 0.25,
    };

    #[tokio::test]
    async fn a_share_ends_with_its_money_or_its_time() {
        let share = Share::new(None, 0.5, Duration::from_secs(60));
        for usd in [0.4, 0.2] {
            let reserved = share.reserve(CALL).await.expect("there is money left");
            let is_estimate = false;
            share.settle(reserved, Cost { usd, is_estimate }).await;
        }
        assert_eq!(share.used_up(), None);
        assert!(share.reserve(CALL).await.is_err());
        assert_eq!(share.used_up(), Some(UsedUp::Money));

        let late = Share::new(None, 0.5, Duration::ZERO);
        assert!(late.reserve(CALL).await.is_err());
        assert_eq!(late.used_up(), Some(UsedUp::Time));
    }

    #[tokio::test]
    async fn the_limits_of_the_whole_still_hold() {
        let whole = Arc::new(Share::new(None, 0.1, Duration::from_secs(60)));
        let part = Share::new(Some(whole), 5.0, Duration::from_secs(60));
        let reserved = part.reserve(CALL).await.expect("nothing was spent yet");
        let cost = Cost {
            usd: 0.1,
            is_estimate: false,
        };
        part.settle(reserved, cost).await;
        assert!(part.reserve(CALL).await.is_err());
        assert_eq!(part.used_up(), Some(UsedUp::Money));
    }
}

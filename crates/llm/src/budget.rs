use std::fmt::Debug;
use std::pin::Pin;

use crate::error::LlmError;
use crate::gateway::GatewayKind;

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy)]
pub struct PlannedCall<'a> {
    pub gateway: GatewayKind,
    pub model: &'a str,
    /// The price if the model uses all the room it has.
    pub most_usd: f64,
    /// What it probably costs. Counts when nobody lives to see the answer.
    pub likely_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservationId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    pub usd: f64,
    /// The provider did not say what the call cost.
    pub is_estimate: bool,
}

/// Limits what is spent. Every single request is reserved before it is sent and settled after it.
///
/// A request that is given up halfway is never settled, although it may have to be paid.
pub trait Budget: Debug + Send + Sync {
    /// May wait until calls that are still running have been settled.
    fn reserve<'a>(&'a self, call: PlannedCall<'a>)
    -> Pending<'a, Result<ReservationId, LlmError>>;

    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()>;
}

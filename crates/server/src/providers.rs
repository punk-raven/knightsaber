//! The providers that this server can ask, with their keys, limits and models.

mod by_hand;
mod env;
mod known_servers;
mod names;
mod refresh;
mod retention;
mod store;
mod suggest;

pub(crate) use by_hand::{BadModels, TestFailure, read_models};
pub use env::EnvKeys;
pub(crate) use known_servers::KnownServer;
pub(crate) use names::{BadName, Names, read_name};
pub(crate) use refresh::Refresher;
pub use retention::ZeroRetentionSettings;
pub(crate) use retention::{NoPromise, Promise};
pub(crate) use store::{Providers, Switched};
pub(crate) use suggest::{MOST_USD, Suggestion, suggest};
pub use suggest::{PickedModels, pick_models};

use knightsaber_llm::{
    CallProblem, Connection, GatewayConfig, GatewayKind, ListedModel, Price, Retention,
};
use sqlx::types::{Json, Text};
use time::OffsetDateTime;

/// Where the key of a provider comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeySource {
    Saved,
    Env,
    /// An own server that asks for no key.
    NotNeeded,
    /// It was saved with another `KNIGHTSABER_SECRET_KEY`, or that is missing now.
    Unreadable,
}

/// One provider that someone has connected, here or in the environment.
#[derive(Debug, Clone)]
pub(crate) struct Provider {
    pub kind: GatewayKind,
    /// What people call it. The operator chooses it for an own server.
    pub name: String,
    pub source: KeySource,
    /// Missing while the key cannot be read.
    pub connection: Option<Connection>,
    /// The last characters of the key.
    pub key_end: String,
    pub is_on: bool,
    pub limits: ProviderLimits,
    /// The part of its limits that is left, from 0 to 1. The tighter limit counts.
    pub room: f64,
    pub accepted_at: Option<OffsetDateTime>,
    pub problem: Option<CallProblem>,
    pub listed_at: Option<OffsetDateTime>,
    pub model_count: i64,
    /// Only those that are switched on.
    pub models: Vec<Model>,
    pub promise: Promise,
}

/// What one provider may cost, in US dollars.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProviderLimits {
    pub day_usd: f64,
    pub month_usd: f64,
    /// Whether calls wait for the next day or month instead of going to the backup.
    pub waits: bool,
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub(crate) struct Model {
    pub id: String,
    pub name: String,
    pub context: Option<i64>,
    pub max_output: Option<i64>,
    pub can_think: bool,
    listed_price: Option<Json<Price>>,
    own_price: Option<Json<Price>>,
    pub is_on: bool,
    pub is_listed: bool,
    /// Someone has entered the name, so it needs no list.
    pub is_by_hand: bool,
    /// The provider said that this key may not use it.
    pub is_refused: bool,
}

impl Model {
    #[cfg(test)]
    pub fn named(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: id.to_owned(),
            context: None,
            max_output: None,
            can_think: false,
            listed_price: None,
            own_price: None,
            is_on: true,
            is_listed: true,
            is_by_hand: false,
            is_refused: false,
        }
    }

    #[cfg(test)]
    pub fn priced(id: &str, input: f64, output: f64) -> Self {
        let price = serde_json::json!({ "input": input, "output": output });
        Self {
            listed_price: Some(Json(serde_json::from_value(price).unwrap())),
            ..Self::named(id)
        }
    }

    /// How to ask it.
    pub fn gateway(&self, connection: Connection, retention: Retention) -> GatewayConfig {
        let tokens = |count: Option<i64>| {
            let count = count.map(|count| u32::try_from(count).unwrap_or(u32::MAX));
            count.filter(|count| *count > 0)
        };
        GatewayConfig {
            connection,
            model: self.id.clone(),
            price: self.price().cloned(),
            max_output_tokens: tokens(self.max_output),
            context: tokens(self.context),
            retention,
        }
    }

    /// What someone entered counts more than what the provider or the catalog says.
    pub fn price(&self) -> Option<&Price> {
        let price = self.own_price.as_ref().or(self.listed_price.as_ref());
        price.map(|price| &price.0)
    }

    pub fn has_listed_price(&self) -> bool {
        self.listed_price.is_some()
    }

    pub fn has_own_price(&self) -> bool {
        self.own_price.is_some()
    }
}

impl From<ListedModel> for Model {
    /// A model that nobody has changed or refused yet.
    fn from(listed: ListedModel) -> Self {
        let tokens = |count: Option<u64>| count.and_then(|count| i64::try_from(count).ok());
        Self {
            context: tokens(listed.context),
            max_output: tokens(listed.max_output),
            id: listed.id,
            name: listed.name,
            can_think: listed.can_think.unwrap_or(false),
            listed_price: listed.price.map(Json),
            own_price: None,
            is_on: true,
            is_listed: true,
            is_by_hand: false,
            is_refused: false,
        }
    }
}

impl Provider {
    /// Whether calls can be made, as far as is known. A key that was refused is still tried, because
    /// the provider may take it again.
    pub fn is_usable(&self) -> bool {
        self.is_on && self.connection.is_some()
    }

    /// Whether the last call failed for a reason that only a person can remove.
    pub fn would_refuse(&self) -> bool {
        matches!(
            self.problem,
            Some(CallProblem::KeyRefused | CallProblem::OutOfCredit)
        )
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.id == id)
    }
}

#[derive(sqlx::FromRow)]
struct ProviderRow {
    id: String,
    address: Option<String>,
    key_header: Option<String>,
    api_key: Option<Vec<u8>>,
    key_end: Option<String>,
    is_saved: bool,
    is_on: bool,
    day_usd: f64,
    month_usd: f64,
    waits_at_limit: bool,
    /// Today and this month, with the running calls.
    spent_today: f64,
    spent_month: f64,
    accepted_at: Option<OffsetDateTime>,
    problem: Option<Text<CallProblem>>,
    listed_at: Option<OffsetDateTime>,
    model_count: i64,
}

//! Asks a model for a structured answer, with retries and a backup gateway.

mod address;
mod budget;
mod call;
mod catalog;
mod client;
mod embedding;
mod env;
mod error;
mod gateway;
mod key_header;
mod listing;
mod price;
mod provider;
mod retention;
mod schema;
mod share;
mod trial;
mod window;

pub use address::{AddressError, own_address};
pub use budget::{Budget, Cost, Pending, PlannedCall, ReservationId};
pub use call::{
    CallId, CallLog, CallProblem, CallRecord, CallShare, CallStep, PromptId, Purpose, UnknownName,
};
pub use catalog::{CATALOG_URL, Catalog};
pub use client::{BYTES_FOR_A_TOKEN, Completion, HttpClient, ModelClient, Prompt, Usage};
pub use embedding::{SUGGESTED_EMBEDDINGS, SuggestedEmbedding};
pub use env::{BadSetting, EnvKeys};
pub use error::{LimitPeriod, LlmError};
pub use gateway::{
    Connection, GatewayConfig, GatewayGroup, GatewayKind, NamedGateway, OwnServer, UnknownGateway,
};
pub use key_header::{KeyHeader, KeyHeaderError};
pub use listing::ListedModel;
pub use price::{Price, Rates, Tier};
pub use retention::{Assurance, Retention, RetentionControl, ZeroRetention, ZeroRoute, ZeroRoutes};
pub use schema::strict_schema;
pub use share::{Share, UsedUp};
pub use window::Windows;

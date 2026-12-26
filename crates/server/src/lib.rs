//! Receives GitHub webhooks, reviews pull requests from a Postgres queue and publishes the results.

mod accounts;
mod admin;
mod app;
mod art;
mod calls;
mod catch_up;
mod config;
mod diffs;
mod dispatcher;
mod finding_text;
mod folders;
mod github_app;
mod health;
mod knowledge;
mod look;
mod markdown;
mod missing;
mod open;
mod prompts;
mod proofs;
mod providers;
mod publish;
mod queue;
mod record;
mod requests;
mod reviewer;
mod runs;
mod score;
mod settings;
mod spending;
mod steps;
mod summary;
mod vault;
mod webhook;

pub use accounts::AllowedAccounts;
pub use admin::TrustedProxies;
pub use app::{App, run};
pub use config::Config;
pub use github_app::{EnvApp, GitHubUrls};
pub use health::check_health;
pub use look::PublicUrl;
pub use providers::EnvKeys;
pub use queue::{NewReview, Queue};
pub use settings::{
    InvalidStep, Limits, MissingModel, Mode, ModelChoice, Settings, SettingsStore, StepModels,
};
pub use vault::{Vault, WeakSecret};

pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!();

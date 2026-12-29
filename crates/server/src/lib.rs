//! Receives GitHub webhooks, reviews pull requests from a Postgres queue and publishes the results.

mod accounts;
mod admin;
mod answers;
mod app;
mod art;
mod calls;
mod catch_up;
mod config;
mod diffs;
mod dispatcher;
mod draft;
mod finding_text;
mod folders;
mod github_app;
mod health;
mod knowledge;
mod locks;
mod look;
mod markdown;
mod memory;
mod missing;
mod open;
mod panics;
mod picks;
mod prompts;
mod proofs;
mod providers;
mod publish;
mod queue;
mod record;
mod replace;
mod repos;
mod requests;
mod reviewer;
mod runs;
mod scans;
mod score;
mod settings;
mod spending;
mod steps;
mod summary;
mod tickets;
mod unread;
mod vault;
mod webhook;

pub use accounts::AllowedAccounts;
pub use admin::TrustedProxies;
pub use app::{App, run};
pub use config::Config;
pub use github_app::{EnvApp, GitHubUrls};
pub use health::check_health;
pub use look::PublicUrl;
pub use panics::hide_panic_messages;
pub use providers::{EnvKeys, PickedModels, ZeroRetentionSettings, pick_models};
pub use queue::{NewReview, Queue};
pub use requests::asks_for_review;
pub use reviewer::{ReviewModels, ReviewedOnce, review_once};
pub use scans::ScanSettings;
pub use settings::{
    AnswersMode, InvalidStep, Limits, MissingModel, Mode, ModelChoice, Settings, SettingsStore,
    StepModels,
};
pub use vault::{Vault, WeakSecret};

pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!();

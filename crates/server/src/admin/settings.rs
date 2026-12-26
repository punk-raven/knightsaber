//! The page with the mode, the limits, the providers and the model of each step.

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::notice::{Done, Refusal};
use super::pages::add_provider::Dialog;
use super::pages::settings::{ProviderRow, SettingsPage};
use super::pages::{Nav, Page};
use super::{Admin, PageError};
use crate::settings::{Limits, Mode};

#[derive(Deserialize)]
pub(super) struct SettingsQuery {
    ask: Option<String>,
    done: Option<Done>,
}

pub(super) async fn show(
    State(admin): State<Admin>,
    Query(query): Query<SettingsQuery>,
) -> Result<Response, PageError> {
    let extra = Extra {
        asks_live: query.ask.as_deref() == Some("live"),
        done: query.done,
        ..Extra::default()
    };
    admin.settings_page(extra).await
}

#[derive(Deserialize)]
pub(super) struct ModeForm {
    mode: ModeChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModeChoice {
    Silent,
    /// Asks first, because everyone on a pull request will see it.
    Live,
    LiveForSure,
}

pub(super) async fn save_mode(
    State(admin): State<Admin>,
    Form(ModeForm { mode }): Form<ModeForm>,
) -> Result<Response, PageError> {
    let mode = match mode {
        ModeChoice::Silent => Mode::Silent,
        ModeChoice::Live => return Ok(Redirect::to("/settings?ask=live").into_response()),
        ModeChoice::LiveForSure => Mode::Live,
    };
    admin
        .settings
        .change(|settings| settings.mode = mode)
        .await?;
    tracing::info!(?mode, "review mode changed");
    Ok(done("/settings", Done::Saved))
}

/// The checks to switch, and to what. Every switch on the page sends only itself.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(super) struct ChecksForm {
    rules: Option<bool>,
    comments: Option<bool>,
}

pub(super) async fn switch_check(
    State(admin): State<Admin>,
    Form(form): Form<ChecksForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| {
            let docs = &mut settings.docs;
            docs.rules = form.rules.unwrap_or(docs.rules);
            docs.comments = form.comments.unwrap_or(docs.comments);
        })
        .await?;
    tracing::info!(?form, "checks switched");
    Ok(done("/settings", Done::Saved))
}

#[derive(Deserialize)]
pub(super) struct LimitsForm {
    daily_usd: String,
    review_usd: String,
    reading_usd: String,
}

pub(super) async fn save_limits(
    State(admin): State<Admin>,
    Form(form): Form<LimitsForm>,
) -> Result<Response, PageError> {
    let fields = [&form.daily_usd, &form.review_usd, &form.reading_usd];
    let [Some(daily), Some(review), Some(reading)] =
        fields.map(|text| dollars(text, Limits::HIGHEST_USD))
    else {
        return admin.refuse(Refusal::Amount).await;
    };
    let (Ok(limits), true) = (Limits::new(daily, review), reading <= daily) else {
        return admin.refuse(Refusal::Limits).await;
    };
    admin
        .settings
        .change(|settings| {
            settings.limits = limits;
            settings.reading_usd = reading;
        })
        .await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(?limits, reading, "spending limits changed");
    Ok(done("/settings", Done::Saved))
}

/// Reads an amount that is a sensible limit.
pub(super) fn dollars(text: &str, most: f64) -> Option<f64> {
    let usd: f64 = text.trim().parse().ok()?;
    (Limits::LOWEST_USD..=most).contains(&usd).then_some(usd)
}

/// Goes back to a page, which says once what was done.
pub(super) fn done(page: &str, done: Done) -> Response {
    let query = serde_urlencoded::to_string([("done", done)]).unwrap_or_default();
    let separator = if page.contains('?') { '&' } else { '?' };
    Redirect::to(&format!("{page}{separator}{query}")).into_response()
}

/// What the settings page shows besides the settings.
#[derive(Default)]
pub(super) struct Extra {
    pub asks_live: bool,
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
    pub dialog: Option<Dialog>,
}

impl Admin {
    pub(super) async fn settings_page(&self, extra: Extra) -> Result<Response, PageError> {
        let settings = self.settings.load().await?;
        let providers = self.providers.list().await?;
        let spent = self.spending.by_provider().await?;
        let missing = if providers.is_empty() {
            // The page already says that a provider is needed.
            Vec::new()
        } else {
            settings.missing(&providers)
        };
        let rows = providers.into_iter().map(|provider| ProviderRow {
            spent: spent.get(&provider.kind).copied().unwrap_or_default(),
            provider,
        });
        Page {
            nav: Nav::Settings,
            is_live: settings.mode == Mode::Live,
            refresh_seconds: None,
            content: SettingsPage {
                github: self.github_section().await,
                providers: rows.collect(),
                spending: self.spending.today().await?,
                missing,
                can_save_keys: self.providers.can_save_keys(),
                settings,
                asks_live: extra.asks_live,
                done: extra.done,
                refusal: extra.refusal,
                dialog: extra.dialog,
            },
        }
        .respond()
    }

    async fn refuse(&self, refusal: Refusal) -> Result<Response, PageError> {
        let extra = Extra {
            refusal: Some(refusal),
            ..Extra::default()
        };
        let page = self.settings_page(extra).await?;
        Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
    }
}

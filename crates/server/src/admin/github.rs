//! The part of Settings about the GitHub App, and which accounts may use this server.

use std::time::Duration;

use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use time::OffsetDateTime;

use super::notice::{Done, Refusal};
use super::pages::github::{AccountRow, AccountState, AddAccountPage, AppRow, GitHubSection};
use super::pages::{Nav, Page};
use super::settings::{Section, done};
use super::{Admin, PageError};
use crate::accounts::is_account_name;
use crate::github_app::WEBHOOK_PATH;
use crate::settings::Mode;

/// How old an answer of GitHub may be before it is asked again.
const RECENT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
pub(super) struct AccountForm {
    account: String,
    /// The page with the button, when it is not the one in Settings.
    from: Option<Origin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    Home,
}

#[derive(Deserialize)]
pub(super) struct OpenQuery {
    /// The account whose repositories should change. Without one, GitHub asks for it.
    account: Option<String>,
}

/// Leads to the page of GitHub that installs the App or changes its repositories. Whoever comes back
/// sees what they changed, also when GitHub cannot reach this server.
pub(super) async fn open(
    State(admin): State<Admin>,
    Query(OpenQuery { account }): Query<OpenQuery>,
) -> Response {
    let github = &admin.github;
    let overview = github.last_overview(RECENT).await;
    let app = github.app();
    let installed = overview.iter().flat_map(|overview| &overview.accounts);
    let manage_url = account.and_then(|account| {
        let mut installed = installed.filter(|one| one.name.eq_ignore_ascii_case(&account));
        installed.next()?.manage_url.clone()
    });
    let identity = overview.as_ref().map(|overview| &overview.identity);
    let identity = identity.or_else(|| app.as_ref()?.identity.as_ref());
    let page = manage_url.or_else(|| Some(github.install_url(identity?)));
    github.outdate_overview();
    Redirect::to(page.as_deref().unwrap_or("/")).into_response()
}

pub(super) async fn show_add(State(admin): State<Admin>) -> Result<Response, PageError> {
    admin.add_account(String::new(), None).await
}

pub(super) async fn allow(
    State(admin): State<Admin>,
    Form(AccountForm { account, from }): Form<AccountForm>,
) -> Result<Response, PageError> {
    let name = account.trim();
    if !is_account_name(name) {
        let page = admin.add_account(account, Some(Refusal::Account)).await?;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response());
    }
    admin.github.allow(name).await?;
    tracing::info!(account = name, "account allowed");
    let page = match from {
        Some(Origin::Home) => "/",
        None => Section::GitHub.page(),
    };
    Ok(done(page, Done::AccountAllowed))
}

pub(super) async fn stop_allowing(
    State(admin): State<Admin>,
    Form(AccountForm { account, .. }): Form<AccountForm>,
) -> Result<Response, PageError> {
    admin.github.stop_allowing(account.trim()).await?;
    tracing::info!(account, "account no longer allowed");
    Ok(done(Section::GitHub.page(), Done::AccountStopped))
}

impl Admin {
    async fn add_account(
        &self,
        account: String,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let github = &self.github;
        let overview = github.last_overview(RECENT).await;
        let app = github.app();
        let identity = match (&overview, &app) {
            (Some(overview), _) => Some(&overview.identity),
            (None, Some(app)) => app.identity.as_ref(),
            (None, None) => None,
        };
        let settings = self.settings.load().await?;
        Page {
            nav: Nav::Settings,
            is_live: settings.mode == Mode::Live,
            refresh_seconds: None,
            starts: self.starts(&settings).await?,
            content: AddAccountPage {
                app: identity.map(|app| (app.name.clone(), github.settings_url(app))),
                install_url: identity.map(|app| github.install_url(app)),
                owner: identity.and_then(|app| app.owner.clone()),
                account,
                problem: refusal.map(|refusal| refusal.to_string()),
            },
        }
        .respond()
    }

    /// Whether GitHub does not tell the App about replies, as far as is known.
    pub(super) async fn misses_replies(&self) -> bool {
        let overview = self.github.last_overview(RECENT).await;
        !self.github.has_no_address() && overview.is_some_and(|overview| overview.misses_replies)
    }

    pub(super) async fn github_section(&self) -> GitHubSection {
        let github = &self.github;
        let allowed = github.accounts();
        let Some(app) = github.app() else {
            return GitHubSection {
                app: None,
                unreadable: github.unreadable().map(|app| app.name),
                accounts: Vec::new(),
                misses_replies: false,
            };
        };
        let overview = github.last_overview(RECENT).await;
        let identity = overview.as_ref().map(|overview| &overview.identity);
        let identity = identity.or(app.identity.as_ref());
        let mut accounts = Vec::new();
        for account in overview.iter().flat_map(|overview| &overview.accounts) {
            let is_allowed = allowed.is_allowed(&account.name);
            accounts.push(AccountRow {
                name: account.name.clone(),
                state: match &account.repos {
                    _ if !is_allowed => AccountState::NotAllowed,
                    _ if account.is_suspended => AccountState::Suspended,
                    Some(repos) => AccountState::Repos(repos.len()),
                    None => AccountState::Unknown,
                },
                manage_url: account.manage_url.clone(),
                can_stop: is_allowed && !allowed.is_in_env(&account.name),
            });
        }
        let is_listed = |accounts: &[AccountRow], name: &str| {
            accounts
                .iter()
                .any(|row| row.name.eq_ignore_ascii_case(name))
        };
        for name in allowed.names() {
            if is_listed(&accounts, &name) {
                continue;
            }
            let has_asked = overview.iter().any(|overview| {
                let mut requests = overview.requests.iter();
                requests.any(|request| request.eq_ignore_ascii_case(&name))
            });
            accounts.push(AccountRow {
                state: match (&overview, has_asked) {
                    (None, _) => AccountState::Unknown,
                    (_, true) => AccountState::Asked,
                    (_, false) => AccountState::NotInstalled,
                },
                manage_url: identity.map(|app| github.install_url(app)),
                can_stop: !allowed.is_in_env(&name),
                name,
            });
        }
        let has_no_address = github.has_no_address();
        let last_event = github.last_event();
        let address = github.address().filter(|_| last_event.is_none());
        GitHubSection {
            app: Some(AppRow {
                name: identity.map(|app| app.name.clone()),
                url: identity.map(|app| github.settings_url(app)),
                is_from_env: app.is_from_env(),
                last_event: last_event.map(|at| OffsetDateTime::now_utc() - at),
                has_no_address,
                silent_webhook: address
                    .map(|address| format!("{}{WEBHOOK_PATH}", address.as_str())),
                has_answer: overview.is_some(),
                is_gone: github.is_app_gone(),
            }),
            unreadable: None,
            accounts,
            misses_replies: !has_no_address
                && overview.is_some_and(|overview| overview.misses_replies),
        }
    }
}

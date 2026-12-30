//! The first setup: four steps from a server without a GitHub App to its first review. Every step
//! can be opened at any time, left out, and finished later.

use std::time::Duration;

use axum::extract::multipart::{Multipart, MultipartRejection};
use axum::extract::{Form, Json, Query, Request, State};
use axum::http::header::{HOST, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use knightsaber_github::Manifest;
use knightsaber_llm::{CallStep, GatewayKind, Price};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;

use super::notice::Refusal;
use super::pages::app_look::app_name;
use super::pages::setup::{
    AddressState, AppPage, AppReady, ArrivalPage, CreateForm, OwnPage, Progress, ProviderPage,
    ReplacePage, ReposPage, SendPage, SetupPage, StartPage, Step, Waiting,
};
use super::providers::{KeyForm, Place};
use super::session::{cookie, cookie_value};
use super::settings::{Section, dollars};
use super::{Admin, FormTarget, PageError};
use crate::accounts::is_account_name;
use crate::github_app::{
    Account, AddressProblem, Arrival, NewCreation, Overview, OwnApp, OwnProblem, WEBHOOK_PATH,
    public_address,
};
use crate::look::PublicUrl;
use crate::providers::{Provider, Suggestion, suggest};
use crate::settings::{Limits, Mode, ModelChoice, Settings, StepModels};

pub(super) const APP: &str = "/setup/github";
pub(super) const CREATED: &str = "/setup/github/created";
pub(super) const OWN: &str = "/setup/github/own";
pub(super) const REPOS: &str = "/setup/repositories";
/// The same page for whoever comes back from installing the App.
const AFTER_INSTALL: &str = "/setup/repositories?setup_action=install";
pub(super) const PROVIDER: &str = "/setup/provider";
pub(super) const START: &str = "/setup/start";

/// How old an answer of GitHub may be. The page about the repositories looks again every few
/// seconds.
const FRESH: Duration = Duration::from_secs(3);
const RECENT: Duration = Duration::from_secs(60);
const REFRESH_SECONDS: u8 = 5;
/// The page may stay open for a day, and every look counts at GitHub.
const LONG_REFRESH_SECONDS: u8 = 30;
const BUSY_SECONDS: u8 = 2;
/// GitHub sends the first event right after the App was installed.
const EVENT_PATIENCE: time::Duration = time::Duration::minutes(2);
/// Longer than what GitHub gives out, so that nothing else gets through.
const MAX_CODE: usize = 200;
const MAX_KEY_BYTES: usize = 16 * 1024;
const MAX_TEXT_BYTES: usize = 512;
/// Keeps what was entered for the App, because the way through GitHub can end without one.
const DRAFT_COOKIE: &str = "__Host-setup-app";
const DRAFT_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// Room for the key file and what a form adds around it.
pub(super) const MAX_OWN_BYTES: usize = 64 * 1024;

/// The steps that need a model. What they use is shown before it is saved.
const ROLES: [CallStep; 3] = [CallStep::Find, CallStep::Verify, CallStep::Summarize];

/// A server with an App in the environment has nothing to set up here. Whoever comes back from
/// installing the App goes on to Home, unless the first setup still has steps to show.
pub(super) async fn only_without_env_app(
    State(admin): State<Admin>,
    request: Request,
    next: Next,
) -> Response {
    let github = &admin.github;
    let is_after_install = is_after_install(request.uri());
    if is_after_install {
        github.outdate_overview();
    }
    let is_about_repos = request.uri().path() == REPOS;
    if is_about_repos && (github.is_from_env() || is_after_install && github.is_set_up()) {
        Redirect::to("/").into_response()
    } else if github.is_from_env() {
        Redirect::to(Section::GitHub.page()).into_response()
    } else {
        next.run(request).await
    }
}

/// Whether GitHub leads here because the App was installed, or got other repositories.
fn is_after_install(uri: &Uri) -> bool {
    let query = Query::<Vec<(String, String)>>::try_from_uri(uri);
    query.is_ok_and(|Query(pairs)| pairs.iter().any(|(name, _)| name == "setup_action"))
}

/// Where the browser should go when GitHub has sent it to one of these pages. Nothing is taken over
/// from the address but the two values that GitHub adds, and only when they look like such.
pub(super) fn address_after_github(uri: &Uri) -> Option<String> {
    let page = [APP, CREATED, OWN, REPOS, PROVIDER, START]
        .into_iter()
        .find(|page| *page == uri.path())?;
    if page == REPOS && is_after_install(uri) {
        return Some(AFTER_INSTALL.to_owned());
    }
    if page != CREATED {
        return Some(page.to_owned());
    }
    let query = Query::<CreatedQuery>::try_from_uri(uri).ok();
    let known = query.and_then(|Query(query)| query.known());
    Some(match known {
        Some((code, state)) => created_url(&code, &state),
        None => APP.to_owned(),
    })
}

fn created_url(code: &str, state: &str) -> String {
    format!("{CREATED}?code={code}&state={state}")
}

pub(super) async fn show(State(admin): State<Admin>) -> Result<Response, PageError> {
    let progress = admin.progress().await?;
    let page = progress.first_open().path();
    Ok(Redirect::to(page).into_response())
}

// Step 1: the App ----------------------------------------------------------------------------------

#[derive(Default, Deserialize)]
pub(super) struct AppQuery {
    replace: Option<String>,
}

pub(super) async fn show_app(
    State(admin): State<Admin>,
    Query(query): Query<AppQuery>,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let Some(app) = admin.github.app() else {
        return admin
            .app_page(admin.empty_form(&headers), StatusCode::OK)
            .await;
    };
    let identity = app.identity.as_ref();
    let name = identity.map(|app| app.name.clone()).unwrap_or_default();
    match query.replace.as_deref() {
        Some("yes") => {
            admin
                .app_page(admin.empty_form(&headers), StatusCode::OK)
                .await
        }
        Some(_) => admin.setup_page(Step::App, ReplacePage { name }).await,
        None => {
            let ready = AppReady {
                name,
                owner: identity.and_then(|app| app.owner.clone()),
                address: admin.github.address(),
                settings_url: identity.map(|app| admin.github.settings_url(app)),
            };
            admin.setup_page(Step::App, ready).await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct AppForm {
    #[serde(default)]
    owner: Owner,
    #[serde(default)]
    organization: String,
    /// Only for the name of the App, so it may be missing.
    #[serde(default)]
    user: String,
    #[serde(default)]
    address: String,
    /// The address whose check the reader has already seen.
    #[serde(default)]
    checked: String,
    /// A browser sends nothing for a box that is not ticked.
    #[serde(default)]
    proof_files: String,
    /// The client ID of the App that is given up for the new one.
    #[serde(default)]
    replaces: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Owner {
    #[default]
    Organization,
    Me,
}

/// What was last sent to GitHub, for whoever comes back without an App.
#[derive(Deserialize, Serialize)]
struct Draft {
    owner: Owner,
    organization: String,
    #[serde(default)]
    user: String,
    address: String,
    #[serde(default = "is_wanted")]
    proof_files: bool,
}

/// New Apps get all that proofs need, unless someone unticks it.
fn is_wanted() -> bool {
    true
}

impl Draft {
    fn read(headers: &HeaderMap) -> Option<Self> {
        let draft = cookie_value(headers, DRAFT_COOKIE)?;
        let mut draft: Self = serde_urlencoded::from_str(draft).ok()?;
        // The browser could have been given anything.
        for name in [&mut draft.organization, &mut draft.user] {
            if !is_account_name(name) {
                name.clear();
            }
        }
        if public_address(&draft.address).is_err() {
            draft.address.clear();
        }
        Some(draft)
    }

    fn cookie(&self) -> Option<HeaderValue> {
        let text = serde_urlencoded::to_string(self).ok()?;
        cookie(DRAFT_COOKIE, &text, DRAFT_LIFETIME).parse().ok()
    }
}

/// Leads to GitHub, which creates the App from what the browser sends there.
pub(super) async fn create_app(
    State(admin): State<Admin>,
    headers: HeaderMap,
    Form(form): Form<AppForm>,
) -> Result<Response, PageError> {
    let github = &admin.github;
    let current = github.saved_client_id();
    if !github.can_save() || current.as_deref().unwrap_or_default() != form.replaces {
        return Ok(Redirect::to(APP).into_response());
    }
    let mut shown = CreateForm {
        owner: form.owner,
        organization: form.organization.trim().to_owned(),
        user: form.user.trim().to_owned(),
        adds_proof_files: !form.proof_files.is_empty(),
        ..admin.empty_form(&headers)
    };
    // The browser does not send the one from the environment.
    if !shown.is_fixed {
        shown.address = form.address.trim().to_owned();
    }
    shown.has_bad_name = match form.owner {
        Owner::Organization => !is_account_name(&shown.organization),
        Owner::Me => !shown.user.is_empty() && !is_account_name(&shown.user),
    };
    let address = match admin.address_in(&form.address) {
        Ok(address) if !shown.has_bad_name => address,
        address => {
            shown.state = address.map_or_else(AddressState::Bad, |_| AddressState::Unknown);
            return admin
                .app_page(shown, StatusCode::UNPROCESSABLE_ENTITY)
                .await;
        }
    };
    if let Some(address) = &address
        && form.checked != address.as_str()
        && !github.check().leads_here(address).await
    {
        shown.address = address.as_str().to_owned();
        shown.state = AddressState::Unreachable;
        return admin.app_page(shown, StatusCode::OK).await;
    }
    let Some(session) = admin.sessions.current(&headers) else {
        return Ok(Redirect::to("/sign-in").into_response());
    };
    let state = github
        .begin_creation(NewCreation {
            session: &session,
            address: address.as_ref(),
            replaces: current.as_deref(),
        })
        .await?;
    let name = app_name(match shown.account() {
        // Names are unique on GitHub.
        "" => &state[..6],
        account => account,
    });
    // The browser has its session where it is now, which can be another address than GitHub's.
    let address = address.as_ref().map(PublicUrl::as_str);
    let here = browser_origin(&headers).or_else(|| address.map(str::to_owned));
    let Some(here) = here else {
        let text = "Your browser did not say at which address it is. Try another browser.";
        return Ok((StatusCode::BAD_REQUEST, text).into_response());
    };
    let manifest = Manifest {
        name: &name,
        address,
        webhook_path: WEBHOOK_PATH,
        redirect_url: &format!("{here}{CREATED}"),
        setup_url: &format!("{here}{REPOS}"),
        adds_proof_files: shown.adds_proof_files,
    };
    let web = github.urls().web();
    let account = match form.owner {
        Owner::Organization => format!("organizations/{}/", shown.organization),
        Owner::Me => String::new(),
    };
    let page = SendPage {
        action: format!("{web}/{account}settings/apps/new?state={state}"),
        manifest: manifest.to_json().to_string(),
    };
    let mut response = admin.setup_page(Step::App, page).await?;
    if let Some(target) = FormTarget::new(web) {
        response.extensions_mut().insert(target);
    }
    let draft = Draft {
        owner: shown.owner,
        organization: shown.organization,
        user: shown.user,
        address: address.unwrap_or_default().to_owned(),
        proof_files: shown.adds_proof_files,
    };
    if let Some(cookie) = draft.cookie() {
        response.headers_mut().append(SET_COOKIE, cookie);
    }
    Ok(response)
}

/// The address that the browser is at. Requests that change something always name it.
fn browser_origin(headers: &HeaderMap) -> Option<String> {
    let origin = headers.get(ORIGIN)?.to_str().ok()?;
    let url = reqwest::Url::parse(origin).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    is_web.then(|| url.origin().ascii_serialization())
}

/// What to suggest as the address of this server: the one in the browser, if GitHub could reach it.
fn suggested_address(headers: &HeaderMap) -> String {
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    let address = host.and_then(|host| public_address(&format!("https://{host}")).ok());
    address.map_or_else(String::new, |address| address.as_str().to_owned())
}

#[derive(Deserialize)]
pub(super) struct AddressForm {
    address: String,
}

/// Tells the script of the page how an address is doing.
pub(super) async fn check_address(
    State(admin): State<Admin>,
    Form(form): Form<AddressForm>,
) -> Response {
    let address = admin.address_in(&form.address);
    let state = match &address {
        Err(problem) => AddressState::Bad(*problem),
        Ok(None) => AddressState::Unknown,
        Ok(Some(address)) if admin.github.check().leads_here(address).await => AddressState::Works,
        Ok(Some(_)) => AddressState::Unreachable,
    };
    let address = address.ok().flatten();
    let address = address.as_ref().map_or("", PublicUrl::as_str);
    Json(json!({"state": state.name(), "text": state.text(), "address": address})).into_response()
}

#[derive(Deserialize)]
pub(super) struct CreatedQuery {
    code: Option<String>,
    state: Option<String>,
}

impl CreatedQuery {
    fn known(self) -> Option<(String, String)> {
        let is_plain = |text: &String| {
            (1..=MAX_CODE).contains(&text.len())
                && text
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        };
        self.code.filter(is_plain).zip(self.state.filter(is_plain))
    }
}

/// GitHub leads here once the App exists.
pub(super) async fn finish_app(
    State(admin): State<Admin>,
    headers: HeaderMap,
    Query(query): Query<CreatedQuery>,
) -> Result<Response, PageError> {
    let (Some((code, state)), Some(session)) = (query.known(), admin.sessions.current(&headers))
    else {
        return admin.arrival_page(Arrival::Unknown, String::new()).await;
    };
    let again = created_url(&code, &state);
    let github = &admin.github;
    match github.finish_creation(session, state, code).await? {
        Arrival::Connected => Ok(Redirect::to(REPOS).into_response()),
        Arrival::AlreadyConnected => Ok(Redirect::to(APP).into_response()),
        arrival => admin.arrival_page(arrival, again).await,
    }
}

#[derive(Default, Deserialize)]
pub(super) struct OwnQuery {
    #[serde(default)]
    replaces: String,
}

pub(super) async fn show_own(
    State(admin): State<Admin>,
    Query(OwnQuery { replaces }): Query<OwnQuery>,
) -> Result<Response, PageError> {
    let current = admin.github.saved_client_id();
    if !admin.github.can_save() || current.unwrap_or_default() != replaces {
        return Ok(Redirect::to(APP).into_response());
    }
    let page = OwnPage {
        replaces,
        ..OwnPage::default()
    };
    admin.setup_page(Step::App, page).await
}

/// The fields of the form, each no longer than it can sensibly be.
#[derive(Default)]
struct OwnForm {
    client_id: String,
    replaces: String,
    private_key: SecretString,
    webhook_secret: SecretString,
}

impl OwnForm {
    async fn read(mut fields: Multipart) -> Option<Self> {
        let mut form = Self::default();
        while let Some(mut field) = fields.next_field().await.ok()? {
            let name = field.name()?.to_owned();
            let most = if name == "private_key" {
                MAX_KEY_BYTES
            } else {
                MAX_TEXT_BYTES
            };
            let mut bytes = Vec::new();
            while let Some(part) = field.chunk().await.ok()? {
                bytes.extend_from_slice(&part);
                if bytes.len() > most {
                    return None;
                }
            }
            let text = String::from_utf8(bytes).ok()?;
            let text = text.trim();
            match name.as_str() {
                "client_id" => form.client_id = text.to_owned(),
                "replaces" => form.replaces = text.to_owned(),
                "private_key" => form.private_key = text.into(),
                "webhook_secret" => form.webhook_secret = text.into(),
                _ => {}
            }
        }
        Some(form)
    }
}

pub(super) async fn save_own(
    State(admin): State<Admin>,
    fields: Result<Multipart, MultipartRejection>,
) -> Result<Response, PageError> {
    let form = match fields {
        Ok(fields) => OwnForm::read(fields).await,
        Err(_) => None,
    };
    let Some(form) = form else {
        let page = OwnPage {
            replaces: admin.github.saved_client_id().unwrap_or_default(),
            problem: Some("That is not a key file from GitHub. Choose the .pem file.".to_owned()),
            ..OwnPage::default()
        };
        return admin.refuse_setup(Step::App, page).await;
    };
    let current = admin.github.saved_client_id();
    if !admin.github.can_save() || current.as_deref().unwrap_or_default() != form.replaces {
        return Ok(Redirect::to(APP).into_response());
    }
    let OwnForm {
        client_id,
        replaces,
        private_key,
        webhook_secret,
    } = form;
    let is_empty = |secret: &SecretString| secret.expose_secret().is_empty();
    let problem = if client_id.is_empty() || is_empty(&private_key) || is_empty(&webhook_secret) {
        "Fill in all three fields.".to_owned()
    } else {
        let own = OwnApp {
            client_id: client_id.clone(),
            private_key,
            webhook_secret,
        };
        match admin.github.connect_own(own, current.as_deref()).await? {
            Ok(()) => return Ok(Redirect::to(REPOS).into_response()),
            Err(OwnProblem::Overtaken) => {
                return admin.arrival_page(Arrival::Overtaken, String::new()).await;
            }
            Err(OwnProblem::NotAKey) => {
                "That is not a private key. Choose the .pem file from GitHub.".to_owned()
            }
            Err(OwnProblem::Refused) => {
                "GitHub does not accept this key for this Client ID. Check both.".to_owned()
            }
            Err(OwnProblem::NoAnswer) => "GitHub does not answer. Try again.".to_owned(),
            Err(OwnProblem::Lacks(lacks)) => format!(
                "This App still needs {}. Add it on GitHub under Permissions & events, then try \
                 again.",
                crate::settings::names(&lacks)
            ),
        }
    };
    let page = OwnPage {
        client_id,
        replaces,
        problem: Some(problem),
    };
    admin.refuse_setup(Step::App, page).await
}

// Step 2: the repositories -------------------------------------------------------------------------

pub(super) async fn show_repos(State(admin): State<Admin>) -> Result<Response, PageError> {
    let github = &admin.github;
    let overview = github.overview(FRESH).await;
    let progress = admin.progress_with(overview.as_deref()).await?;
    let Some(app) = github.app() else {
        return admin
            .show_step(Step::Repos, progress, None, ReposPage::NoApp)
            .await;
    };
    let app_name = progress.app.clone().unwrap_or_default();
    let Some(overview) = overview else {
        let page = ReposPage::NoAnswer { app_name };
        return admin.show_step(Step::Repos, progress, None, page).await;
    };
    let allowed = |name: &str| github.accounts().is_allowed(name);
    let usable = overview.accounts.iter().filter(|account| {
        account.repos.is_some() && !account.is_suspended && allowed(&account.name)
    });
    let accounts: Vec<_> = usable.collect();
    let install_url = github.install_url(&overview.identity);
    if accounts.is_empty() {
        let (refresh, page) = match overview.requests.first() {
            Some(account) => {
                let page = ReposPage::AskedOwner {
                    app_name,
                    account: account.clone(),
                    install_url,
                };
                (LONG_REFRESH_SECONDS, page)
            }
            None => {
                let named = |is_wanted: &dyn Fn(&Account) -> bool| -> Vec<String> {
                    let wanted = overview.accounts.iter().filter(|one| is_wanted(one));
                    wanted.map(|one| one.name.clone()).collect()
                };
                let page = ReposPage::NotInstalled {
                    app_name,
                    install_url,
                    settings_url: github.settings_url(&overview.identity),
                    // A public App can be installed by anyone.
                    strangers: named(&|one| !allowed(&one.name)),
                    suspended: named(&|one| allowed(&one.name) && one.is_suspended),
                    unlisted: named(&|one| allowed(&one.name) && !one.is_suspended),
                };
                (REFRESH_SECONDS, page)
            }
        };
        return admin
            .show_step(Step::Repos, progress, Some(refresh), page)
            .await;
    }
    let newest = accounts.iter().map(|account| account.installed_at).max();
    let since = newest.max(app.connected_at);
    let waiting = match github.last_event() {
        Some(_) => Waiting::Over,
        None if github.has_no_address() => Waiting::Never,
        None if since.is_some_and(|since| OffsetDateTime::now_utc() - since > EVENT_PATIENCE) => {
            Waiting::TooLong
        }
        None => Waiting::Yet,
    };
    let refresh = match waiting {
        Waiting::Over | Waiting::Never => None,
        Waiting::Yet => Some(REFRESH_SECONDS),
        Waiting::TooLong => Some(LONG_REFRESH_SECONDS),
    };
    let page = ReposPage::Connected {
        app_name,
        accounts: accounts.into_iter().map(Into::into).collect(),
        install_url,
        waiting,
        address: github.address(),
        settings_url: github.settings_url(&overview.identity),
    };
    admin.show_step(Step::Repos, progress, refresh, page).await
}

// Step 3: the provider -----------------------------------------------------------------------------

#[derive(Default, Deserialize)]
pub(super) struct ProviderQuery {
    /// The provider or the kind of server that is chosen.
    p: Option<String>,
    #[serde(default)]
    all: bool,
}

pub(super) async fn show_provider(
    State(admin): State<Admin>,
    Query(query): Query<ProviderQuery>,
) -> Result<Response, PageError> {
    let place = query.p.as_deref().and_then(Place::from_id);
    admin.provider_step(place, query.all, None, None).await
}

#[derive(Deserialize)]
pub(super) struct ProviderForm {
    provider: String,
    #[serde(flatten)]
    key: KeyForm,
}

/// Tests and saves a key, or goes on with the models that the page has shown.
pub(super) async fn save_provider(
    State(admin): State<Admin>,
    Form(form): Form<ProviderForm>,
) -> Result<Response, PageError> {
    let Some(place) = Place::from_id(&form.provider) else {
        return Ok(Redirect::to(PROVIDER).into_response());
    };
    if let Place::Provider(kind) = place
        && form.key.key.expose_secret().trim().is_empty()
        && let Some(provider) = admin.providers.find(kind).await?
        && provider.is_usable()
    {
        let shown = admin.server_fields(&provider).await?;
        if !kind.is_own_server() || form.key.fields(shown.clone()) == shown {
            admin.take_models(kind).await?;
            return Ok(Redirect::to(START).into_response());
        }
    }
    match admin.connect(place, &form.key).await? {
        Ok(kind) => {
            let page = format!("{PROVIDER}?p={}", kind.id());
            Ok(Redirect::to(&page).into_response())
        }
        Err(refusal) => {
            let page = admin.provider_step(Some(place), false, Some(&form.key), Some(refusal));
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page.await?).into_response())
        }
    }
}

/// The models of the main steps, and what is still to be chosen for them.
struct Models {
    /// The roles that have no usable model yet.
    open: Vec<CallStep>,
    suggestion: Option<Suggestion>,
}

impl Models {
    fn suggested(&self, step: CallStep) -> Option<&str> {
        let suggestion = self.suggestion.as_ref()?;
        Some(match step {
            CallStep::Find => &suggestion.finder,
            _ => &suggestion.helper,
        })
    }

    /// What a step uses now, or would use.
    fn shown(&self, settings: &Settings, step: CallStep) -> Option<String> {
        if self.open.contains(&step) {
            self.suggested(step).map(str::to_owned)
        } else {
            Some(settings.models(step).first().model().to_owned())
        }
    }
}

fn open_roles(settings: &Settings, providers: &[Provider]) -> Vec<CallStep> {
    let is_open = |step: &CallStep| settings.gateways(*step, providers).is_err();
    ROLES.into_iter().filter(is_open).collect()
}

// Step 4: the start --------------------------------------------------------------------------------

pub(super) async fn show_start(State(admin): State<Admin>) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    let page = StartPage {
        is_live: settings.mode == Mode::Live,
        daily_usd: super::pages::amount(settings.limits.daily_usd),
        problem: None,
        progress: admin.progress().await?,
        has_no_address: admin.github.has_no_address(),
    };
    admin.setup_page(Step::Start, page).await
}

#[derive(Deserialize)]
pub(super) struct StartForm {
    mode: Mode,
    daily_usd: String,
}

pub(super) async fn finish(
    State(admin): State<Admin>,
    Form(form): Form<StartForm>,
) -> Result<Response, PageError> {
    let daily = dollars(&form.daily_usd, Limits::HIGHEST_USD);
    let current = admin.settings.load().await?;
    // The other limits cannot be higher than the one for a day.
    let limits = daily.and_then(|daily| {
        let review = current.limits.review_usd.min(daily);
        Limits::new(daily, review).ok()
    });
    let Some(limits) = limits else {
        let page = StartPage {
            is_live: form.mode == Mode::Live,
            daily_usd: form.daily_usd,
            problem: Some(Refusal::Amount.to_string()),
            progress: admin.progress().await?,
            has_no_address: admin.github.has_no_address(),
        };
        return admin.refuse_setup(Step::Start, page).await;
    };
    let change = |settings: &mut Settings| {
        settings.mode = form.mode;
        settings.limits = limits;
        settings.reading_usd = settings.reading_usd.min(limits.daily_usd);
    };
    admin.settings.change(change).await?;
    admin.queue.resume_over_limit().await?;
    admin.github.finish_setup().await?;
    tracing::info!(mode = ?form.mode, ?limits, "setup finished");
    Ok(Redirect::to("/").into_response())
}

impl Admin {
    /// How far the setup is.
    async fn progress(&self) -> Result<Progress, PageError> {
        let overview = self.github.last_overview(RECENT).await;
        self.progress_with(overview.as_deref()).await
    }

    async fn progress_with(&self, overview: Option<&Overview>) -> Result<Progress, PageError> {
        let settings = self.settings.load().await?;
        let providers = self.providers.list().await?;
        let app = self.github.app();
        let is_done = open_roles(&settings, &providers).is_empty();
        let used = settings.models(CallStep::Find).first().provider();
        Ok(Progress {
            app: app.and_then(|app| Some(app.identity.as_ref()?.name.clone())),
            repos: overview.map_or(0, |overview| self.count_repos(overview)),
            provider: is_done.then(|| settings.names.of(used).into_owned()),
        })
    }

    /// The address that GitHub will use, if there is one. The one from the environment cannot be
    /// changed here.
    fn address_in(&self, text: &str) -> Result<Option<PublicUrl>, AddressProblem> {
        match self.github.env_address() {
            Some(address) => Ok(Some(address.clone())),
            None if text.trim().is_empty() => Ok(None),
            None => public_address(text).map(Some),
        }
    }

    fn count_repos(&self, overview: &Overview) -> usize {
        let accounts = overview.accounts.iter();
        let accounts = accounts.filter(|one| self.github.accounts().is_allowed(&one.name));
        accounts
            .filter_map(|one| one.repos.as_ref())
            .map(Vec::len)
            .sum()
    }

    async fn setup_page<C: proa::WebRenderSync>(
        &self,
        step: Step,
        content: C,
    ) -> Result<Response, PageError> {
        let progress = self.progress().await?;
        self.show_step(step, progress, None, content).await
    }

    async fn show_step<C: proa::WebRenderSync>(
        &self,
        step: Step,
        progress: Progress,
        refresh_seconds: Option<u8>,
        content: C,
    ) -> Result<Response, PageError> {
        SetupPage {
            step,
            progress,
            refresh_seconds,
            content,
        }
        .respond()
    }

    async fn refuse_setup<C: proa::WebRenderSync>(
        &self,
        step: Step,
        content: C,
    ) -> Result<Response, PageError> {
        let page = self.setup_page(step, content).await?;
        Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
    }

    fn empty_form(&self, headers: &HeaderMap) -> CreateForm {
        let env_address = self.github.env_address();
        let known = || match self.github.address() {
            Some(address) => address.as_str().to_owned(),
            None => suggested_address(headers),
        };
        let draft = Draft::read(headers).unwrap_or_else(|| Draft {
            owner: Owner::default(),
            organization: String::new(),
            user: String::new(),
            address: known(),
            proof_files: is_wanted(),
        });
        let address = env_address.map_or(draft.address, |address| address.as_str().to_owned());
        CreateForm {
            owner: draft.owner,
            organization: draft.organization,
            user: draft.user,
            has_bad_name: false,
            address,
            is_fixed: env_address.is_some(),
            state: AddressState::Unknown,
            replaces: self.github.saved_client_id().unwrap_or_default(),
            adds_proof_files: draft.proof_files,
        }
    }

    async fn app_page(&self, form: CreateForm, status: StatusCode) -> Result<Response, PageError> {
        let page = AppPage {
            form,
            can_save: self.github.can_save(),
            unreadable: self.github.unreadable().map(|app| app.name),
        };
        let page = self.setup_page(Step::App, page).await?;
        Ok((status, page).into_response())
    }

    async fn arrival_page(&self, arrival: Arrival, again: String) -> Result<Response, PageError> {
        let progress = self.progress().await?;
        let refresh = (arrival == Arrival::Busy).then_some(BUSY_SECONDS);
        let status = match arrival {
            Arrival::Busy => StatusCode::OK,
            Arrival::NoAnswer => StatusCode::BAD_GATEWAY,
            _ => StatusCode::CONFLICT,
        };
        let page = ArrivalPage {
            app_name: progress.app.clone(),
            arrival,
            again,
        };
        let page = self.show_step(Step::App, progress, refresh, page).await?;
        Ok((status, page).into_response())
    }

    async fn models_for(
        &self,
        kind: GatewayKind,
        settings: &Settings,
        providers: &[Provider],
    ) -> Result<Models, PageError> {
        let mut offered = self.providers.models(kind).await?;
        if let Some(provider) = providers.iter().find(|provider| provider.kind == kind) {
            offered.retain(|model| !provider.promise.leaves_out(&model.id));
        }
        // What someone has ticked comes before anything else.
        if offered.iter().any(|model| model.is_on) {
            offered.retain(|model| model.is_on);
        }
        Ok(Models {
            open: open_roles(settings, providers),
            suggestion: suggest(kind, &offered),
        })
    }

    async fn provider_step(
        &self,
        place: Option<Place>,
        shows_all: bool,
        typed: Option<&KeyForm>,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let settings = self.settings.load().await?;
        let providers = self.providers.list().await?;
        let used = settings.models(CallStep::Find).first().provider();
        let is_usable = |kind| {
            let mut usable = providers.iter().filter(|provider| provider.is_usable());
            usable.any(|provider| provider.kind == kind)
        };
        // Without a choice, one that is there already comes first, for example from the environment.
        let place = place.unwrap_or_else(|| {
            let connected = providers.iter().find(|provider| provider.is_usable());
            let connected = connected.map(|provider| provider.kind);
            Place::Provider(if is_usable(used) {
                used
            } else {
                connected.unwrap_or(GatewayKind::OpenAi)
            })
        });
        let mut all = providers.iter();
        let connected = all.find(|provider| Place::Provider(provider.kind) == place);
        let connected = connected.filter(|provider| provider.is_usable() && refusal.is_none());
        let models = match connected {
            Some(provider) => {
                let models = self
                    .models_for(provider.kind, &settings, &providers)
                    .await?;
                Some([CallStep::Find, CallStep::Verify].map(|step| models.shown(&settings, step)))
            }
            None => None,
        };
        let shown = match connected {
            Some(provider) => self.server_fields(provider).await?,
            None => self.first_fields(place).await?,
        };
        let own_servers = providers.iter();
        let own_servers = own_servers.filter(|one| one.kind.is_own_server() && one.is_usable());
        let page = ProviderPage {
            place,
            own_servers: own_servers
                .map(|provider| (provider.kind, provider.name.clone()))
                .collect(),
            shows_all,
            source: connected.map(|provider| provider.source),
            key_end: connected.map(|provider| provider.key_end.clone()),
            fields: match typed {
                Some(form) => form.fields(shown),
                None => shown,
            },
            models,
            can_save_keys: self.providers.can_save_keys(),
            refusal,
        };
        self.setup_page(Step::Provider, page).await
    }

    /// Whether nothing that a review needs can run yet.
    pub(super) async fn has_no_models(&self) -> Result<bool, PageError> {
        let settings = self.settings.load().await?;
        let open = open_roles(&settings, &self.providers.list().await?);
        Ok(open.len() == ROLES.len())
    }

    /// Switches on and saves the models that the page has shown. What works already stays.
    pub(super) async fn take_models(&self, kind: GatewayKind) -> Result<(), PageError> {
        let settings = self.settings.load_stored().await?;
        let providers = self.providers.list().await?;
        let models = self.models_for(kind, &settings, &providers).await?;
        let mut chosen = Vec::new();
        for step in &models.open {
            let Some(model) = models.suggested(*step) else {
                continue;
            };
            let choice = ModelChoice::new(kind, model);
            let Ok(shared) = choice.and_then(|choice| StepModels::try_from((choice, None))) else {
                continue;
            };
            if kind.is_own_server() {
                self.count_as_free(kind, model).await?;
            }
            let database = self.providers.pool();
            self.providers
                .switch_model(database, kind, model, true)
                .await?;
            chosen.push((*step, shared));
        }
        if chosen.is_empty() {
            return Ok(());
        }
        let change = |settings: &mut Settings| {
            for (step, models) in chosen {
                settings.share_models(step, models);
            }
        };
        self.settings.change(change).await?;
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, "models of the first provider chosen");
        Ok(())
    }

    /// An own server costs nothing per call, and a model needs a price before it can be used.
    pub(super) async fn count_as_free(&self, kind: GatewayKind, model: &str) -> sqlx::Result<()> {
        let models = self.providers.models(kind).await?;
        let has_price = models
            .iter()
            .any(|one| one.id == model && one.price().is_some());
        if has_price {
            return Ok(());
        }
        let free = Price::flat(0.0, 0.0);
        self.providers.set_price(kind, model, Some(&free)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_github_adds_is_taken_over_from_an_address() {
        let after = |uri: &str| address_after_github(&uri.parse().unwrap());
        assert_eq!(
            after("/setup/github/created?code=ab-1&state=cd_2&next=https://evil.example"),
            Some("/setup/github/created?code=ab-1&state=cd_2".to_owned())
        );
        for bad in [
            "/setup/github/created",
            "/setup/github/created?code=a",
            "/setup/github/created?code=%22%3E%3Cscript%3E&state=b",
        ] {
            assert_eq!(after(bad).as_deref(), Some(APP), "{bad}");
        }
        assert_eq!(
            after("/setup/repositories?installation_id=1&setup_action=install").as_deref(),
            Some(AFTER_INSTALL)
        );
        assert_eq!(after("/setup/repositories").as_deref(), Some(REPOS));
        assert_eq!(after("/settings"), None);
        assert_eq!(after("/setup//evil.example"), None);
    }

    #[test]
    fn the_address_in_the_browser_is_suggested() {
        let suggested = |host: &str| {
            let headers = HeaderMap::from_iter([(HOST, host.parse().unwrap())]);
            suggested_address(&headers)
        };
        assert_eq!(
            suggested("reviews.example.com"),
            "https://reviews.example.com"
        );
        for private in [
            "localhost:8080",
            "127.0.0.1:8080",
            "[::1]:8080",
            "10.0.0.7",
            "",
        ] {
            assert_eq!(suggested(private), "", "{private}");
        }
        assert_eq!(suggested_address(&HeaderMap::new()), "");
    }
}

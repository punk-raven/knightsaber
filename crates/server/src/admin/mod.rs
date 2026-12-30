//! The signed-in panel for choosing models and the review mode, and for reading reviews.

mod agent_setup;
mod connection;
mod github;
mod guard;
mod guide_picks;
mod guides;
mod home;
mod knowledge;
mod leaving;
mod logs;
mod notice;
mod pages;
mod prompts;
mod proof_setup;
mod proofs;
mod providers;
mod reviews;
mod session;
mod settings;
mod setup;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Form, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, RETRY_AFTER,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, map_response};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use sqlx::PgPool;

use crate::answers::{Answers, Lessons};
use crate::diffs::Diffs;
use crate::folders::Folders;
use crate::github_app::GitHubLink;
use crate::knowledge::KnowledgeStore;
use crate::proofs::ProofStore;
use crate::providers::Providers;
use crate::queue::Queue;
use crate::reviewer::Reviewer;
use crate::runs::Runs;
use crate::settings::{SettingsStore, UnreadableSettings};
use crate::spending::Spending;
pub use guard::TrustedProxies;
use knightsaber_ui::assets;
pub(crate) use pages::list::encode_path;
pub(crate) use pages::on_github::OnGitHub;
use proofs::ProofLink;
use session::{
    Sessions, SignIn, can_sign_in, redirect_with_cookie, require_same_origin, require_session,
};

pub(crate) const LASTING: &str = "public, max-age=31536000, immutable";
/// The forms are small, and one of them can be sent without signing in.
const MAX_FORM_BYTES: usize = 16 * 1024;
/// The names of many models can be ticked at once.
const MAX_LIST_BYTES: usize = 128 * 1024;
/// The text of a prompt, of which every character can take up twelve bytes in a form.
const MAX_PROMPT_BYTES: usize = 256 * 1024;
const PAGE_POLICY: &str = "default-src 'none'; style-src 'self'; script-src 'self'; \
    connect-src 'self'; font-src 'self'; img-src 'self' data:; \
    manifest-src 'self'; media-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

#[derive(Clone)]
struct Admin {
    github: GitHubLink,
    diffs: Diffs,
    folders: Folders,
    queue: Queue,
    settings: SettingsStore,
    spending: Spending,
    knowledge: KnowledgeStore,
    proofs: ProofStore,
    answers: Answers,
    lessons: Lessons,
    reviewer: Arc<Reviewer>,
    providers: Providers,
    runs: Runs,
    sessions: Sessions,
    proxies: TrustedProxies,
}

/// What the panel shows and changes.
pub(crate) struct Stores {
    /// Loads what the reviewed commits changed.
    pub github: GitHubLink,
    pub queue: Queue,
    pub settings: SettingsStore,
    pub spending: Spending,
    pub knowledge: KnowledgeStore,
    pub proofs: ProofStore,
    pub answers: Answers,
    /// Writes the summary on GitHub again after a decision.
    pub reviewer: Arc<Reviewer>,
    pub providers: Providers,
}

impl Admin {
    fn on_github(&self) -> OnGitHub {
        OnGitHub::new(self.github.urls().web())
    }
}

pub(crate) fn router(
    pool: PgPool,
    stores: Stores,
    password: &SecretString,
    proxies: TrustedProxies,
) -> Router {
    let sessions = Sessions::new(pool.clone(), password);
    let Stores {
        github,
        queue,
        settings,
        spending,
        knowledge,
        proofs,
        answers,
        reviewer,
        providers,
    } = stores;
    let previews = proofs::previews(proofs.clone(), settings.clone());
    let admin = Admin {
        diffs: Diffs::new(github.clone()),
        folders: Folders::new(github.clone()),
        github,
        queue,
        settings,
        spending,
        knowledge,
        proofs,
        answers,
        lessons: Lessons::new(pool.clone()),
        reviewer,
        providers,
        runs: Runs::new(pool),
        sessions: sessions.clone(),
        proxies,
    };
    let setup = Router::new()
        .route("/setup", get(setup::show))
        .route(setup::APP, get(setup::show_app).post(setup::create_app))
        .route("/setup/github/address", post(setup::check_address))
        .route(setup::CREATED, get(setup::finish_app))
        .route(
            setup::OWN,
            get(setup::show_own)
                .post(setup::save_own)
                .layer(DefaultBodyLimit::max(setup::MAX_OWN_BYTES)),
        )
        .route(setup::REPOS, get(setup::show_repos))
        .route(
            setup::PROVIDER,
            get(setup::show_provider).post(setup::save_provider),
        )
        .route(setup::START, get(setup::show_start).post(setup::finish))
        .layer(from_fn_with_state(
            admin.clone(),
            setup::only_without_env_app,
        ));
    let routes = Router::new()
        .merge(setup)
        .route("/", get(home::show))
        .route("/settings/github/add", get(github::show_add))
        .route("/settings/github/open", get(github::open))
        .route("/settings/github/allow", post(github::allow))
        .route("/settings/github/stop", post(github::stop_allowing))
        .route("/settings/add", get(providers::choose))
        .route(
            "/settings/add/{provider}",
            get(providers::show_connect).post(providers::connect),
        )
        .route(
            "/settings/add/{provider}/models",
            get(providers::show_models)
                .post(providers::choose_models)
                .layer(DefaultBodyLimit::max(MAX_LIST_BYTES)),
        )
        .route(
            "/settings/add/{provider}/limits",
            get(providers::show_limits).post(providers::finish),
        )
        .route("/settings/{provider}", get(providers::show))
        .route("/settings/{provider}/key", post(providers::save_key))
        .route("/settings/{provider}/name", post(providers::rename))
        .route(
            "/settings/{provider}/by-hand",
            post(providers::save_by_hand),
        )
        .route("/settings/{provider}/test", post(providers::test_key))
        .route("/settings/{provider}/refresh", post(providers::refresh))
        .route("/settings/{provider}/limits", post(providers::save_limits))
        .route(
            "/settings/{provider}/switch",
            get(providers::ask_switch_off).post(providers::switch),
        )
        .route(
            "/settings/{provider}/retention",
            post(providers::confirm_retention),
        )
        .route(
            "/settings/{provider}/model",
            get(providers::ask_model_off).post(providers::switch_model),
        )
        .route("/settings/{provider}/price", post(providers::save_price))
        .route(
            "/settings/{provider}/remove",
            get(providers::ask_remove).post(providers::remove),
        )
        .merge(settings::routes())
        .merge(agent_setup::routes())
        .merge(prompts::routes())
        .merge(proofs::routes())
        .merge(guide_picks::routes())
        .merge(knowledge::routes())
        .merge(guides::routes())
        .route("/reviews", get(reviews::show_list))
        .route("/reviews/marks", get(reviews::show_mark_totals))
        .route("/reviews/open", get(reviews::open))
        .route("/reviews/start", post(reviews::start))
        .route("/reviews/{id}", get(reviews::show_overview))
        .route("/reviews/{id}/findings", get(reviews::show_findings))
        .route("/reviews/{id}/files", get(reviews::show_files))
        .route("/reviews/{id}/log", get(reviews::show_log))
        .route("/reviews/{id}/marks", get(reviews::show_marks))
        .route("/reviews/{id}/again", post(reviews::again))
        .route("/reviews/{id}/prove", post(reviews::prove))
        .route(
            "/reviews/{id}/findings/{index}/try",
            post(reviews::try_answer),
        )
        .route("/reviews/{id}/reopen", post(reviews::bring_back))
        .route("/reviews/{id}/diff/{file}/lines", get(reviews::show_lines))
        .route("/reviews/{id}/diff/{file}/{part}", get(reviews::show_part))
        .route("/marks", post(reviews::save_mark))
        .route("/logs", get(logs::show_list))
        .route("/logs/{kind}/{id}", get(logs::show_run))
        .layer(from_fn_with_state(sessions, require_session))
        .route("/sign-in", get(show_sign_in).post(sign_in))
        .route("/sign-out", post(sign_out))
        .layer(DefaultBodyLimit::max(MAX_FORM_BYTES))
        .layer(from_fn(require_same_origin))
        .layer(map_response(protect_page))
        .with_state(admin)
        .merge(previews);
    let own = [
        &pages::SCRIPT,
        &pages::columns::COLUMNS_CSS,
        &pages::connection::HOME_CSS,
        &pages::list::RUNS_CSS,
        &pages::list::RUNS_JS,
        &pages::setup::SETUP_CSS,
        &pages::setup::SETUP_JS,
    ];
    let assets = assets::ALL
        .into_iter()
        .chain(own)
        .chain(pages::file_icon::assets());
    assets.fold(routes, |router, asset| {
        let headers = [
            (CONTENT_TYPE, asset.content_type()),
            (CACHE_CONTROL, LASTING),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ];
        let answer = get(move || async move { (headers, asset.bytes()) });
        router.route(asset.path(), answer)
    })
}

/// Where the form of a page may go besides this server.
#[derive(Clone)]
struct FormTarget(HeaderValue);

impl FormTarget {
    /// `origin` is one that was parsed, so it cannot add anything to the policy.
    fn new(origin: &str) -> Option<Self> {
        let policy = PAGE_POLICY.replace(
            "form-action 'self'",
            &format!("form-action 'self' {origin}"),
        );
        HeaderValue::try_from(policy).ok().map(Self)
    }
}

async fn protect_page(mut response: Response) -> Response {
    let target = response.extensions_mut().remove::<FormTarget>();
    let headers = response.headers_mut();
    for (name, value) in [
        (CONTENT_SECURITY_POLICY, PAGE_POLICY),
        (CACHE_CONTROL, "no-store"),
        (REFERRER_POLICY, "same-origin"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if let Some(FormTarget(policy)) = target {
        headers.insert(CONTENT_SECURITY_POLICY, policy);
    }
    response
}

/// Also what `pages.js` shows for this status.
const NOT_CHANGED: &str = "Nothing was saved, because the stored settings cannot be read. They are \
    still there, and the log of the server says what is wrong with them.";

struct PageError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for PageError {
    fn from(error: E) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        if self.0.chain().any(|cause| cause.is::<UnreadableSettings>()) {
            tracing::error!(
                error = format!("{:#}", self.0),
                "refused to change settings"
            );
            return (StatusCode::CONFLICT, NOT_CHANGED).into_response();
        }
        tracing::error!(
            error = format!("{:#}", self.0),
            "could not serve the admin panel"
        );
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. Try again in a moment.",
        )
            .into_response()
    }
}

#[derive(Deserialize)]
struct SignInQuery {
    /// The page about a proof that someone wanted to see.
    next: Option<String>,
}

/// Whoever is signed in goes on at once. A link in a comment comes this way, see
/// [`session::require_session`].
async fn show_sign_in(
    State(admin): State<Admin>,
    headers: HeaderMap,
    Query(query): Query<SignInQuery>,
) -> Result<Response, PageError> {
    let next = query.next.as_deref().and_then(ProofLink::read);
    if admin.sessions.is_valid(&headers).await? {
        let page = next.map_or_else(|| "/".to_owned(), |next| next.to_string());
        return Ok(Redirect::to(&page).into_response());
    }
    if !can_sign_in(&headers) {
        return Ok(Html(pages::sign_in::needs_https()?).into_response());
    }
    Ok(Html(pages::sign_in::html(None, next.as_ref())?).into_response())
}

#[derive(Deserialize)]
struct SignInForm {
    password: SecretString,
    next: Option<String>,
}

async fn sign_in(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<SignInForm>,
) -> Result<Response, PageError> {
    let client = admin.proxies.client(socket, &headers);
    let password = form.password.expose_secret();
    let next = form.next.as_deref().and_then(ProofLink::read);
    let page = |problem: &str| pages::sign_in::html(Some(problem), next.as_ref()).map(Html);
    match admin.sessions.sign_in(client, password).await? {
        SignIn::Done(cookie) => {
            let page = next.as_ref().map(ToString::to_string);
            Ok(redirect_with_cookie(page.as_deref().unwrap_or("/"), cookie))
        }
        SignIn::WrongPassword => {
            let page = page("That password is not correct.")?;
            Ok((StatusCode::UNAUTHORIZED, page).into_response())
        }
        SignIn::TooEarly(wait) => {
            let seconds = wait.as_secs() + 1;
            let page = page(&format!(
                "Too many wrong passwords. Try again in {}.",
                if seconds > 90 {
                    format!("{} minutes", seconds.div_ceil(60))
                } else {
                    format!("{seconds} seconds")
                }
            ))?;
            let headers = [(RETRY_AFTER, seconds.to_string())];
            Ok((StatusCode::TOO_MANY_REQUESTS, headers, page).into_response())
        }
    }
}

async fn sign_out(State(admin): State<Admin>, headers: HeaderMap) -> Result<Response, PageError> {
    let cookie = admin.sessions.sign_out(&headers).await?;
    Ok(redirect_with_cookie("/sign-in", cookie))
}

use std::net::IpAddr;
use std::time::Duration;

use aws_lc_rs::rand;
use axum::extract::{Request, State};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{AppendHeaders, Html, IntoResponse, Redirect, Response};
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

use super::guard::Guard;
use super::proofs::ProofLink;
use super::setup;

const COOKIE_NAME: &str = "__Host-session";
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
/// Slows down password guessing without letting a guesser lock anyone out.
const FAILURE_DELAY: Duration = Duration::from_secs(1);

type TokenHash = [u8; 32];

#[derive(Clone)]
pub(super) struct Sessions {
    pool: PgPool,
    password_hash: TokenHash,
    guard: Guard,
}

/// What came of a password.
pub(super) enum SignIn {
    /// Carries the cookie of the new session.
    Done(String),
    WrongPassword,
    TooEarly(Duration),
}

impl Sessions {
    pub fn new(pool: PgPool, password: &SecretString) -> Self {
        Self {
            pool,
            password_hash: hash(password.expose_secret()),
            guard: Guard::default(),
        }
    }

    pub async fn sign_in(&self, client: IpAddr, password: &str) -> anyhow::Result<SignIn> {
        if let Err(wait) = self.guard.begin(client) {
            return Ok(SignIn::TooEarly(wait));
        }
        if !bool::from(hash(password).ct_eq(&self.password_hash)) {
            tracing::warn!(%client, "someone tried a wrong admin password");
            tokio::time::sleep(FAILURE_DELAY).await;
            return Ok(SignIn::WrongPassword);
        }
        self.guard.succeeded(client);
        let mut bytes = [0_u8; 32];
        rand::fill(&mut bytes)?;
        let token = hex::encode(bytes);
        sqlx::query("DELETE FROM admin_sessions WHERE expires_at < now()")
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO admin_sessions (token_hash, expires_at)
             VALUES ($1, now() + make_interval(secs => $2))",
        )
        .bind(self.token_hash(&token))
        .bind(LIFETIME.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(SignIn::Done(cookie(&token, LIFETIME)))
    }

    pub async fn sign_out(&self, headers: &HeaderMap) -> sqlx::Result<String> {
        if let Some(token) = session_token(headers) {
            sqlx::query("DELETE FROM admin_sessions WHERE token_hash = $1")
                .bind(self.token_hash(token))
                .execute(&self.pool)
                .await?;
        }
        Ok(cookie("", Duration::ZERO))
    }

    /// Depends on the password, so that every session ends when it changes.
    fn token_hash(&self, token: &str) -> TokenHash {
        let hash = Sha256::new().chain_update(self.password_hash);
        hash.chain_update(token).finalize().into()
    }

    /// What to tie something to that only this session may finish.
    pub fn current(&self, headers: &HeaderMap) -> Option<TokenHash> {
        session_token(headers).map(|token| self.token_hash(token))
    }

    pub async fn is_valid(&self, headers: &HeaderMap) -> sqlx::Result<bool> {
        let Some(token) = session_token(headers) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM admin_sessions
                            WHERE token_hash = $1 AND expires_at > now())",
        )
        .bind(self.token_hash(token))
        .fetch_one(&self.pool)
        .await
    }
}

pub(super) async fn require_session(
    State(sessions): State<Sessions>,
    request: Request,
    next: Next,
) -> Response {
    match sessions.is_valid(request.headers()).await {
        Ok(true) => next.run(request).await,
        Ok(false) => ask_to_sign_in(&request),
        Err(error) => {
            tracing::error!(%error, "could not check a session");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Links in comments lead to a proof. The cookie does not come along from another website, so a page
/// first leads to the sign-in, to which the browser sends it. It cannot lead to the proof itself: a
/// browser that is asked for the address it is at, with a `#` in it, loads nothing.
fn ask_to_sign_in(request: &Request) -> Response {
    if let Some(page) = way_back(request) {
        return page;
    }
    let address = request.uri().to_string();
    let Some(link) = ProofLink::read(&address).filter(|_| request.method().is_safe()) else {
        return Redirect::to("/sign-in").into_response();
    };
    let sign_in = format!("/sign-in?next={}", url_encode(&link.to_string()));
    if is_cross_site(request) {
        return lead_to(&sign_in, "Proof", "Open the proof");
    }
    Redirect::to(&sign_in).into_response()
}

/// GitHub sends the browser back to the setup, also without the cookie. The page leads to itself in
/// the same way. Whatever has to be true of the session is checked after that.
fn way_back(request: &Request) -> Option<Response> {
    if !request.method().is_safe() || !is_cross_site(request) {
        return None;
    }
    let address = setup::address_after_github(request.uri())?;
    Some(lead_to(&address, "Setup", "Go on"))
}

fn is_cross_site(request: &Request) -> bool {
    let site = request.headers().get("sec-fetch-site");
    site.is_some_and(|site| site == HeaderValue::from_static("cross-site"))
}

/// `address` is built from known parts, so only its separators need care.
fn lead_to(address: &str, title: &str, text: &str) -> Response {
    let address = address.replace('&', "&amp;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta http-equiv=\"refresh\" content=\"0;url={address}\">\
         <title>{title}</title><a href=\"{address}\">{text}</a></html>"
    );
    Html(page).into_response()
}

fn url_encode(text: &str) -> String {
    let encoded = text.bytes().map(|byte| match byte {
        b'/' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => char::from(byte).to_string(),
        _ => format!("%{byte:02X}"),
    });
    encoded.collect()
}

/// Refuses forms that another website submits on behalf of a signed-in person.
pub(super) async fn require_same_origin(request: Request, next: Next) -> Response {
    let is_same_origin = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|site| site == HeaderValue::from_static("same-origin"));
    if request.method().is_safe() || is_same_origin {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

pub(super) fn redirect_with_cookie(to: &str, cookie: String) -> Response {
    (AppendHeaders([(SET_COOKIE, cookie)]), Redirect::to(to)).into_response()
}

fn cookie(token: &str, lifetime: Duration) -> String {
    format!(
        "{COOKIE_NAME}={token}; Path=/; Max-Age={}; Secure; HttpOnly; SameSite=Strict",
        lifetime.as_secs()
    )
}

fn session_token(headers: &HeaderMap) -> Option<&str> {
    cookie_value(headers, COOKIE_NAME)
}

pub(super) fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split("; "))
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

fn hash(text: &str) -> TokenHash {
    Sha256::digest(text).into()
}

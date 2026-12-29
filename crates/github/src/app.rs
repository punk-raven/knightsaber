use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::header::HeaderMap;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::{Method, Request, RequestBuilder, Response, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use tokio::sync::Mutex;

use crate::workflow::WorkflowClient;

pub(crate) const JSON: &str = "application/vnd.github+json";
pub(crate) const API_VERSION: &str = "2026-03-10";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 3;
const DEFAULT_RATE_LIMIT_WAIT: Duration = Duration::from_secs(60);
/// GitHub resets its limits every hour, so a longer wait can only be a mistake.
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(65 * 60);
const MAX_TRIES: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_secs(1);
/// A longer wait is left to the caller, so that it does not hold up other work.
const MAX_WAIT_IN_PLACE: Duration = Duration::from_secs(60);
/// GitHub installation tokens last an hour; renewing early keeps one valid for a whole review.
const TOKEN_LIFETIME: Duration = Duration::from_secs(40 * 60);
pub(crate) const PAGE_SIZE: usize = 100;
/// Far more than any list should have. One that goes on is an error, never a list that is cut off.
const MAX_PAGES: usize = 1_000;
/// Background work leaves one part in this many of the hourly quota to the reviews.
const QUOTA_SHARE_FOR_REVIEWS: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstallationId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoName {
    owner: String,
    name: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("expected a repository name like owner/name")]
pub struct InvalidRepoName;

impl FromStr for RepoName {
    type Err = InvalidRepoName;

    fn from_str(full_name: &str) -> Result<Self, Self::Err> {
        match full_name.split_once('/') {
            Some((owner, name)) if is_name(owner) && is_name(name) => Ok(Self {
                owner: owner.into(),
                name: name.into(),
            }),
            _ => Err(InvalidRepoName),
        }
    }
}

/// Whether GitHub gives such names to accounts and repositories, so that one can stand in a URL.
/// The names of bots like `dependabot[bot]` are not among them.
pub(crate) fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

impl RepoName {
    /// The account that the repository belongs to, which is also the one that installed the App.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("the GitHub App private key is not valid")]
    PrivateKey(#[source] jsonwebtoken::errors::Error),
    #[error("could not reach GitHub")]
    Transport(#[from] reqwest::Error),
    #[error("the address of GitHub is not valid")]
    Address,
    #[error("GitHub asked to wait {} seconds", wait.as_secs())]
    RateLimited { wait: Duration },
    #[error("GitHub answered {status} to {action}: {message}")]
    Rejected {
        action: &'static str,
        status: StatusCode,
        message: String,
    },
    #[error("there were still more entries after {} when {action}", MAX_PAGES * PAGE_SIZE)]
    TooLong { action: &'static str },
}

impl GitHubError {
    /// Whether the same request can succeed later without anyone changing anything.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) | Self::RateLimited { .. } => true,
            Self::Rejected { status, .. } => status.is_server_error(),
            Self::PrivateKey(_) | Self::Address | Self::TooLong { .. } => false,
        }
    }

    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Rejected { status, .. } if *status == StatusCode::NOT_FOUND)
    }

    /// Whether GitHub does not know who asks: the App is deleted, or its key is.
    #[must_use]
    pub fn is_unknown_app(&self) -> bool {
        let is_unauthorized =
            matches!(self, Self::Rejected { status, .. } if *status == StatusCode::UNAUTHORIZED);
        is_unauthorized || self.is_not_found()
    }

    /// Whether GitHub certainly did not carry out the request.
    #[must_use]
    pub fn is_refusal(&self) -> bool {
        match self {
            Self::RateLimited { .. }
            | Self::PrivateKey(_)
            | Self::Address
            | Self::TooLong { .. } => true,
            Self::Rejected { status, .. } => status.is_client_error(),
            Self::Transport(_) => false,
        }
    }
}

/// What a request may reach, which decides the token it is sent with.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    /// The App itself, which can only list where it is installed.
    App,
    /// Reads pull requests and their comments in every repository of an installation.
    Installation(InstallationId),
    Repo(InstallationId, RepoName),
    /// Starts and stops workflow runs. Kept apart, because not every installation has granted it.
    Workflows(InstallationId, RepoName),
}

struct CachedToken {
    token: Arc<SecretString>,
    renew_at: SystemTime,
}

/// Where GitHub is, and how to reach it.
#[derive(Clone)]
struct Api {
    http: reqwest::Client,
    base_url: String,
}

impl Api {
    fn new(base_url: impl Into<String>) -> Result<Self, GitHubError> {
        Self::with_redirects(base_url, Policy::default())
    }

    fn with_redirects(base_url: impl Into<String>, redirects: Policy) -> Result<Self, GitHubError> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(redirects)
                .build()?,
            base_url: base_url.into(),
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base_url))
            .header(USER_AGENT, "knightsaber")
            .header(ACCEPT, JSON)
            .header("X-GitHub-Api-Version", API_VERSION)
    }
}

pub struct GitHubApp {
    api: Api,
    client_id: String,
    key: EncodingKey,
    tokens: Mutex<HashMap<Scope, CachedToken>>,
}

#[derive(Serialize)]
struct Claims<'a> {
    iat: u64,
    exp: u64,
    iss: &'a str,
}

impl GitHubApp {
    pub fn new(
        base_url: impl Into<String>,
        client_id: impl Into<String>,
        private_key_pem: &SecretString,
    ) -> Result<Arc<Self>, GitHubError> {
        Ok(Arc::new(Self {
            api: Api::new(base_url)?,
            client_id: client_id.into(),
            key: EncodingKey::from_rsa_pem(private_key_pem.expose_secret().as_bytes())
                .map_err(GitHubError::PrivateKey)?,
            tokens: Mutex::default(),
        }))
    }

    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub async fn repo(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: RepoName,
    ) -> Result<RepoClient, GitHubError> {
        let client = self.client(Scope::Repo(installation, repo.clone()));
        // Without access, nothing else about the repository can work.
        client.access.token().await?;
        Ok(RepoClient::new(client, repo))
    }

    /// Fails when the installation has not granted the App write access to Actions.
    pub async fn workflows(
        self: &Arc<Self>,
        installation: InstallationId,
        repo: RepoName,
    ) -> Result<WorkflowClient, GitHubError> {
        let client = self.client(Scope::Workflows(installation, repo.clone()));
        client.access.token().await?;
        Ok(WorkflowClient(RepoClient::new(client, repo)))
    }

    /// Opens pull requests with files of its own, also workflows. Fails when the installation has not
    /// granted the App that much, which no review needs. The token is never kept for something else.
    pub async fn author(
        &self,
        installation: InstallationId,
        repo: RepoName,
    ) -> Result<RepoClient, GitHubError> {
        let access = json!({
            "repositories": [repo.name],
            "permissions": {
                "contents": "write",
                "metadata": "read",
                "pull_requests": "write",
                "workflows": "write",
            },
        });
        let client = Client {
            api: self.api.clone(),
            access: Access::Token(self.issue(installation, &access).await?),
        };
        Ok(RepoClient::new(client, repo))
    }

    pub(crate) fn client(self: &Arc<Self>, scope: Scope) -> Client {
        Client {
            api: self.api.clone(),
            access: Access::App(Arc::clone(self), scope),
        }
    }

    async fn token(&self, scope: &Scope) -> Result<Arc<SecretString>, GitHubError> {
        let (installation, access) = match scope {
            Scope::App => return Ok(Arc::new(self.jwt()?.into())),
            Scope::Installation(id) => (
                id,
                json!({"permissions": {
                    "issues": "read", "metadata": "read", "pull_requests": "read",
                }}),
            ),
            Scope::Repo(id, repo) => (
                id,
                json!({
                    "repositories": [repo.name],
                    "permissions": {
                        "checks": "write",
                        "contents": "read",
                        "issues": "write",
                        "metadata": "read",
                        "pull_requests": "write",
                    },
                }),
            ),
            Scope::Workflows(id, repo) => (
                id,
                json!({
                    "repositories": [repo.name],
                    "permissions": {"actions": "write", "metadata": "read"},
                }),
            ),
        };
        if let Some(cached) = self.tokens.lock().await.get(scope)
            && cached.renew_at > SystemTime::now()
        {
            return Ok(Arc::clone(&cached.token));
        }
        let token = self.issue(*installation, &access).await?;
        let mut tokens = self.tokens.lock().await;
        tokens.retain(|_, cached| cached.renew_at > SystemTime::now());
        tokens.insert(
            scope.clone(),
            CachedToken {
                token: Arc::clone(&token),
                renew_at: SystemTime::now() + TOKEN_LIFETIME,
            },
        );
        Ok(token)
    }

    async fn issue(
        &self,
        installation: InstallationId,
        access: &serde_json::Value,
    ) -> Result<Arc<SecretString>, GitHubError> {
        #[derive(Deserialize)]
        struct Issued {
            token: SecretString,
        }
        let response = self
            .api
            .request(
                Method::POST,
                &format!("/app/installations/{}/access_tokens", installation.0),
            )
            .bearer_auth(self.jwt()?)
            .json(access)
            .send()
            .await?;
        let issued: Issued = accept("creating an access token", response)
            .await?
            .json()
            .await?;
        Ok(Arc::new(issued.token))
    }

    async fn forget(&self, token: &Arc<SecretString>) {
        let mut tokens = self.tokens.lock().await;
        tokens.retain(|_, cached| !Arc::ptr_eq(&cached.token, token));
    }

    fn jwt(&self) -> Result<String, GitHubError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let claims = Claims {
            iat: now.saturating_sub(60),
            exp: now + 9 * 60,
            iss: &self.client_id,
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map_err(GitHubError::PrivateKey)
    }
}

/// Who asks GitHub.
enum Access {
    /// An App, which makes itself a token for each scope and renews it.
    App(Arc<GitHubApp>, Scope),
    /// Whoever the token belongs to. Nobody here can renew it.
    Token(Arc<SecretString>),
}

impl Access {
    async fn token(&self) -> Result<Arc<SecretString>, GitHubError> {
        match self {
            Self::App(app, scope) => app.token(scope).await,
            Self::Token(token) => Ok(Arc::clone(token)),
        }
    }

    /// Returns a new token for one that GitHub did not accept, where there can be one.
    async fn renew(
        &self,
        refused: &Arc<SecretString>,
    ) -> Result<Option<Arc<SecretString>>, GitHubError> {
        let Self::App(app, scope) = self else {
            return Ok(None);
        };
        app.forget(refused).await;
        app.token(scope).await.map(Some)
    }

    /// Whether this is background work, which has to leave a part of the quota to the reviews.
    fn is_background(&self) -> bool {
        matches!(self, Self::App(_, Scope::Installation(_)))
    }
}

/// Sends requests with the access that it was given.
pub(crate) struct Client {
    api: Api,
    access: Access,
}

/// Acts on one repository.
pub struct RepoClient {
    client: Client,
    repo: RepoName,
    /// Who writes the comments. An App does not say, and then every bot may have been it.
    login: Option<String>,
}

impl RepoClient {
    pub(crate) fn new(client: Client, repo: RepoName) -> Self {
        Self {
            client,
            repo,
            login: None,
        }
    }

    /// Acts with a ready-made token, like the one of a workflow. Only comments of the account that
    /// the token belongs to count as its own.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not accept the token.
    pub async fn with_token(
        base_url: impl Into<String>,
        token: SecretString,
        repo: RepoName,
    ) -> Result<Self, GitHubError> {
        #[derive(Deserialize)]
        struct Answer {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            viewer: Viewer,
        }
        #[derive(Deserialize)]
        struct Viewer {
            login: String,
        }
        let client = Client {
            api: Api::new(base_url)?,
            access: Access::Token(Arc::new(token)),
        };
        let mut client = Self::new(client, repo);
        // The other API only tells people who they are, and refuses the token of an App.
        let answer = client
            .query(
                "asking whose token this is",
                "query { viewer { login } }",
                &json!({}),
            )
            .await?;
        let Answer { data } = answer.json().await?;
        client.login = Some(data.viewer.login);
        Ok(client)
    }

    /// Whom the token belongs to, when it was given with [`Self::with_token`].
    #[must_use]
    pub fn login(&self) -> Option<&str> {
        self.login.as_deref()
    }

    pub(crate) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client.request(method, &self.full_path(path))
    }

    pub(crate) async fn send(
        &self,
        action: &'static str,
        request: RequestBuilder,
    ) -> Result<Response, GitHubError> {
        self.client.send(action, request).await
    }

    pub(crate) async fn list<T: DeserializeOwned>(
        &self,
        action: &'static str,
        path: &str,
    ) -> Result<Vec<T>, GitHubError> {
        self.client.list(action, &self.full_path(path)).await
    }

    /// For a list that GitHub itself ends after `most` entries.
    pub(crate) async fn list_up_to<T: DeserializeOwned>(
        &self,
        most: usize,
        action: &'static str,
        path: &str,
    ) -> Result<Vec<T>, GitHubError> {
        let path = self.full_path(path);
        self.client.list_up_to(most, action, &path).await
    }

    /// Asks the GraphQL API, which knows a few things that the other one does not.
    pub(crate) async fn query(
        &self,
        action: &'static str,
        query: &str,
        variables: &serde_json::Value,
    ) -> Result<Response, GitHubError> {
        let request = self.client.request(Method::POST, "/graphql");
        let request = request.json(&json!({"query": query, "variables": variables}));
        self.client.send(action, request).await
    }

    /// Ends the token of an App before its hour is over.
    pub async fn give_up_access(&self) -> Result<(), GitHubError> {
        let request = self.client.request(Method::DELETE, "/installation/token");
        self.client.send("ending the access token", request).await?;
        Ok(())
    }

    pub(crate) fn name(&self) -> &RepoName {
        &self.repo
    }

    fn full_path(&self, path: &str) -> String {
        format!("/repos/{}{path}", self.repo)
    }
}

impl Client {
    /// Follows GitHub to the new name of a repository, but never to another server.
    pub(crate) fn on_this_host(self) -> Result<Self, GitHubError> {
        let stay = Policy::custom(|attempt| {
            let is_here = attempt.previous().first().map(|first| first.origin())
                == Some(attempt.url().origin());
            if is_here && attempt.previous().len() <= MAX_REDIRECTS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        Ok(Self {
            api: Api::with_redirects(self.api.base_url, stay)?,
            ..self
        })
    }

    pub(crate) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.api.request(method, path)
    }

    pub(crate) async fn list<T: DeserializeOwned>(
        &self,
        action: &'static str,
        path: &str,
    ) -> Result<Vec<T>, GitHubError> {
        self.list_up_to(usize::MAX, action, path).await
    }

    async fn list_up_to<T: DeserializeOwned>(
        &self,
        most: usize,
        action: &'static str,
        path: &str,
    ) -> Result<Vec<T>, GitHubError> {
        let mut items = Vec::new();
        self.pages(action, path, &[], |mut page: Vec<T>| {
            let is_full = page.len() == PAGE_SIZE;
            items.append(&mut page);
            is_full && items.len() < most
        })
        .await?;
        Ok(items)
    }

    /// Reads page after page for as long as `take` asks for another. Fails when that never ends, so
    /// that nobody takes a part of a list for all of it.
    pub(crate) async fn pages<P: DeserializeOwned>(
        &self,
        action: &'static str,
        path: &str,
        query: &[(&str, &str)],
        mut take: impl FnMut(P) -> bool,
    ) -> Result<(), GitHubError> {
        for page in 1..=MAX_PAGES {
            let request = self
                .request(Method::GET, path)
                .query(query)
                .query(&[("per_page", PAGE_SIZE), ("page", page)]);
            let response = self.send(action, request).await?;
            let quota_wait = background_wait(response.headers());
            if !take(response.json().await?) {
                return Ok(());
            }
            if self.access.is_background()
                && let Some(wait) = quota_wait
            {
                return Err(GitHubError::RateLimited { wait });
            }
        }
        Err(GitHubError::TooLong { action })
    }

    /// Repeats a request only when that cannot carry it out twice.
    pub(crate) async fn send(
        &self,
        action: &'static str,
        request: RequestBuilder,
    ) -> Result<Response, GitHubError> {
        let request = request.build()?;
        let is_repeatable = request.method() != Method::POST;
        let mut tries = 1;
        loop {
            let error = match self.send_once(action, &request).await {
                Err(error) if tries < MAX_TRIES => error,
                result => return result,
            };
            let wait = match &error {
                GitHubError::RateLimited { wait } if *wait <= MAX_WAIT_IN_PLACE => *wait,
                GitHubError::Transport(_) | GitHubError::Rejected { .. }
                    if is_repeatable && error.is_transient() =>
                {
                    RETRY_DELAY * tries
                }
                _ => return Err(error),
            };
            tokio::time::sleep(wait).await;
            tries += 1;
        }
    }

    /// Replaces the access token when GitHub no longer accepts it.
    async fn send_once(
        &self,
        action: &'static str,
        request: &Request,
    ) -> Result<Response, GitHubError> {
        let token = self.access.token().await?;
        let mut response = self.execute(request, &token).await?;
        if response.status() == StatusCode::UNAUTHORIZED
            && let Some(token) = self.access.renew(&token).await?
        {
            response = self.execute(request, &token).await?;
        }
        accept(action, response).await
    }

    async fn execute(
        &self,
        request: &Request,
        token: &SecretString,
    ) -> Result<Response, reqwest::Error> {
        let request = request
            .try_clone()
            .expect("request bodies are kept in memory, not streamed");
        RequestBuilder::from_parts(self.api.http.clone(), request)
            .bearer_auth(token.expose_secret())
            .send()
            .await
    }
}

pub(crate) async fn accept(
    action: &'static str,
    response: Response,
) -> Result<Response, GitHubError> {
    #[derive(Deserialize)]
    struct Problem {
        message: String,
    }
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let limit = rate_limit_wait(status, response.headers());
    let message = response
        .json::<Problem>()
        .await
        .map_or_else(|_| "no details given".to_owned(), |problem| problem.message);
    // GitHub does not always send the headers with its secondary rate limit.
    let is_limit = status == StatusCode::FORBIDDEN && message.contains("rate limit");
    if let Some(wait) = limit.or(is_limit.then_some(DEFAULT_RATE_LIMIT_WAIT)) {
        let wait = wait.min(MAX_RATE_LIMIT_WAIT);
        return Err(GitHubError::RateLimited { wait });
    }
    Err(GitHubError::Rejected {
        action,
        status,
        message,
    })
}

/// Tells how long background work must pause, once only the share for reviews is left.
fn background_wait(headers: &HeaderMap) -> Option<Duration> {
    let limit = number(headers, "x-ratelimit-limit")?;
    let is_low = number(headers, "x-ratelimit-remaining")? <= limit / QUOTA_SHARE_FOR_REVIEWS;
    is_low.then(|| time_until_reset(headers).unwrap_or(DEFAULT_RATE_LIMIT_WAIT))
}

fn number(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.parse().ok()
}

fn time_until_reset(headers: &HeaderMap) -> Option<Duration> {
    let reset = Duration::from_secs(number(headers, "x-ratelimit-reset")?);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(reset.saturating_sub(now))
}

/// Reads the headers that tell a rate limit, sent as 403 or 429, from a real refusal.
fn rate_limit_wait(status: StatusCode, headers: &HeaderMap) -> Option<Duration> {
    if status != StatusCode::FORBIDDEN && status != StatusCode::TOO_MANY_REQUESTS {
        return None;
    }
    if let Some(seconds) = number(headers, "retry-after") {
        return Some(Duration::from_secs(seconds));
    }
    if number(headers, "x-ratelimit-remaining") == Some(0)
        && let Some(wait) = time_until_reset(headers)
    {
        return Some(wait);
    }
    (status == StatusCode::TOO_MANY_REQUESTS).then_some(DEFAULT_RATE_LIMIT_WAIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limits_are_told_apart_from_refusals() {
        let headers = |pairs: &[(&'static str, &'static str)]| -> HeaderMap {
            pairs
                .iter()
                .map(|(name, value)| {
                    let name = reqwest::header::HeaderName::from_static(name);
                    (name, reqwest::header::HeaderValue::from_static(value))
                })
                .collect()
        };
        let forbidden = StatusCode::FORBIDDEN;
        assert_eq!(rate_limit_wait(forbidden, &HeaderMap::new()), None);
        assert_eq!(
            rate_limit_wait(forbidden, &headers(&[("retry-after", "30")])),
            Some(Duration::from_secs(30))
        );
        let spent = headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1")]);
        assert_eq!(rate_limit_wait(forbidden, &spent), Some(Duration::ZERO));
        let absurd = headers(&[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "18446744073709551615"),
        ]);
        assert!(rate_limit_wait(forbidden, &absurd).is_some());
    }

    #[test]
    fn repo_names_cannot_escape_the_url_path() {
        assert_eq!(
            "acme/web.app"
                .parse::<RepoName>()
                .map(|repo| repo.to_string()),
            Ok("acme/web.app".to_owned())
        );
        for bad in ["acme", "acme/", "acme/../x", "acme/..", "acme/a?b", "/x"] {
            assert_eq!(bad.parse::<RepoName>(), Err(InvalidRepoName), "{bad}");
        }
    }
}

//! The GitHub App that this server acts as. It comes from the environment or is connected in the
//! panel, and can be replaced while the server runs.

mod address;
mod connect;
mod overview;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use knightsaber_github::{AppInfo, GitHubApp, GitHubError, InstallationId, RepoClient, RepoName};
use secrecy::SecretString;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::{Notify, OnceCell};

pub(crate) use address::{AddressCheck, AddressProblem, public_address};
pub(crate) use connect::{Arrival, NewCreation, OwnApp, OwnProblem};
pub(crate) use overview::{Account, Overview};

use crate::accounts::AllowedAccounts;
use crate::look::{Look, PublicUrl};
use crate::vault::{AppSecret, Vault};

/// Where GitHub sends events.
pub(crate) const WEBHOOK_PATH: &str = "/webhooks/github";
/// Takes over what another process of this server has saved.
const RELOAD_EVERY: Duration = Duration::from_secs(30);
/// The time of the last event is only shown to people, so most events need not write it.
const NOTE_EVENT_EVERY: time::Duration = time::Duration::seconds(10);

/// Where GitHub is. Both differ for GitHub Enterprise Server.
#[derive(Debug, Clone)]
pub struct GitHubUrls {
    api: String,
    /// An origin, because it also stands in a security header.
    web: String,
}

impl GitHubUrls {
    pub fn parse(api: &str, web: &str) -> Result<Self> {
        let url = reqwest::Url::parse(web.trim());
        let url = url.with_context(|| format!("GITHUB_WEB_URL: {web:?} is not an address"))?;
        ensure!(
            matches!(url.scheme(), "http" | "https") && url.path() == "/" && url.query().is_none(),
            "GITHUB_WEB_URL: {web:?} is not an address without a path, like https://github.com"
        );
        Ok(Self {
            api: api.trim().trim_end_matches('/').to_owned(),
            web: url.origin().ascii_serialization(),
        })
    }

    #[must_use]
    pub fn api(&self) -> &str {
        &self.api
    }

    pub(crate) fn web(&self) -> &str {
        &self.web
    }
}

/// The App that the environment names. It wins over one that was connected in the panel.
#[derive(Clone)]
pub struct EnvApp {
    pub app: Arc<GitHubApp>,
    pub webhook_secret: SecretString,
}

/// How GitHub calls an App, and to whom it belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    pub name: String,
    pub slug: String,
    pub owner: Option<String>,
    pub owned_by_organization: bool,
}

impl From<&AppInfo> for Identity {
    fn from(info: &AppInfo) -> Self {
        Self {
            name: info.name.clone(),
            slug: info.slug.clone(),
            owner: info.owner().map(str::to_owned),
            owned_by_organization: info.is_owned_by_organization(),
        }
    }
}

/// The App in use.
pub(crate) struct ConnectedApp {
    pub client: Arc<GitHubApp>,
    pub webhook_secret: SecretString,
    /// Unknown for an App from the environment until GitHub was asked.
    pub identity: Option<Identity>,
    /// Missing for an App from the environment.
    pub connected_at: Option<OffsetDateTime>,
    /// Whether it was not found on any repository yet.
    pub waits_for_install: bool,
}

impl ConnectedApp {
    pub fn is_from_env(&self) -> bool {
        self.connected_at.is_none()
    }
}

/// There is no App yet, or its keys cannot be read.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("no GitHub App is connected")]
pub(crate) struct NoApp;

/// What an App is known by when its saved keys cannot be used.
#[derive(Debug, Clone)]
pub(crate) struct Unreadable {
    pub client_id: String,
    pub name: String,
}

#[derive(Default, Clone)]
struct State {
    app: Option<Arc<ConnectedApp>>,
    unreadable: Option<Unreadable>,
    /// What was entered in the panel. It only counts for an App from there.
    address: Option<PublicUrl>,
    last_event: Option<OffsetDateTime>,
    is_finished: bool,
}

/// Hands out the App in use, and changes it.
#[derive(Clone)]
pub(crate) struct GitHubLink(Arc<Inner>);

struct Inner {
    pool: PgPool,
    vault: Option<Vault>,
    urls: GitHubUrls,
    env: Option<EnvApp>,
    /// From `PUBLIC_URL`, which wins over what was entered.
    env_address: Option<PublicUrl>,
    accounts: Arc<AllowedAccounts>,
    state: RwLock<State>,
    /// Held from the first look at the database until the state is replaced, so that an older look
    /// never wins over a newer one.
    reloading: tokio::sync::Mutex<()>,
    changed: Notify,
    /// The repositories that the panel saw last.
    announced: Mutex<HashSet<i64>>,
    last_answer: Mutex<overview::LastAnswer>,
    /// Held while GitHub is asked for an overview, so that it is asked once at a time.
    asking: tokio::sync::Mutex<()>,
    check: AddressCheck,
    /// How GitHub calls the App from the environment, once it was asked.
    env_slug: OnceCell<String>,
}

#[derive(sqlx::FromRow)]
struct AppRow {
    client_id: String,
    slug: String,
    name: String,
    owner: Option<String>,
    owned_by_organization: bool,
    private_key: Vec<u8>,
    webhook_secret: Vec<u8>,
    connected_at: OffsetDateTime,
    waits_for_install: bool,
}

#[derive(sqlx::FromRow)]
struct SetupRow {
    address: Option<String>,
    finished_at: Option<OffsetDateTime>,
    last_event_at: Option<OffsetDateTime>,
    last_event_app: Option<String>,
}

impl GitHubLink {
    pub async fn load(
        pool: PgPool,
        vault: Option<Vault>,
        urls: GitHubUrls,
        env: Option<EnvApp>,
        env_address: Option<PublicUrl>,
        accounts: Arc<AllowedAccounts>,
    ) -> Result<Self> {
        let link = Self(Arc::new(Inner {
            pool,
            vault,
            urls,
            env,
            env_address,
            accounts,
            state: RwLock::default(),
            reloading: tokio::sync::Mutex::default(),
            changed: Notify::new(),
            announced: Mutex::default(),
            last_answer: Mutex::default(),
            asking: tokio::sync::Mutex::default(),
            check: AddressCheck::new()?,
            env_slug: OnceCell::new(),
        }));
        link.reload().await?;
        if let Some(Unreadable { name, .. }) = link.unreadable() {
            tracing::error!(
                app = name,
                "the saved keys of the GitHub App cannot be read, because KNIGHTSABER_SECRET_KEY is \
                 missing or has changed"
            );
        }
        Ok(link)
    }

    /// Returns the name in the address of the App. Its comments are written by `slug[bot]`.
    pub async fn slug(&self) -> Result<String> {
        let app = self.app().ok_or(NoApp)?;
        if let Some(identity) = &app.identity {
            return Ok(identity.slug.clone());
        }
        let ask = async || Ok::<_, GitHubError>(app.client.info().await?.slug);
        Ok(self.0.env_slug.get_or_try_init(ask).await?.clone())
    }

    /// Reads what is saved. Reviews that are running keep the App they began with.
    pub async fn reload(&self) -> Result<()> {
        let inner = &self.0;
        let _turn = inner.reloading.lock().await;
        let setup: SetupRow = sqlx::query_as(
            "SELECT address, finished_at, last_event_at, last_event_app FROM server_setup",
        )
        .fetch_one(&inner.pool)
        .await?;
        let accounts = sqlx::query_scalar("SELECT name FROM allowed_accounts")
            .fetch_all(&inner.pool)
            .await?;
        let mut state = State {
            address: setup.address.as_deref().and_then(PublicUrl::saved),
            is_finished: setup.finished_at.is_some(),
            ..State::default()
        };
        if let Some(env) = &inner.env {
            state.app = Some(Arc::new(ConnectedApp {
                client: Arc::clone(&env.app),
                webhook_secret: env.webhook_secret.clone(),
                identity: None,
                connected_at: None,
                waits_for_install: false,
            }));
        } else if let Some(row) = self.saved_app().await? {
            match self.open(&row) {
                Some(app) => state.app = Some(Arc::new(app)),
                None => {
                    state.unreadable = Some(Unreadable {
                        client_id: row.client_id,
                        name: row.name,
                    });
                }
            }
        }
        let client_id = state.app.as_ref().map(|app| app.client.client_id());
        if client_id.is_some() && setup.last_event_app.as_deref() == client_id {
            state.last_event = setup.last_event_at;
        }
        inner.accounts.set_saved(accounts);
        let mut current = inner.state.write().unwrap_or_else(PoisonError::into_inner);
        let before = current.app.as_ref().map(|app| app.client.client_id());
        if before.is_some() && before == state.app.as_ref().map(|app| app.client.client_id()) {
            // An event can have arrived since the look at the database.
            state.last_event = state.last_event.max(current.last_event);
        }
        *current = state;
        Ok(())
    }

    /// Runs until it is dropped.
    pub async fn follow(&self) {
        loop {
            tokio::time::sleep(RELOAD_EVERY).await;
            if let Err(error) = self.reload().await {
                let error = format!("{error:#}");
                tracing::error!(error, "could not read which GitHub App is connected");
            }
        }
    }

    async fn saved_app(&self) -> sqlx::Result<Option<AppRow>> {
        sqlx::query_as(
            "SELECT client_id, slug, name, owner, owned_by_organization, private_key,
                    webhook_secret, connected_at, waits_for_install
             FROM github_app",
        )
        .fetch_optional(&self.0.pool)
        .await
    }

    fn open(&self, row: &AppRow) -> Option<ConnectedApp> {
        let vault = self.0.vault.as_ref()?;
        let open = |kind, sealed: &[u8]| vault.open_app(kind, &row.client_id, sealed).ok();
        let private_key = open(AppSecret::PrivateKey, &row.private_key)?;
        let webhook_secret = open(AppSecret::WebhookSecret, &row.webhook_secret)?;
        let known = self.app().filter(|app| {
            app.connected_at == Some(row.connected_at) && app.client.client_id() == row.client_id
        });
        let client = match known {
            // Keeps its access tokens.
            Some(app) => Arc::clone(&app.client),
            None => GitHubApp::new(self.0.urls.api(), &row.client_id, &private_key).ok()?,
        };
        Some(ConnectedApp {
            client,
            webhook_secret,
            identity: Some(Identity {
                name: row.name.clone(),
                slug: row.slug.clone(),
                owner: row.owner.clone(),
                owned_by_organization: row.owned_by_organization,
            }),
            connected_at: Some(row.connected_at),
            waits_for_install: row.waits_for_install,
        })
    }

    fn state(&self) -> State {
        let state = self.0.state.read();
        state.unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn app(&self) -> Option<Arc<ConnectedApp>> {
        self.state().app
    }

    pub fn client(&self) -> Result<Arc<GitHubApp>, NoApp> {
        let app = self.app().ok_or(NoApp)?;
        Ok(Arc::clone(&app.client))
    }

    /// The client for one repository of an installation.
    pub async fn repo(&self, installation: i64, name: RepoName) -> Result<RepoClient> {
        let app = self.client()?;
        Ok(app.repo(InstallationId(installation), name).await?)
    }

    /// Whether queued work can begin. A new App has to be found on the repositories first, because
    /// waiting work still names the installation of the old one.
    pub fn is_ready(&self) -> bool {
        self.app().is_some_and(|app| !app.waits_for_install)
    }

    pub fn unreadable(&self) -> Option<Unreadable> {
        self.state().unreadable
    }

    /// The client ID of the App that a new one would take the place of.
    pub fn saved_client_id(&self) -> Option<String> {
        let State {
            app, unreadable, ..
        } = self.state();
        let app = app.map(|app| app.client.client_id().to_owned());
        app.or_else(|| unreadable.map(|app| app.client_id))
    }

    pub fn is_from_env(&self) -> bool {
        self.0.env.is_some()
    }

    pub fn can_save(&self) -> bool {
        self.0.vault.is_some()
    }

    pub fn urls(&self) -> &GitHubUrls {
        &self.0.urls
    }

    pub fn accounts(&self) -> &AllowedAccounts {
        &self.0.accounts
    }

    pub fn check(&self) -> &AddressCheck {
        &self.0.check
    }

    pub fn last_event(&self) -> Option<OffsetDateTime> {
        self.state().last_event
    }

    /// Whether the first setup is over. A server with an App in the environment never has one.
    pub fn is_set_up(&self) -> bool {
        self.is_from_env() || self.state().is_finished
    }

    pub async fn finish_setup(&self) -> Result<()> {
        sqlx::query("UPDATE server_setup SET finished_at = COALESCE(finished_at, now())")
            .execute(&self.0.pool)
            .await?;
        self.reload().await
    }

    pub fn env_address(&self) -> Option<&PublicUrl> {
        self.0.env_address.as_ref()
    }

    /// Where GitHub reaches this server, as far as anyone has said.
    pub fn address(&self) -> Option<PublicUrl> {
        self.0.env_address.clone().or_else(|| self.state().address)
    }

    /// Whether GitHub reports nothing to this server, because nobody has given it an address. Only
    /// the search finds pull requests then. An App from the environment may have an address that
    /// is not known here.
    pub fn has_no_address(&self) -> bool {
        !self.is_from_env() && self.address().is_none() && self.last_event().is_none()
    }

    /// How comments look right now. An address from the panel only counts once GitHub has proven
    /// that it gets through, because comments with broken pictures stay on the pull requests.
    pub fn look(&self) -> Look {
        let entered = || {
            let state = self.state();
            let is_proven = self.0.env.is_none() && state.last_event.is_some();
            state.address.filter(|_| is_proven)
        };
        Look::from(self.0.env_address.clone().or_else(entered))
    }

    /// Notes that GitHub has reached this server with a valid signature.
    pub async fn note_event(&self, app: &ConnectedApp) {
        let now = OffsetDateTime::now_utc();
        {
            let mut state = self.0.state.write().unwrap_or_else(PoisonError::into_inner);
            let is_current = state
                .app
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&current.client, &app.client));
            let is_recent = state
                .last_event
                .is_some_and(|last| now - last < NOTE_EVENT_EVERY);
            if !is_current || is_recent {
                return;
            }
            state.last_event = Some(now);
        }
        let stored = sqlx::query("UPDATE server_setup SET last_event_at = $1, last_event_app = $2")
            .bind(now)
            .bind(app.client.client_id())
            .execute(&self.0.pool)
            .await;
        if let Err(error) = stored {
            tracing::warn!(%error, "could not note the time of an event");
        }
    }

    /// Resolves when there may be new pull requests to find.
    pub async fn wait_for_change(&self) {
        self.0.changed.notified().await;
    }

    pub fn look_for_changes(&self) {
        self.0.changed.notify_one();
    }

    /// Notes that the App was found on repositories, and that waiting work names them.
    pub async fn found_install(&self, app: &ConnectedApp) -> Result<()> {
        sqlx::query("UPDATE github_app SET waits_for_install = false WHERE client_id = $1")
            .bind(app.client.client_id())
            .execute(&self.0.pool)
            .await?;
        self.reload().await
    }

    pub async fn allow(&self, account: &str) -> Result<()> {
        connect::allow(&self.0.pool, account).await?;
        self.reload().await?;
        self.outdate_overview();
        self.look_for_changes();
        Ok(())
    }

    pub async fn stop_allowing(&self, account: &str) -> Result<()> {
        sqlx::query("DELETE FROM allowed_accounts WHERE name = $1")
            .bind(account.to_lowercase())
            .execute(&self.0.pool)
            .await?;
        self.reload().await?;
        self.outdate_overview();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_github_can_stand_in_a_header() {
        let web = |web| GitHubUrls::parse("https://api.github.com/", web).map(|urls| urls.web);
        assert_eq!(web("https://github.com/").unwrap(), "https://github.com");
        assert_eq!(web("http://127.0.0.1:9").unwrap(), "http://127.0.0.1:9");
        for bad in [
            "",
            "github.com",
            "https://github.com/x",
            "https://github.com/?a; script-src *",
            "data:text/html,x",
        ] {
            assert!(web(bad).is_err(), "{bad}");
        }
    }
}

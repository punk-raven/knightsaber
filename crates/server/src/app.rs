use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode, Version};
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::get;
use knightsaber_github::GitHubApp;
use knightsaber_llm::HttpClient;
use knightsaber_scan::{Osv, Programs, Registries};
use secrecy::{ExposeSecret, SecretString};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{Predicate, SizeAbove};

use crate::accounts::AllowedAccounts;
use crate::admin::{Stores, TrustedProxies};
use crate::answers::Answers;
use crate::catch_up::SearchLimits;
use crate::config::{Config, EnvAppValues};
use crate::dispatcher::{Dispatcher, Pulse};
use crate::github_app::{AddressCheck, EnvApp, GitHubLink, GitHubUrls};
use crate::knowledge::KnowledgeStore;
use crate::look::PublicUrl;
use crate::memory::Memories;
use crate::panics::without_message;
use crate::proofs::ProofStore;
use crate::providers::{EnvKeys, Providers, Refresher};
use crate::queue::Queue;
use crate::requests::Requests;
use crate::reviewer::Reviewer;
use crate::scans::Scanners;
use crate::settings::SettingsStore;
use crate::spending::Spending;
use crate::vault::Vault;
use crate::webhook::Webhook;
use crate::{MIGRATIONS, admin, art};

const DATABASE_WAIT: Duration = Duration::from_secs(5);
/// Lets the last answers go out without waiting for a client that never finishes its request.
const CONNECTION_GRACE: Duration = Duration::from_secs(1);
/// Smaller answers fit into one packet anyway.
const MIN_COMPRESSED_BYTES: u16 = 1024;
/// Half the work of the usual 6 for files that are hardly larger.
const GZIP_LEVEL: CompressionLevel = CompressionLevel::Precise(4);

/// The parts of the server that share a database.
pub struct App {
    pub pool: PgPool,
    /// The App from the environment. Without one, it is connected in the panel.
    pub env_app: Option<EnvApp>,
    pub github_urls: GitHubUrls,
    /// Providers whose keys are in the environment.
    pub env_keys: EnvKeys,
    /// Encrypts the keys that are saved in the panel, and the GitHub App. Without it, none can be
    /// saved.
    pub vault: Option<Vault>,
    /// Knows the security holes of packages.
    pub osv: Osv,
    /// Know which packages exist.
    pub registries: Registries,
    /// Checks code and setup files, as far as they are installed.
    pub programs: Programs,
    /// Where the list of prices is.
    pub catalog_url: Option<String>,
    pub admin_password: SecretString,
    /// Who may say in a header which address is calling.
    pub trusted_proxies: TrustedProxies,
    /// Where GitHub loads the pictures for comments. Without it, they come from the public
    /// repository of this project.
    pub public_url: Option<PublicUrl>,
    pub parallel_reviews: usize,
    pub review_retention_days: u32,
    pub accounts: AllowedAccounts,
    /// Whether pull requests of bots are reviewed without being asked.
    pub review_bots: bool,
    /// How many open pull requests the first search of an account may review.
    pub first_start_reviews: usize,
}

impl App {
    /// Builds the HTTP routes and the review loop, which share one queue.
    pub async fn split(self) -> Result<(Router, Dispatcher)> {
        let queue = Queue::new(self.pool.clone());
        let settings = SettingsStore::new(self.pool.clone());
        let spending = Spending::new(self.pool.clone());
        let requests = Requests::new(self.pool.clone());
        let knowledge = KnowledgeStore::new(self.pool.clone());
        let memories = Memories::new(self.pool.clone());
        let proofs = ProofStore::new(self.pool.clone());
        let answers = Answers::new(self.pool.clone());
        let accounts = Arc::new(self.accounts);
        let http = HttpClient::new()?;
        let github = GitHubLink::load(
            self.pool.clone(),
            self.vault.clone(),
            self.github_urls,
            self.env_app,
            self.public_url,
            Arc::clone(&accounts),
        )
        .await?;
        let providers = Providers::new(self.pool.clone(), http.clone(), self.env_keys, self.vault);
        providers.take_over(&settings.load().await?).await?;
        let reviewer = Arc::new(Reviewer {
            pool: self.pool.clone(),
            queue: queue.clone(),
            settings: settings.clone(),
            providers: providers.clone(),
            github: github.clone(),
            http,
            interrupt: CancellationToken::new(),
            spending: spending.clone(),
            accounts: Arc::clone(&accounts),
            review_bots: self.review_bots,
            knowledge: knowledge.clone(),
            memories: memories.clone(),
            scanners: Scanners::new(self.pool.clone(), self.osv, self.registries, self.programs),
            memory: Reviewer::shared_memory(),
        });
        let dispatcher = Dispatcher::new(
            Arc::clone(&reviewer),
            requests.clone(),
            proofs.clone(),
            answers.clone(),
            SearchLimits {
                retention_days: self.review_retention_days,
                first_start_reviews: self.first_start_reviews,
            },
            self.parallel_reviews,
            Refresher {
                providers: providers.clone(),
                catalog_url: self.catalog_url,
            },
        );
        let router = Router::new()
            .route(
                "/health",
                get(health).with_state((
                    self.pool.clone(),
                    dispatcher.pulse(),
                    github.check().clone(),
                )),
            )
            .merge(
                Webhook::new(
                    github.clone(),
                    queue.clone(),
                    settings.clone(),
                    requests,
                    proofs.clone(),
                    answers.clone(),
                    memories,
                )
                .router(),
            )
            .merge(art::router())
            .merge(admin::router(
                self.pool,
                Stores {
                    github,
                    queue,
                    settings,
                    spending,
                    knowledge,
                    providers,
                    proofs,
                    answers,
                    reviewer,
                },
                &self.admin_password,
                self.trusted_proxies,
            ))
            .layer(map_response(keep_out_of_searches))
            .layer(
                CompressionLayer::new()
                    .quality(GZIP_LEVEL)
                    .compress_when(SizeAbove::new(MIN_COMPRESSED_BYTES).and(is_text)),
            );
        Ok((router, dispatcher))
    }
}

/// No page or picture of this server belongs into a search engine.
async fn keep_out_of_searches(mut response: Response) -> Response {
    let name = HeaderName::from_static("x-robots-tag");
    let value = HeaderValue::from_static("noindex, nofollow");
    response.headers_mut().insert(name, value);
    response
}

/// Pictures, fonts and recordings are compressed already, and a browser asks for parts of a
/// recording.
fn is_text(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    let kind = headers.get(CONTENT_TYPE);
    let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    [
        "text/html",
        "text/css",
        "text/javascript",
        "application/json",
    ]
    .iter()
    .any(|text| kind.starts_with(text))
}

/// Reports a server that takes webhooks but no longer reviews anything as unhealthy too.
async fn health(
    State((pool, pulse, check)): State<(PgPool, Pulse, AddressCheck)>,
    RawQuery(query): RawQuery,
) -> StatusCode {
    if let Some(value) = query
        .as_deref()
        .and_then(|query| query.strip_prefix("check="))
    {
        check.arrived(value);
    }
    if !pulse.is_beating() {
        tracing::error!("the review loop has stopped");
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match sqlx::query("SELECT 1").execute(&pool).await {
        Ok(_) => StatusCode::OK,
        Err(error) => {
            tracing::error!(%error, "the database does not answer");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

/// Runs the server until it is asked to stop.
pub async fn run(config: Config) -> Result<()> {
    config.check()?;
    let github_app = config.github_app()?;
    let github_urls = GitHubUrls::parse(&config.github_api_url, &config.github_web_url)?;
    let accounts = if github_app.is_none() && config.allowed_accounts.trim().is_empty() {
        // The panel allows them.
        AllowedAccounts::default()
    } else {
        AllowedAccounts::parse(&config.allowed_accounts)?
    };
    let trusted_proxies = TrustedProxies::parse(&config.trusted_proxies)?;
    let public_url = PublicUrl::parse(&config.public_url)?;
    let env_keys = EnvKeys::read(|name| std::env::var(name).ok())?;
    let vault = config.vault()?;
    let catalog_url = Some(config.price_catalog_url).filter(|url| !url.trim().is_empty());
    let pool = PgPoolOptions::new()
        .max_connections(config.database_connections)
        .acquire_timeout(DATABASE_WAIT)
        .connect(config.database_url.expose_secret())
        .await
        .context("could not connect to the database")?;
    MIGRATIONS
        .run(&pool)
        .await
        .context("could not update the database tables")?;

    let env_app = match github_app {
        Some(values) => Some(read_app(values, github_urls.api()).await?),
        None => None,
    };
    let app = App {
        pool,
        env_app,
        github_urls,
        env_keys,
        vault,
        osv: Osv::new()?,
        registries: Registries::new()?,
        programs: Programs::new(config.opengrep_path, config.trivy_path),
        catalog_url,
        admin_password: config.admin_password,
        trusted_proxies,
        public_url,
        parallel_reviews: config.parallel_reviews.get(),
        review_retention_days: config.review_retention_days,
        accounts,
        review_bots: config.review_bots,
        first_start_reviews: config.first_start_reviews,
    };
    let (router, dispatcher) = app.split().await?;

    let listener = TcpListener::bind(config.listen_addr)
        .await
        .with_context(|| format!("could not listen on {}", config.listen_addr))?;
    tracing::info!(address = %listener.local_addr()?, "listening");
    let stop = CancellationToken::new();
    let mut reviews = tokio::spawn(dispatcher.run(stop.clone()));
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(listener, service)
        .with_graceful_shutdown(stop.clone().cancelled_owned())
        .into_future();
    let mut server = tokio::spawn(server);
    tokio::select! {
        () = stop_signal() => {}
        ended = &mut server => {
            ended.map_err(|error| without_message(&error))?.context("the web server stopped")?;
        }
        ended = &mut reviews => {
            ended.map_err(|error| without_message(&error))?;
            bail!("the review loop stopped");
        }
    }
    stop.cancel();
    reviews.await.map_err(|error| without_message(&error))?;
    if let Ok(ended) = tokio::time::timeout(CONNECTION_GRACE, server).await {
        ended.map_err(|error| without_message(&error))??;
    }
    Ok(())
}

async fn read_app(values: EnvAppValues, api_url: &str) -> Result<EnvApp> {
    let path = &values.private_key_path;
    let private_key = tokio::fs::read_to_string(path).await.with_context(|| {
        let path = path.display();
        format!("could not read the GitHub App private key at GITHUB_PRIVATE_KEY_PATH ({path})")
    })?;
    Ok(EnvApp {
        app: GitHubApp::new(api_url, values.client_id, &private_key.into())?,
        webhook_secret: values.webhook_secret,
    })
}

async fn stop_signal() {
    let stopped = match signal(SignalKind::terminate()) {
        Ok(mut terminate) => tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        },
        Err(error) => Err(error),
    };
    if let Err(error) = stopped {
        tracing::error!(%error, "cannot listen for stop signals");
    }
}

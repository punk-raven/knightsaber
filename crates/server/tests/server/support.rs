use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use aws_lc_rs::rand;
use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, Response};
use hmac::{Hmac, KeyInit, Mac};
use knightsaber_github::GitHubApp;
use knightsaber_github::test_util::private_key;
use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_scan::{Osv, Programs, Registries};
use knightsaber_server::{
    AllowedAccounts, App, EnvApp, EnvKeys, GitHubUrls, Limits, Mode, ModelChoice, Settings,
    SettingsStore, StepModels, TrustedProxies, Vault,
};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use tokio_util::sync::{CancellationToken, DropGuard};
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, body_string_contains, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Has spaces, which a form sends in another way.
pub static PASSWORD: LazyLock<String> = LazyLock::new(|| format!("a {} b", made_up()));
/// Encrypts the keys that are saved in a test.
pub static SECRET_KEY: LazyLock<String> = LazyLock::new(made_up);
pub static WEBHOOK_SECRET: LazyLock<String> = LazyLock::new(made_up);
/// Every request in a test comes from here, which is a trusted proxy.
const PROXY: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 9);

/// A key that is another one in every run, like a real one.
pub fn made_up() -> String {
    let mut bytes = [0_u8; 32];
    rand::fill(&mut bytes).unwrap();
    hex::encode(bytes)
}

/// A running server whose GitHub and model gateway are both the same local stand-in.
pub struct TestServer {
    pub outside: MockServer,
    pub pool: PgPool,
    pub router: Router,
    next_priority: AtomicU8,
    _stop: DropGuard,
}

pub fn models(provider: GatewayKind, model: &str) -> StepModels {
    let choice = ModelChoice::new(provider, model).unwrap();
    StepModels::try_from((choice, None)).unwrap()
}

pub async fn save_settings(pool: &PgPool, mode: Mode) {
    let mut settings = Settings::default();
    settings.mode = mode;
    settings.limits = Limits::new(10_000.0, 100.0).unwrap();
    settings.reading_usd = 100.0;
    let share = [
        (CallStep::Find, "reviewer"),
        (CallStep::Verify, "verifier"),
        (CallStep::Summarize, "summarizer"),
    ];
    for (step, model) in share {
        settings.share_models(step, models(GatewayKind::MeshApi, model));
    }
    SettingsStore::new(pool.clone())
        .save(&settings)
        .await
        .unwrap();
}

/// Changes the stored settings.
pub async fn change(pool: &PgPool, change: impl FnOnce(&mut Settings)) {
    let store = SettingsStore::new(pool.clone());
    let mut settings = store.load().await.unwrap();
    change(&mut settings);
    store.save(&settings).await.unwrap();
}

/// Starts the server against a stand-in for GitHub and the gateway, until the guard is dropped.
pub async fn serve(pool: PgPool, mode: Mode, outside: &str) -> (Router, DropGuard) {
    serve_with(pool, mode, outside, |_| {}).await
}

/// Like [`serve`], after a change to what the environment would set.
pub async fn serve_with(
    pool: PgPool,
    mode: Mode,
    outside: &str,
    change: impl FnOnce(&mut App),
) -> (Router, DropGuard) {
    save_settings(&pool, mode).await;
    serve_saved(pool, outside, change).await
}

/// Like [`serve_with`], with the settings that are stored already.
pub async fn serve_saved(
    pool: PgPool,
    outside: &str,
    change: impl FnOnce(&mut App),
) -> (Router, DropGuard) {
    let mut app = App {
        pool: pool.clone(),
        env_app: Some(EnvApp {
            app: GitHubApp::new(outside, "client", &private_key().unwrap()).unwrap(),
            webhook_secret: WEBHOOK_SECRET.as_str().into(),
        }),
        github_urls: GitHubUrls::parse(outside, "https://github.com").unwrap(),
        env_keys: EnvKeys::default().with(GatewayKind::MeshApi, "key", Some(outside)),
        vault: Some(Vault::new(&SECRET_KEY.as_str().into()).unwrap()),
        // Nobody listens there, so no test can ask the real one by mistake.
        osv: Osv::at("http://127.0.0.1:9").unwrap(),
        registries: Registries::at(
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .unwrap(),
        programs: Programs::new("/nowhere/opengrep", "/nowhere/trivy"),
        catalog_url: None,
        admin_password: PASSWORD.as_str().into(),
        trusted_proxies: TrustedProxies::parse("10.0.0.0/8").unwrap(),
        public_url: None,
        parallel_reviews: 4,
        review_retention_days: 180,
        accounts: AllowedAccounts::parse("Acme").unwrap(),
        review_bots: false,
        first_start_reviews: 5,
    };
    change(&mut app);
    let (router, dispatcher) = app.split().await.unwrap();
    let stop = CancellationToken::new();
    tokio::spawn(dispatcher.run(stop.clone()));
    let router = router.layer(MockConnectInfo(PROXY));
    (router, stop.drop_guard())
}

impl TestServer {
    pub async fn start(pool: PgPool, mode: Mode) -> Self {
        let outside = MockServer::start().await;
        let (router, stop) = serve(pool.clone(), mode, &outside.uri()).await;
        let server = Self {
            outside,
            pool,
            router,
            next_priority: AtomicU8::new(200),
            _stop: stop,
        };
        server.accept_writes().await;
        server
    }

    pub async fn send(&self, request: Request<Body>) -> Response<Body> {
        self.router.clone().oneshot(request).await.unwrap()
    }

    pub async fn push(&self, head_sha: &str) -> Response<Body> {
        self.send(webhook(&opened(head_sha), &WEBHOOK_SECRET)).await
    }

    /// Waits until the review of a commit has ended and returns its status.
    pub async fn outcome(&self, head_sha: &str) -> String {
        outcome(&self.pool, head_sha).await
    }

    /// Replaces what GitHub reports about pull request 7.
    pub async fn pull_request(&self, head_sha: &str, files: &[(&str, &str, &str)]) {
        let listed: Vec<Value> = files
            .iter()
            .map(|(name, sha, line)| {
                json!({"filename": name, "status": "added", "sha": sha, "changes": 1,
                       "patch": format!("@@ -0,0 +1 @@\n+{line}")})
            })
            .collect();
        self.answer(
            "GET",
            "/repos/acme/web/pulls/7",
            json!({
                "title": "Add totals", "body": null, "state": "open", "draft": false,
                "changed_files": files.len(), "head": {"sha": head_sha, "ref": "totals"},
                "base": {"ref": "main", "sha": "base"},
                "user": {"login": "dev", "type": "User"}, "author_association": "MEMBER",
            }),
        )
        .await;
        self.answer("GET", "/repos/acme/web/pulls/7/files", json!(listed))
            .await;
        for (_, sha, line) in files {
            Mock::given(method("GET"))
                .and(path(format!("/repos/acme/web/git/blobs/{sha}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(format!("{line}\n")))
                .mount(&self.outside)
                .await;
        }
    }

    /// Lets reviews end right after the first request to GitHub.
    pub async fn any_closed_pull_request(&self) {
        Mock::given(method("GET"))
            .and(path_regex("/pulls/[0-9]+$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "title": "", "body": null, "state": "closed", "draft": false,
                "changed_files": 0, "head": {"sha": "", "ref": ""}, "base": {"ref": "main"},
            })))
            .mount(&self.outside)
            .await;
    }

    pub async fn model_answers(&self, model: &str, content: Value) {
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(body_partial_json(json!({"model": model})))
            .respond_with(completion(&content))
            .with_priority(self.next_priority())
            .mount(&self.outside)
            .await;
    }

    /// Bodies of the requests sent to GitHub or the gateway.
    pub async fn sent(&self, verb: &str, url: &str) -> Vec<Value> {
        self.outside
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == verb && request.url.path() == url)
            .map(|request| request.body_json().unwrap())
            .collect()
    }

    pub async fn answer(&self, verb: &str, url: &str, body: Value) {
        Mock::given(method(verb))
            .and(path(url))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .with_priority(self.next_priority())
            .mount(&self.outside)
            .await;
    }

    /// Makes every new answer win over the earlier ones.
    fn next_priority(&self) -> u8 {
        self.next_priority.fetch_sub(1, Ordering::Relaxed)
    }

    async fn accept_writes(&self) {
        Mock::given(body_partial_json(json!({"model": "verifier"})))
            .respond_with(completion(&json!({"verdicts": []})))
            .with_priority(1)
            .mount(&self.outside)
            .await;
        let mut triage_again = triage(&["comment"; 20]);
        triage_again["compared"] = json!([]);
        Mock::given(body_string_contains("because_of_change"))
            .respond_with(completion(&triage_again))
            .with_priority(1)
            .mount(&self.outside)
            .await;
        Mock::given(body_string_contains("ranking"))
            .respond_with(completion(&triage(&["comment"; 20])))
            .with_priority(1)
            .mount(&self.outside)
            .await;
        for (verb, pattern, body) in [
            ("POST", "/access_tokens$", json!({"token": "t"})),
            ("POST", "^/repos/acme/web/", json!({"id": 1})),
            ("PATCH", "^/repos/acme/web/", json!({"id": 1})),
            (
                "GET",
                "/(pulls/7/comments|pulls/7/reviews|issues/7/comments)$",
                json!([]),
            ),
        ] {
            Mock::given(method(verb))
                .and(path_regex(pattern))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .with_priority(u8::MAX)
                .mount(&self.outside)
                .await;
        }
    }
}

/// How long a test waits for something that has to happen. It goes on as soon as that is so, and a
/// busy machine can need many times as long as an idle one.
pub const PATIENCE: Duration = Duration::from_secs(300);

/// The status of the review of a commit, once it has ended.
pub async fn status(pool: &PgPool, head_sha: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT status::text FROM reviews WHERE head_sha = $1 AND finished_at IS NOT NULL",
    )
    .bind(head_sha)
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// Waits until the review of a commit has ended and returns its status.
pub async fn outcome(pool: &PgPool, head_sha: &str) -> String {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if let Some(status) = status(pool, head_sha).await {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the review of {head_sha} did not end");
}

/// Puts the first findings into these tiers, in this order of importance.
pub fn triage(tiers: &[&str]) -> Value {
    let numbers: Vec<usize> = (1..=tiers.len()).collect();
    let decisions = numbers.iter().zip(tiers).map(|(number, tier)| {
        json!({"finding": number, "reason": "", "same_cause_as": null, "tier": tier})
    });
    json!({"decisions": decisions.collect::<Value>(), "ranking": numbers})
}

pub fn completion(content: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5},
    }))
}

pub fn opened(head_sha: &str) -> Value {
    json!({
        "action": "opened", "number": 7, "installation": {"id": 5},
        "repository": {"id": 9, "full_name": "acme/web"},
        "pull_request": {"draft": false, "head": {"sha": head_sha}, "base": {"ref": "main"}},
    })
}

pub fn signature(body: &[u8], secret: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

pub fn webhook(event: &Value, secret: &str) -> Request<Body> {
    signed("pull_request", event.to_string().into(), secret)
}

pub fn signed(event: &str, body: Vec<u8>, secret: &str) -> Request<Body> {
    Request::post("/webhooks/github")
        .header("x-github-event", event)
        .header("x-hub-signature-256", signature(&body, secret))
        .body(Body::from(body))
        .unwrap()
}

pub fn finding(file: &str, evidence: &str) -> Value {
    json!({
        "path": file, "start_line": 1, "end_line": 1, "severity": "must_fix",
        "category": "functional_correctness", "title": "Wrong total", "explanation": "Drops tax.",
        "example": "A cart of $10 costs $10.",
        "evidence": evidence, "replacement": "fixed",
    })
}

/// What the model answers when asked to look for problems, without rules of the team.
pub fn found(findings: Value) -> Value {
    json!({"findings": findings, "missing_tests": []})
}

pub fn summary() -> Value {
    json!({
        "overview": "Adds totals.", "change_type": "feature", "focus": [],
        "walkthrough": [{"label": "Totals", "files": ["a.py", "made_up.py"], "summary": "New."}],
    })
}

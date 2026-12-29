//! From a server that knows no GitHub App to one that reviews, all through the panel.

use std::sync::LazyLock;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE,
};
use axum::http::{Method, Request, Response, StatusCode};
use knightsaber_github::test_util::private_key;
use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_server::{AllowedAccounts, App, EnvKeys, Mode, PublicUrl, SettingsStore, Vault};
use secrecy::ExposeSecret;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;

use crate::admin::{form, open_page, page_at, sign_in, text};
use crate::fake::{Fake, OtherAccount, Trouble, app, file, findings};
use crate::faults::{hours_ago, wait_until};
use crate::providers::{Panel, encoded};
use crate::support::{WEBHOOK_SECRET, made_up, opened, outcome, serve_with, signed, webhook};

const ADDRESS: &str = "https://reviews.example.com";
static NEW_SECRET: LazyLock<String> = LazyLock::new(made_up);
/// The page about the repositories asks GitHub again after this time.
const OUTDATED: Duration = Duration::from_millis(3_200);

struct Setup {
    fake: Fake,
    pool: PgPool,
    router: Router,
    cookie: String,
    _stop: DropGuard,
}

pub fn without_app(app: &mut App) {
    app.env_app = None;
    app.accounts = AllowedAccounts::default();
}

/// An App as GitHub tells it once, with its secrets.
fn created(client_id: &str, name: &str) -> Value {
    let mut created = app(client_id, name);
    created["pem"] = json!(private_key().unwrap().expose_secret());
    created["webhook_secret"] = json!(NEW_SECRET.as_str());
    created["client_secret"] = json!("never needed");
    created
}

fn installed(id: i64, account: &str) -> Request<Body> {
    let event = json!({
        "action": "created", "installation": {"id": id, "account": {"login": account}},
    });
    signed("installation", event.to_string().into(), &NEW_SECRET)
}

fn location(response: &Response<Body>) -> &str {
    response.headers()[LOCATION].to_str().unwrap()
}

fn policy(response: &Response<Body>) -> &str {
    response.headers()[CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
}

/// What the page before GitHub sends there.
fn manifest(html: &str) -> Value {
    let field = "name=\"manifest\" value=\"";
    let start = html.find(field).expect("the manifest is in the page") + field.len();
    let manifest = html[start..].split('"').next().unwrap();
    let manifest = manifest.replace("&quot;", "\"").replace("&#34;", "\"");
    serde_json::from_str(&manifest).unwrap()
}

fn state_in(html: &str) -> String {
    let start = html.find("?state=").expect("the form leads to GitHub") + 7;
    html[start..start + 64].to_owned()
}

impl Setup {
    async fn start(pool: PgPool) -> Self {
        Self::start_with(pool, |_| {}).await
    }

    async fn start_with(pool: PgPool, change: impl FnOnce(&mut App)) -> Self {
        let fake = Fake::start().await;
        let (router, stop) = serve_with(pool.clone(), Mode::Silent, &fake.url, |app| {
            without_app(app);
            change(app);
        })
        .await;
        let cookie = sign_in(&router).await;
        Self {
            fake,
            pool,
            router,
            cookie,
            _stop: stop,
        }
    }

    async fn send(&self, request: Request<Body>) -> Response<Body> {
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, url: &str) -> Response<Body> {
        self.send(page_at(url, &self.cookie)).await
    }

    async fn page(&self, url: &str) -> String {
        open_page(&self.router, &self.cookie, url).await
    }

    async fn post(&self, url: &str, body: &str) -> Response<Body> {
        self.send(form(url, &self.cookie, "same-origin", body))
            .await
    }

    /// Goes as far as GitHub's page, and returns the state that GitHub would send back.
    async fn begin(&self, replaces: &str) -> String {
        let body = format!(
            "owner=organization&organization=acme&address={ADDRESS}&checked={ADDRESS}\
             &replaces={replaces}"
        );
        let html = text(self.post("/setup/github", &body).await).await;
        state_in(&html)
    }

    /// The same without an address, in a browser on the machine of the server.
    async fn begin_without_address(&self, replaces: &str) -> String {
        let body = format!("owner=me&address=+&checked=&replaces={replaces}");
        let mut request = form("/setup/github", &self.cookie, "same-origin", &body);
        let origin = "http://localhost:8080".parse().unwrap();
        request.headers_mut().insert(ORIGIN, origin);
        let response = self.send(request).await;
        assert_eq!(response.status(), StatusCode::OK);
        text(response).await
    }

    async fn saved_address(&self) -> Option<String> {
        sqlx::query_scalar("SELECT address FROM server_setup")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn arrive(&self, code: &str, state: &str) -> Response<Body> {
        let url = format!("/setup/github/created?code={code}&state={state}");
        self.get(&url).await
    }

    async fn connect(&self, code: &str, client_id: &str, name: &str, replaces: &str) {
        let new = created(client_id, name);
        {
            let mut world = self.fake.world();
            world.new_apps.insert(code.to_owned(), new);
            world.app = app(client_id, name);
        }
        let state = self.begin(replaces).await;
        let response = self.arrive(code, &state).await;
        assert_eq!(location(&response), "/setup/repositories");
    }

    fn install(&self) {
        self.fake.world().installed_at = Some("2026-01-01T00:00:00Z".to_owned());
    }

    async fn saved_app(&self) -> Option<String> {
        sqlx::query_scalar("SELECT client_id FROM github_app")
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }

    async fn waits_for_install(&self) -> bool {
        sqlx::query_scalar("SELECT waits_for_install FROM github_app")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn own_app(&self, client_id: &str, key: &str, secret: &str) -> Response<Body> {
        let replaces = self.saved_app().await.unwrap_or_default();
        let fields = [
            ("client_id", client_id),
            ("replaces", &replaces),
            ("webhook_secret", secret),
            ("private_key", key),
        ];
        let parts = fields.map(|(name, value)| {
            format!("--line\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
        });
        let request = Request::post("/setup/github/own")
            .header(CONTENT_TYPE, "multipart/form-data; boundary=line")
            .header(COOKIE, &self.cookie)
            .header("sec-fetch-site", "same-origin")
            .body(Body::from(parts.concat() + "--line--\r\n"))
            .unwrap();
        self.send(request).await
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_server_without_an_app_gets_one_and_reviews_without_a_restart(pool: PgPool) {
    let setup = Setup::start(pool.clone()).await;
    let event = || webhook(&opened("aaa"), &NEW_SECRET);
    assert_eq!(setup.send(event()).await.status(), StatusCode::UNAUTHORIZED);
    let empty = webhook(&opened("aaa"), &NEW_SECRET[..0]);
    assert_eq!(setup.send(empty).await.status(), StatusCode::UNAUTHORIZED);
    let health = setup.get("/health").await.status();
    assert!(health.is_success(), "{health}");
    assert_eq!(location(&setup.get("/").await), "/setup");
    assert_eq!(location(&setup.get("/setup").await), "/setup/github");
    let html = setup.page("/setup/start").await;
    assert!(html.contains("<span aria-hidden=\"true\">USD</span>"));
    // Every step opens at any time.
    for (page, title) in [
        ("/setup/github", "Connect GitHub"),
        ("/setup/repositories", "The GitHub App comes first"),
        ("/setup/provider", "Add an AI provider"),
        ("/setup/start", "Almost ready"),
        ("/settings/github", "No GitHub App is connected yet"),
    ] {
        assert!(setup.page(page).await.contains(title), "{page}");
    }

    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("Install on GitHub") && html.contains("/apps/knightsaber-acme/"));
    assert!(html.contains("Give the App its logo") && html.contains("data-copy=\"#fbe806\""));
    let html = setup.page("/setup/github").await;
    assert!(html.contains("knightsaber-acme") && html.contains(ADDRESS));
    // GitHub takes the picture only from a person.
    assert!(html.contains("https://github.com/organizations/Acme/settings/apps/knightsaber-acme"));
    let start = html.find("/assets/brand/icon-512x512.png").unwrap();
    let picture = html[start..].split('"').next().unwrap();
    let picture = setup.send(page_at(picture, "")).await;
    assert_eq!(picture.status(), StatusCode::OK);
    assert_eq!(picture.headers()[CONTENT_TYPE], "image/png");

    {
        let mut world = setup.fake.world();
        world.open(7, "aaa", vec![file("a.py", "wrong()")]);
        world.findings = findings(&[("a.py", "wrong()")]);
    }
    setup.install();
    // Only the secret of this App counts.
    let foreign = setup.send(webhook(&opened("aaa"), &WEBHOOK_SECRET)).await;
    assert_eq!(foreign.status(), StatusCode::UNAUTHORIZED);
    let answer = setup.send(installed(5, "acme")).await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    assert_eq!(setup.send(event()).await.status(), StatusCode::ACCEPTED);
    assert_eq!(outcome(&pool, "aaa").await, "saved");
    tokio::time::sleep(OUTDATED).await;
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("acme/web") && html.contains("First event from GitHub received"));

    let done = setup.post("/setup/start", "mode=live&daily_usd=20").await;
    assert_eq!(location(&done), "/");
    assert_eq!(setup.get("/").await.status(), StatusCode::OK);
    let settings = SettingsStore::new(pool.clone()).load().await.unwrap();
    assert_eq!(settings.mode, Mode::Live);
    let limits = serde_json::to_value(settings.limits).unwrap();
    assert_eq!(limits[0], 20.0);

    // Nothing of it is lost when the server starts again.
    let Setup { fake, cookie, .. } = setup;
    let (router, _stop) = serve_with(pool, Mode::Silent, &fake.url, without_app).await;
    let send = async |request| router.clone().oneshot(request).await.unwrap();
    assert_eq!(send(page_at("/", &cookie)).await.status(), StatusCode::OK);
    let html = text(send(page_at("/settings/github", &cookie)).await).await;
    assert!(html.contains("knightsaber-acme") && html.contains("1 repository"));
    assert_eq!(send(event()).await.status(), StatusCode::ACCEPTED);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_form_for_github_asks_for_what_a_review_needs_and_nothing_else(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let name = "a-very-long-organization-name-here";
    let body =
        format!("owner=organization&organization={name}&address={ADDRESS}&checked={ADDRESS}");
    let mut request = form("/setup/github", &setup.cookie, "same-origin", &body);
    let origin = "http://localhost:9".parse().unwrap();
    request.headers_mut().insert(ORIGIN, origin);
    let response = setup.send(request).await;
    let opened = policy(&response);
    assert!(opened.contains("form-action 'self' https://github.com;"));
    assert!(opened.contains("default-src 'none'"));
    let html = text(response).await;
    let target = format!("https://github.com/organizations/{name}/settings/apps/new?state=");
    assert!(html.contains(&target));

    let manifest = manifest(&html);
    assert_eq!(manifest["name"], "knightsaber-a-very-long-organizati");
    assert_eq!(manifest["public"], false);
    assert_eq!(
        manifest["redirect_url"],
        "http://localhost:9/setup/github/created"
    );
    // The panel can be open at another address than the one for GitHub.
    assert_eq!(
        manifest["setup_url"],
        "http://localhost:9/setup/repositories"
    );
    let hook = &manifest["hook_attributes"]["url"];
    assert_eq!(*hook, format!("{ADDRESS}/webhooks/github"));
    let events = json!([
        "pull_request",
        "issue_comment",
        "pull_request_review_comment"
    ]);
    assert_eq!(manifest["default_events"], events);
    assert_eq!(
        manifest["default_permissions"],
        json!({"actions": "write", "checks": "write", "contents": "read", "issues": "write",
               "metadata": "read", "pull_requests": "write"}),
        "nobody ticked the box for the files of proofs"
    );
    // The page has the box ticked, and remembers when somebody unticks it.
    let page = setup.page("/setup/github").await;
    assert!(is_ticked(&page) && page.contains("Contents and Workflows: read and write"));
    assert!(page.contains("whoever takes over this server could change code"));
    let unreachable = "owner=me&address=https://reviews.nowhere.invalid";
    for (sent, ticked) in [("", false), ("&proof_files=on", true)] {
        let again = setup
            .post("/setup/github", &format!("{unreachable}{sent}"))
            .await;
        assert_eq!(is_ticked(&text(again).await), ticked);
    }
    let whole = format!("{body}&proof_files=on");
    let whole = manifest_of(text(setup.post("/setup/github", &whole).await).await);
    let mut all = manifest["default_permissions"].clone();
    all["contents"] = json!("write");
    all["workflows"] = json!("write");
    assert_eq!(whole["default_permissions"], all);
    // The page shows beforehand what GitHub does not show before it creates the App.
    let html = setup.page("/setup/github").await;
    let description = manifest["description"].as_str().unwrap();
    assert!(html.contains(description) && description.contains("never approves"));
    for (name, access) in manifest["default_permissions"].as_object().unwrap() {
        let name = name.replace('_', " ");
        let name = name[..1].to_uppercase() + &name[1..];
        let access = match access.as_str() {
            Some("write") => "read and write",
            _ => "read",
        };
        let mut lines = html.split("<li").filter(|line| line.contains(&name));
        assert!(
            lines.any(|line| line.contains(&format!(": {access}<"))),
            "{name}"
        );
    }

    for page in ["/setup/github", "/setup/provider", "/settings"] {
        let response = setup.get(page).await;
        assert!(policy(&response).contains("form-action 'self';"), "{page}");
    }
    // A bad name or address never gets as far as GitHub.
    for bad in [
        format!("owner=organization&organization=a/b&address={ADDRESS}&checked={ADDRESS}"),
        "owner=me&user=a/b&address=".to_owned(),
        "owner=me&address=http://localhost:8080".to_owned(),
        "owner=me&address=https://user:pw@reviews.example.com".to_owned(),
        "owner=me&address=https://reviews.example.com/path".to_owned(),
        "owner=me&address=https://169.254.169.254".to_owned(),
    ] {
        let response = setup.post("/setup/github", &bad).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(!text(response).await.contains("settings/apps/new"), "{bad}");
    }
}

/// Whether the box for the files of proofs is ticked.
fn is_ticked(html: &str) -> bool {
    let fields = html.split("<input").skip(1);
    let mut fields = fields.map(|field| field.split('>').next().unwrap());
    let field = fields.find(|field| field.contains("name=\"proof_files\""));
    field.unwrap().contains(" checked")
}

fn manifest_of(html: String) -> Value {
    manifest(&html)
}

/// What the field for the address holds.
fn address_field(html: &str) -> &str {
    let fields = html.split("<input").skip(1);
    let mut fields = fields.map(|field| field.split('>').next().unwrap());
    let field = fields.find(|field| field.contains("name=\"address\""));
    let value = field.unwrap().split("value=\"").nth(1);
    value.unwrap_or_default().split('"').next().unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn nobody_is_told_off_before_they_have_entered_an_address(pool: PgPool) {
    let setup = Setup::start(pool).await;
    for (host, suggested) in [
        ("localhost:8080", ""),
        ("127.0.0.1:8080", ""),
        ("192.168.1.5", ""),
        ("reviews.example.com", ADDRESS),
    ] {
        let mut request = page_at("/setup/github", &setup.cookie);
        request.headers_mut().insert(HOST, host.parse().unwrap());
        let html = text(setup.send(request).await).await;
        assert_eq!(address_field(&html), suggested, "{host}");
        assert!(html.contains("data-state=\"unknown\""), "{host}");
        assert!(!html.contains("aria-invalid=\"true\""), "{host}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_server_that_github_cannot_reach_gets_an_app_and_waits_for_no_event(pool: PgPool) {
    let setup = Setup::start(pool.clone()).await;
    let html = setup.page("/setup/github").await;
    assert!(html.contains("(optional)") && html.contains("once an hour"));

    let html = setup.begin_without_address("").await;
    let sent = manifest(&html);
    assert_eq!(sent["hook_attributes"]["active"], false);
    // GitHub refuses a manifest without these two.
    for url in [&sent["url"], &sent["hook_attributes"]["url"]] {
        assert!(url.as_str().unwrap().starts_with("https://"), "{url}");
    }
    let back = "http://localhost:8080/setup";
    assert_eq!(sent["redirect_url"], format!("{back}/github/created"));
    assert_eq!(sent["setup_url"], format!("{back}/repositories"));

    // GitHub may leave out the secret of a webhook that is off, and may not let it be set.
    let mut new = created("Iv1.new", "knightsaber-acme");
    new["webhook_secret"] = Value::Null;
    {
        let mut world = setup.fake.world();
        world.new_apps.insert("code-1".to_owned(), new);
        world.app = app("Iv1.new", "knightsaber-acme");
        world.app["events"] = json!([]);
        let no = Trouble::Refuse(404, vec![], "Not Found");
        world.go_wrong(Method::PATCH, "/app/hook/config", 1, no);
        world.open(7, "aaa", vec![file("a.py", "wrong()")]);
        let pull = world.pulls.get_mut(&7).unwrap();
        pull.created_at = hours_ago(1);
        pull.updated_at = hours_ago(1);
        world.findings = findings(&[("a.py", "wrong()")]);
    }
    let arrived = setup.arrive("code-1", &state_in(&html)).await;
    assert_eq!(location(&arrived), "/setup/repositories");
    assert_eq!(setup.saved_address().await, None);
    assert!(setup.page("/setup/github").await.contains("is ready"));

    setup.install();
    tokio::time::sleep(OUTDATED).await;
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("acme/web") && html.contains("once an hour"));
    assert!(!html.contains("Waiting for the first event"), "{html}");
    assert!(!html.contains("http-equiv=\"refresh\""));
    // The search finds the pull request without any event.
    assert_eq!(outcome(&pool, "aaa").await, "saved");

    setup.post("/setup/start", "mode=silent&daily_usd=20").await;
    assert!(setup.page("/").await.contains("acme/web"));
    let html = setup.page("/settings/github").await;
    assert!(html.contains("no public address") && html.contains("PUBLIC_URL"));
    // An App from before there was a description can still get one, and the logo.
    assert!(html.contains("Copy description") && html.contains("Set new avatar"));
    assert!(!html.contains("None yet") && !html.contains("does not report replies"));

    // With an address, the page says what GitHub still has to be told, until an event arrives.
    let later = Setup::start_with(pool, |app| {
        app.public_url = PublicUrl::parse(ADDRESS).unwrap();
    })
    .await;
    let html = later.page("/settings/github").await;
    assert!(html.contains(&format!("{ADDRESS}/webhooks/github")));
    assert!(html.contains("None yet") && !html.contains("no public address"));

    // The browser does not send the field with the address from the environment.
    let answer = later
        .post(
            "/setup/github",
            "owner=organization&organization=a%2Fb&replaces=Iv1.new",
        )
        .await;
    assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(address_field(&text(answer).await), ADDRESS);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_app_without_an_address_takes_nothing_over_from_the_one_before(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup
        .connect("code-1", "Iv1.old", "knightsaber-acme", "")
        .await;
    assert_eq!(setup.saved_address().await.as_deref(), Some(ADDRESS));
    let html = setup.begin_without_address("Iv1.old").await;
    let new = created("Iv1.new", "knightsaber two");
    setup.fake.world().new_apps.insert("code-2".into(), new);
    setup.arrive("code-2", &state_in(&html)).await;
    assert_eq!(setup.saved_app().await.as_deref(), Some("Iv1.new"));
    assert_eq!(setup.saved_address().await, None);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn what_stands_in_for_a_missing_address_is_not_taken_for_one(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let sent = manifest(&setup.begin_without_address("").await);
    {
        let mut world = setup.fake.world();
        world.hook_url = sent["hook_attributes"]["url"].as_str().unwrap().to_owned();
        world.app = app("client", "Mine");
    }
    let key = private_key().unwrap();
    let saved = setup.own_app("client", key.expose_secret(), "hush").await;
    assert_eq!(location(&saved), "/setup/repositories");
    assert_eq!(setup.saved_address().await, None);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn whoever_comes_back_without_an_app_finds_what_they_entered(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let again = "come back here afterwards and press Create again";
    assert!(setup.page("/setup/github").await.contains(again));
    let body = format!("owner=organization&organization=acme&address={ADDRESS}&checked={ADDRESS}");
    let sent = setup.post("/setup/github", &body).await;
    let cookie = sent.headers()[SET_COOKIE].to_str().unwrap().to_owned();
    assert!(cookie.ends_with("; Path=/; Max-Age=86400; Secure; HttpOnly; SameSite=Strict"));
    assert!(text(sent).await.contains(again));

    let back = async |draft: &str| {
        let cookies = format!("{}; {draft}", setup.cookie);
        text(setup.send(page_at("/setup/github", &cookies)).await).await
    };
    let draft = cookie.split(';').next().unwrap();
    let html = back(draft).await;
    assert_eq!(address_field(&html), ADDRESS);
    assert!(html.contains("value=\"acme\"") && html.contains("Create GitHub App"));
    // An address that was left out stays out, also where one could be suggested.
    let draft_name = draft.split('=').next().unwrap();
    let cookies = format!(
        "{}; {draft_name}=owner=me&organization=&address=",
        setup.cookie
    );
    let mut request = page_at("/setup/github", &cookies);
    let host = "reviews.example.com".parse().unwrap();
    request.headers_mut().insert(HOST, host);
    let html = text(setup.send(request).await).await;
    assert_eq!(address_field(&html), "");
    // Nothing that this server would not have saved.
    let forged = format!("{draft_name}=owner=me&organization=a%2Fb&address=http%3A%2F%2F10.0.0.1");
    let html = back(&forged).await;
    assert_eq!(address_field(&html), "");
    assert!(!html.contains("a/b"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_app_for_the_own_account_is_named_after_it(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let send = async |user: &str| {
        let body = format!("owner=me&user={user}&address={ADDRESS}&checked={ADDRESS}");
        setup.post("/setup/github", &body).await
    };
    let sent = send("+octocat+").await;
    let cookie = sent.headers()[SET_COOKIE].to_str().unwrap().to_owned();
    let html = text(sent).await;
    assert!(html.contains("https://github.com/settings/apps/new?state="));
    assert_eq!(manifest(&html)["name"], "knightsaber-octocat");

    // Whoever comes back finds it, also in the preview.
    let cookies = format!("{}; {}", setup.cookie, cookie.split(';').next().unwrap());
    let html = text(setup.send(page_at("/setup/github", &cookies)).await).await;
    assert!(html.contains("value=\"octocat\"") && html.contains(">knightsaber-octocat<"));

    let html = text(send("").await).await;
    assert_eq!(
        manifest(&html)["name"],
        format!("knightsaber-{}", &state_in(&html)[..6])
    );

    let html = text(send("not/a/name").await).await;
    assert!(html.contains("id=\"user-about\"") && !html.contains("id=\"organization-about\""));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_address_that_does_not_answer_warns_once_and_then_lets_go_on(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let first = "owner=me&address=https://reviews.nowhere.invalid";
    let html = text(setup.post("/setup/github", first).await).await;
    assert!(html.contains("could not reach itself there"));
    let second = format!("{first}&checked=https://reviews.nowhere.invalid");
    let html = text(setup.post("/setup/github", &second).await).await;
    assert!(html.contains("https://github.com/settings/apps/new?state="));
    let url = "/setup/github/address";
    let answer = text(setup.post(url, "address=http://10.0.0.1").await).await;
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["state"], "bad");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_the_session_that_began_can_finish_and_only_once(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let new = created("Iv1.new", "knightsaber-acme");
    setup.fake.world().new_apps.insert("code-1".into(), new);
    let state = setup.begin("").await;
    let other = sign_in(&setup.router).await;
    let url = |state: &str| format!("/setup/github/created?code=code-1&state={state}");
    for (cookie, url) in [
        (&setup.cookie, url(&"0".repeat(64))),
        (
            &setup.cookie,
            "/setup/github/created?code=code-1".to_owned(),
        ),
        (&setup.cookie, "/setup/github/created".to_owned()),
        // Someone else who is signed in.
        (&other, url(&state)),
    ] {
        let response = setup.send(page_at(&url, cookie)).await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{url}");
        assert!(text(response).await.contains("does not belong to you"));
    }
    let visitor = setup.send(page_at(&url(&state), "")).await;
    assert_eq!(location(&visitor), "/sign-in");
    assert_eq!(setup.saved_app().await, None);
    assert!(setup.fake.world().new_apps.contains_key("code-1"));

    let arrived = setup.arrive("code-1", &state).await;
    assert_eq!(location(&arrived), "/setup/repositories");
    // A reload, and another code for the same state.
    for code in ["code-1", "code-2"] {
        let again = setup.arrive(code, &state).await;
        assert_eq!(location(&again), "/setup/github");
    }
    assert_eq!(setup.saved_app().await.as_deref(), Some("Iv1.new"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_way_back_from_github_works_without_the_cookie(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let from_github = |url: &str| {
        Request::get(url)
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .unwrap()
    };
    for (url, target) in [
        (
            "/setup/github/created?code=ab1&state=cd2&x=%22%3E",
            "url=/setup/github/created?code=ab1&amp;state=cd2\"",
        ),
        (
            "/setup/repositories?installation_id=99&setup_action=install",
            "url=/setup/repositories?setup_action=install\"",
        ),
        (
            "/setup/github/created?code=%22%3E&state=a",
            "url=/setup/github\"",
        ),
    ] {
        let response = setup.send(from_github(url)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = text(response).await;
        assert!(html.contains(target) && !html.contains("99"), "{html}");
    }
    let settings = setup.send(from_github("/settings")).await;
    assert_eq!(location(&settings), "/sign-in");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn trouble_after_github_created_the_app_never_leaves_half_of_it(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let change = async |query: &'static str| {
        sqlx::query(query).execute(&setup.pool).await.unwrap();
    };
    let said = async |code: &str, state: &str, expected: &str| {
        let html = text(setup.arrive(code, state).await).await;
        assert!(html.contains(expected), "{expected}: {html}");
        assert_eq!(setup.saved_app().await, None, "{expected}");
    };
    // GitHub does not know the code any more.
    let state = setup.begin("").await;
    said("old", &state, "GitHub does not hand out the keys").await;
    said("old", &state, "already used").await;

    let state = setup.begin("").await;
    change("UPDATE github_app_creations SET expires_at = now() WHERE finished_at IS NULL").await;
    said("late", &state, "took too long").await;

    let mut broken = created("Iv1.new", "knightsaber-acme");
    broken["pem"] = json!("not a key");
    setup.fake.world().new_apps.insert("broken".into(), broken);
    let state = setup.begin("").await;
    said("broken", &state, "cannot be used").await;

    // GitHub is down right after it created the App. The same page works later.
    let new = created("Iv1.new", "knightsaber-acme");
    {
        let mut world = setup.fake.world();
        world.new_apps.insert("code-1".into(), new);
        let down = Trouble::Refuse(503, vec![], "down");
        world.go_wrong(Method::POST, "/app-manifests/", 1, down);
    }
    let state = setup.begin("").await;
    said("code-1", &state, "GitHub does not answer").await;
    // Another tab is asking.
    change(
        "UPDATE github_app_creations SET claimed_at = now()
         WHERE finished_at IS NULL AND code_hash IS NOT NULL",
    )
    .await;
    said("code-1", &state, "One moment").await;
    // The server stopped while it was asking, and is back.
    change(
        "UPDATE github_app_creations SET claimed_at = now() - interval '2 minutes'
         WHERE finished_at IS NULL",
    )
    .await;
    let arrived = setup.arrive("code-1", &state).await;
    assert_eq!(location(&arrived), "/setup/repositories");
    assert_eq!(setup.saved_app().await.as_deref(), Some("Iv1.new"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn two_tabs_at_once_fetch_the_keys_once(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let new = created("Iv1.new", "knightsaber-acme");
    {
        let mut world = setup.fake.world();
        world.new_apps.insert("code-1".into(), new);
        let slow = Trouble::Slow(Duration::from_millis(800));
        world.go_wrong(Method::POST, "/app-manifests/", 1, slow);
    }
    let state = setup.begin("").await;
    let (one, other) = tokio::join!(
        setup.arrive("code-1", &state),
        setup.arrive("code-1", &state)
    );
    let mut answers = [one.status(), other.status()];
    answers.sort();
    // The page of the slower one says to wait, and looks again by itself.
    assert_eq!(answers, [StatusCode::OK, StatusCode::SEE_OTHER]);
    assert_eq!(setup.saved_app().await.as_deref(), Some("Iv1.new"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_forged_installation_id_changes_nothing(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    let html = setup
        .page("/setup/repositories?installation_id=5&setup_action=install")
        .await;
    assert!(html.contains("Install on GitHub") && !html.contains("Repositories connected"));

    setup.fake.world().app_requests = vec!["acme"];
    tokio::time::sleep(OUTDATED).await;
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("only an owner of acme can allow it"));
    let link = html.split_once("data-copy=\"").unwrap().1;
    let link = link.split('"').next().unwrap();
    assert!(link.ends_with("/installations/new"), "{link}");
    // It can also be copied by hand.
    assert!(html.contains(&format!("{link}</code>")), "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_account_costs_nothing_until_the_panel_allows_it(pool: PgPool) {
    let setup = Setup::start(pool.clone()).await;
    setup.fake.world().account = "stranger".to_owned();
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    setup.install();
    let push = async |head: &str| {
        let mut event = opened(head);
        event["repository"]["full_name"] = json!("stranger/web");
        setup.send(webhook(&event, &NEW_SECRET)).await.status()
    };
    assert_eq!(push("aaa").await, StatusCode::NO_CONTENT);
    let count = async || -> i64 {
        let count = sqlx::query_scalar("SELECT count(*) FROM reviews");
        count.fetch_one(&pool).await.unwrap()
    };
    assert_eq!(count().await, 0);
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("stranger installed it, but"), "{html}");
    let html = setup.page("/settings/github").await;
    assert!(html.contains("Not allowed yet"));

    let allow = "/settings/github/allow";
    for bad in ["", "a/b", "*", "a%20b"] {
        let answer = setup.post(allow, &format!("account={bad}")).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    setup.post(allow, "account=Stranger").await;
    let html = setup.page("/settings/github").await;
    assert!(html.contains("1 repository"), "{html}");
    assert_eq!(push("aaa").await, StatusCode::ACCEPTED);
    assert_eq!(count().await, 1);

    setup
        .post("/settings/github/stop", "account=stranger")
        .await;
    assert_eq!(push("bbb").await, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_setup_says_why_an_allowed_account_shows_no_repositories(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    setup.install();
    {
        let mut world = setup.fake.world();
        world.is_suspended = true;
        world.more_accounts = vec![OtherAccount {
            installation: 6,
            name: "stranger",
            repos: Vec::new(),
        }];
    }
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("The App is suspended for acme"), "{html}");
    let open = r#"href="/settings/github/open?account=acme""#;
    assert!(
        html.contains(open) && !html.contains("Install on GitHub"),
        "{html}"
    );
    // The account that is not allowed is the only one named so.
    assert!(html.contains("<b>stranger installed it, but"), "{html}");

    {
        let mut world = setup.fake.world();
        world.is_suspended = false;
        world.more_accounts.clear();
        let refused = Trouble::Refuse(404, vec![], "Not Found");
        world.go_wrong(Method::GET, "/installation/repositories", 1_000, refused);
    }
    tokio::time::sleep(OUTDATED).await;
    let html = setup.page("/setup/repositories").await;
    let missing = "The repositories of acme could not be listed";
    assert!(html.contains(missing), "{html}");
    assert!(!html.contains("allowed yet"), "{html}");

    setup.fake.world().recover();
    tokio::time::sleep(OUTDATED).await;
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("Repositories connected"), "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_new_app_takes_over_while_a_review_runs(pool: PgPool) {
    let setup = Setup::start(pool.clone()).await;
    setup
        .connect("code-1", "Iv1.old", "knightsaber-acme", "")
        .await;
    {
        let mut world = setup.fake.world();
        world.open(7, "aaa", vec![file("a.py", "wrong()")]);
        world.open(8, "bbb", vec![file("a.py", "wrong()")]);
        world.findings = findings(&[("a.py", "wrong()")]);
    }
    setup.install();
    setup.send(installed(5, "acme")).await;
    wait_until(async || !setup.waits_for_install().await).await;
    let slow = Trouble::Slow(Duration::from_secs(3));
    setup
        .fake
        .world()
        .go_wrong(Method::POST, "/chat/completions", 1, slow);
    setup.send(webhook(&opened("aaa"), &NEW_SECRET)).await;
    wait_until(async || {
        let running = "SELECT EXISTS (SELECT FROM reviews WHERE status = 'running')";
        sqlx::query_scalar(running).fetch_one(&pool).await.unwrap()
    })
    .await;

    // It asks first, and a page that is out of date replaces nothing.
    let html = setup.page("/setup/github?replace=ask").await;
    assert!(html.contains("stops using"));
    let stale = format!("owner=me&address={ADDRESS}&checked={ADDRESS}&replaces=");
    let answer = setup.post("/setup/github", &stale).await;
    assert_eq!(location(&answer), "/setup/github");
    let overtaken = setup.begin("Iv1.old").await;
    setup.fake.world().installed_at = None;
    setup
        .connect("code-2", "Iv1.new", "knightsaber two", "Iv1.old")
        .await;
    let html = text(setup.arrive("code-3", &overtaken).await).await;
    assert!(html.contains("Another App is connected"));

    // The running review ends with the App that it began with.
    assert_eq!(outcome(&pool, "aaa").await, "saved");
    assert!(setup.waits_for_install().await);
    // What comes in meanwhile waits until the new App is found on the repository.
    let mut event = opened("bbb");
    event["number"] = json!(8);
    setup.send(webhook(&event, &NEW_SECRET)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let status = "SELECT status::text FROM reviews WHERE head_sha = 'bbb'";
    let status: String = sqlx::query_scalar(status).fetch_one(&pool).await.unwrap();
    assert_eq!(status, "queued");
    setup.fake.world().installation_id = 6;
    setup.install();
    setup.send(installed(6, "acme")).await;
    assert_eq!(outcome(&pool, "bbb").await, "saved");
    let kept: Vec<(String, i64)> =
        sqlx::query_as("SELECT head_sha, installation_id FROM reviews ORDER BY head_sha")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kept, [("aaa".to_owned(), 6), ("bbb".to_owned(), 6)]);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_failed_replacement_does_not_look_like_a_new_app(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup
        .connect("code-1", "Iv1.old", "knightsaber-acme", "")
        .await;
    let state = setup.begin("Iv1.old").await;
    // Once from GitHub, and once more when the page is loaded again.
    for title in ["does not hand out the keys", "This link was already used"] {
        let response = setup.arrive("code-gone", &state).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(text(response).await.contains(title), "{title}");
    }
    assert_eq!(setup.saved_app().await.as_deref(), Some("Iv1.old"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_own_app_is_checked_before_it_is_saved(pool: PgPool) {
    let hushed = made_up();
    let setup = Setup::start(pool).await;
    let html = setup.page("/setup/github/own").await;
    assert!(html.contains("Use your own App"));
    let key = private_key().unwrap();
    let key = key.expose_secret();
    let refused = async |key: &str, secret: &str, expected: &str| {
        let response = setup.own_app("client", key, secret).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = text(response).await;
        assert!(html.contains(expected), "{expected}: {html}");
        assert!(!html.contains("PRIVATE KEY") && !html.contains(&hushed));
        assert_eq!(setup.saved_app().await, None);
    };
    refused(key, "", "Fill in all three fields").await;
    refused("nonsense", &hushed, "not a private key").await;
    refused(&"x".repeat(17 * 1024), &hushed, "not a key file").await;
    let no = Trouble::Refuse(401, vec![], "Bad credentials");
    setup.fake.world().go_wrong(Method::GET, "/app", 5, no);
    refused(key, &hushed, "does not accept this key").await;
    setup.fake.world().recover();
    setup.fake.world().app["events"] = json!(["pull_request"]);
    refused(key, &hushed, "the event Issue comment").await;
    setup.fake.world().app = app("client", "Mine");

    let response = setup.own_app("client", key, &hushed).await;
    assert_eq!(location(&response), "/setup/repositories");
    let html = setup.page("/setup/github").await;
    assert!(html.contains("Mine") && html.contains(ADDRESS));
    let answer = setup.send(webhook(&opened("aaa"), &hushed)).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
}

/// Reading the address is not worth failing for, and not worth forgetting it either.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_saved_address_stays_when_github_does_not_tell_it(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup.connect("code", "client", "Mine", "").await;
    let before = setup.saved_address().await;
    assert!(before.is_some());
    let no = Trouble::Refuse(403, vec![], "Forbidden");
    let hook = "/app/hook/config";
    setup.fake.world().go_wrong(Method::GET, hook, 5, no);
    let key = private_key().unwrap();
    let response = setup.own_app("client", key.expose_secret(), "hush").await;
    assert_eq!(location(&response), "/setup/repositories");
    assert_eq!(setup.saved_address().await, before);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn saved_secrets_are_sealed_and_cannot_trade_places(pool: PgPool) {
    let setup = Setup::start(pool.clone()).await;
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    let (key, secret): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT private_key, webhook_secret FROM github_app")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&key).contains("PRIVATE KEY"));
    assert!(!String::from_utf8_lossy(&secret).contains(NEW_SECRET.as_str()));

    // Each value only opens where it was saved.
    sqlx::query("UPDATE github_app SET webhook_secret = private_key")
        .execute(&pool)
        .await
        .unwrap();
    let swapped = Setup::start(pool.clone()).await;
    let html = swapped.page("/setup/github").await;
    assert!(html.contains("cannot be read"), "{html}");
    let event = webhook(&opened("aaa"), &NEW_SECRET);
    assert_eq!(swapped.send(event).await.status(), StatusCode::UNAUTHORIZED);
    sqlx::query("UPDATE github_app SET webhook_secret = $1")
        .bind(secret)
        .execute(&pool)
        .await
        .unwrap();
    let whole = Setup::start(pool.clone()).await;
    let html = whole.page("/setup/github").await;
    assert!(html.contains("is ready"));

    // Without the key of the server, or with another one, the page says what to do.
    let locked = Setup::start_with(pool.clone(), |app| app.vault = None).await;
    let html = locked.page("/setup/github").await;
    assert!(html.contains("KNIGHTSABER_SECRET_KEY") && html.contains("openssl rand"));
    let answer = locked.post("/setup/github", "owner=me").await;
    assert_eq!(location(&answer), "/setup/github");
    let other = Setup::start_with(pool, |app| {
        app.vault = Some(Vault::new(&made_up().into()).unwrap());
    })
    .await;
    let html = other.page("/settings/github").await;
    assert!(html.contains("cannot be read"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_app_from_the_environment_never_sees_the_setup(pool: PgPool) {
    let fake = Fake::start().await;
    fake.world().installed_at = Some("2026-01-01T00:00:00Z".to_owned());
    let (router, _stop) = serve_with(pool, Mode::Silent, &fake.url, |_| {}).await;
    let cookie = sign_in(&router).await;
    let get = async |url| router.clone().oneshot(page_at(url, &cookie)).await.unwrap();
    assert_eq!(get("/").await.status(), StatusCode::OK);
    for page in [
        "/setup",
        "/setup/github",
        "/setup/github/own",
        "/setup/start",
    ] {
        assert_eq!(location(&get(page).await), "/settings/github", "{page}");
    }
    let html = text(get("/settings/github").await).await;
    assert!(html.contains("From the environment") && !html.contains("Use another App"));
    assert!(html.contains("1 repository"));
    let html = text(get("/settings/github/add").await).await;
    assert!(html.contains("Make public"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn open_steps_stay_visible_after_the_setup_was_left(pool: PgPool) {
    let setup = Setup::start(pool).await;
    let bad = setup.post("/setup/start", "mode=silent&daily_usd=0").await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(location(&setup.get("/").await), "/setup");
    setup
        .post("/setup/start", "mode=silent&daily_usd=2.5")
        .await;
    let html = setup.page("/").await;
    assert!(html.contains("The GitHub App is not set up yet"));
    assert!(html.contains("/setup/github"));
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    let html = setup.page("/").await;
    assert!(html.contains("No repository is connected yet"), "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_way_back_from_installing_leads_home_once_the_setup_is_over(pool: PgPool) {
    let setup = Setup::start(pool).await;
    setup
        .connect("code-1", "Iv1.new", "knightsaber-acme", "")
        .await;
    let back = "/setup/repositories?setup_action=install";
    // The first setup goes on with its next step.
    assert_eq!(setup.get(back).await.status(), StatusCode::OK);
    setup.post("/setup/start", "mode=silent&daily_usd=2").await;
    setup.install();
    assert_eq!(location(&setup.get(back).await), "/");
    assert!(setup.page("/").await.contains("?repo=9"));
    // Steps can still be opened by hand.
    let html = setup.page("/setup/repositories").await;
    assert!(html.contains("acme/web"));

    let gone = Trouble::Refuse(401, vec![], "Bad credentials");
    setup.fake.world().go_wrong(Method::GET, "/app", 100, gone);
    setup.get(back).await;
    let html = setup.page("/").await;
    assert!(html.contains("Set up a new App") && html.contains("/setup/github?replace=ask"));
    assert!(html.contains("GitHub does not know this GitHub App any more"));
    assert!(!html.contains("GITHUB_CLIENT_ID"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_provider_step_tests_the_key_and_shows_the_models_before_it_uses_them(pool: PgPool) {
    const KEY: &str = "sk-or-v1-0123456789-wxyz";
    let panel = Panel::open_with(pool, |app, url| {
        without_app(app);
        app.env_keys =
            EnvKeys::read(|name| (name == "OPENROUTER_URL").then(|| url.to_owned())).unwrap();
    })
    .await;
    let step = "/setup/provider";
    let used = async || panel.settings().load().await.unwrap();
    let page = panel
        .refused(step, "provider=open_router&key=wrong-one")
        .await;
    assert!(page.contains("OpenRouter does not accept this key.") && !page.contains("wrong-one"));

    // The default models are not on this list, so others are proposed.
    let sent = panel
        .send(step, &format!("provider=open_router&key={KEY}"))
        .await;
    assert_eq!(sent, "/setup/provider?p=open_router");
    let page = panel.page(&sent).await;
    assert!(page.contains("acme/coder") && page.contains("wxyz") && !page.contains(KEY));
    let before = used().await;
    assert_ne!(before.models(CallStep::Find).first().model(), "acme/coder");

    assert_eq!(
        panel.send(step, "provider=open_router&key=").await,
        "/setup/start"
    );
    let after = used().await;
    for step in CallStep::ALL.iter().copied() {
        let model = after.models(step).first();
        assert_eq!(model.model(), "acme/coder", "{step:?}");
        assert_eq!(model.provider(), GatewayKind::OpenRouter, "{step:?}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_own_server_without_prices_is_enough_for_all_steps(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, _| {
        without_app(app);
        app.env_keys = EnvKeys::default();
    })
    .await;
    let step = "/setup/provider";
    let address = format!("{}/own", panel.outside.uri());
    let form = format!("provider=own_server&key=&address={}", encoded(&address));
    let next = panel.send(step, &form).await;
    assert!(panel.page(&next).await.contains("local-coder"));
    assert_eq!(panel.send(step, &form).await, "/setup/start");
    let settings = panel.settings().load().await.unwrap();
    assert_eq!(
        settings.models(CallStep::Find).first().model(),
        "local-coder"
    );
    let page = panel.page("/setup/start").await;
    assert!(!page.contains("Set up AI provider"), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_provider_key_from_the_environment_counts_as_done(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, _| without_app(app)).await;
    let page = panel.page("/setup/provider").await;
    assert!(
        page.contains("MeshAPI") && page.contains("From .env"),
        "{page}"
    );
    let key = page.split_once(r#"name="key""#).unwrap().1;
    assert!(!key.split_once('>').unwrap().0.contains("required"));

    // The provider that is chosen stays when all of them are shown.
    let page = panel.page("/setup/provider?p=groq").await;
    let all = "/setup/provider?p=groq&amp;all=true";
    assert!(page.contains(all), "{page}");
    let page = panel.page(&all.replace("&amp;", "&")).await;
    assert!(page.contains(r#"name="provider" value="groq""#), "{page}");
}

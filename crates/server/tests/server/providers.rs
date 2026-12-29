//! Adding, changing and removing providers in the panel, as a browser without scripts does it.

use axum::Router;
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_server::{
    App, EnvKeys, Limits, MIGRATIONS, Mode, ModelChoice, SettingsStore, StepModels,
};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::admin::{form, page_at, sign_in, text};
use crate::fake::{Fake, file, findings};
use crate::faults::{Site, wait_until};
use crate::support::{models, serve_with};

const KEY: &str = "sk-or-v1-0123456789-wxyz";
const OTHER_KEY: &str = "sk-or-v1-9876543210-abcd";
const SAVED_KEY: &str = "/settings/providers?done=added";

/// A signed-in admin, and a stand-in for the providers that takes only [`KEY`] and [`OTHER_KEY`].
pub struct Panel {
    pub outside: MockServer,
    pub pool: PgPool,
    pub router: Router,
    pub cookie: String,
    _stop: DropGuard,
}

impl Panel {
    /// Returns when the first update of the lists can no longer touch a provider that a test adds.
    /// The update knows all its providers before it asks one, and MeshAPI answers it with nothing
    /// to store.
    pub async fn open(pool: PgPool) -> Self {
        let panel = Self::open_with(pool, |_, _| {}).await;
        wait_until(async || {
            let asked = panel.outside.received_requests().await.unwrap();
            asked.iter().any(|request| request.url.path() == "/balance")
        })
        .await;
        panel
    }

    pub async fn open_with(pool: PgPool, change: impl FnOnce(&mut App, &str)) -> Self {
        let outside = MockServer::start().await;
        for key in [KEY, OTHER_KEY] {
            let model = |id: &str, name: &str, prices: serde_json::Value| {
                json!({"id": id, "name": name, "context_length": 128_000, "pricing": prices,
                       "architecture": {"output_modalities": ["text"]},
                       "supported_parameters": ["structured_outputs", "reasoning"]})
            };
            let price = json!({"prompt": "0.000002", "completion": "0.00001"});
            let free = json!({"prompt": "0", "completion": "0"});
            let answers = [
                ("/key", json!({"data": {"usage": 1.0}})),
                (
                    "/models/user",
                    json!({"data": [
                        model("acme/coder", "Coder <b>", price),
                        model("acme/free", "Free Small", free),
                        model("acme/new", "New Model", json!({})),
                    ]}),
                ),
            ];
            for (url, body) in answers {
                Mock::given(method("GET"))
                    .and(path(url))
                    .and(header("authorization", format!("Bearer {key}")))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&outside)
                    .await;
            }
        }
        for url in ["/key", "/models/user"] {
            Mock::given(method("GET"))
                .and(path(url))
                .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                    "error": {"code": 401, "message": "User not found."},
                })))
                .with_priority(9)
                .mount(&outside)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/own/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "object": "list", "data": [{"id": "local-coder"}],
            })))
            .mount(&outside)
            .await;
        let url = outside.uri();
        let (router, stop) = serve_with(pool.clone(), Mode::Silent, &url, |app| {
            app.env_keys = env_keys(&url, None);
            change(app, &url);
        })
        .await;
        let cookie = sign_in(&router).await;
        Self {
            outside,
            pool,
            router,
            cookie,
            _stop: stop,
        }
    }

    pub async fn page(&self, url: &str) -> String {
        let request = page_at(url, &self.cookie);
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{url}");
        text(response).await
    }

    pub async fn leads(&self, url: &str) -> String {
        let request = page_at(url, &self.cookie);
        let response = self.router.clone().oneshot(request).await.unwrap();
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    /// Sends a form that is accepted, and returns where it leads.
    pub async fn send(&self, url: &str, body: &str) -> String {
        let request = form(url, &self.cookie, "same-origin", body);
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url} {body}");
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    /// Sends a form that is refused, and returns the page that says why.
    pub async fn refused(&self, url: &str, body: &str) -> String {
        let request = form(url, &self.cookie, "same-origin", body);
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{url} {body}");
        text(response).await
    }

    pub async fn add_open_router(&self) {
        let add = "/settings/add/open_router";
        self.send(add, &format!("key={KEY}")).await;
        self.send(&format!("{add}/models"), "model=acme%2Fcoder")
            .await;
        let end = self.send(&format!("{add}/limits"), "day=5&month=50").await;
        assert_eq!(end, SAVED_KEY);
    }

    pub fn settings(&self) -> SettingsStore {
        SettingsStore::new(self.pool.clone())
    }

    /// Fills in the form of a step, with the text that it has now.
    pub async fn step_form(&self, step: &str, rest: &str) -> String {
        let page = self
            .page(&format!("/agent-setup/prompts/steps/{step}"))
            .await;
        let seen = between(&page, r#"name="seen" value=""#, "\"");
        let text = between(&page, r#"name="text""#, "</textarea>");
        let text = plain(text.split_once('>').unwrap().1);
        format!("seen={seen}&text={}&{rest}", encoded(&text))
    }
}

pub fn between<'a>(page: &'a str, start: &str, end: &str) -> &'a str {
    let (_, rest) = page
        .split_once(start)
        .unwrap_or_else(|| panic!("no {start}"));
    rest.split_once(end).unwrap().0
}

/// The text that a browser shows for some HTML without tags.
fn plain(html: &str) -> String {
    let marks = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#x27;", "'"),
        ("&#39;", "'"),
    ];
    let text = marks
        .iter()
        .fold(html.to_owned(), |text, (from, to)| text.replace(from, to));
    text.replace("&amp;", "&")
}

pub fn encoded(text: &str) -> String {
    let bytes = text.bytes().map(|byte| format!("%{byte:02X}"));
    bytes.collect()
}

/// A key for MeshAPI, and optionally one for OpenRouter. Both are found at the stand-in.
fn env_keys(url: &str, open_router: Option<&str>) -> EnvKeys {
    let read = |name: &str| match name {
        "MESHAPI_API_KEY" => Some("key".to_owned()),
        "OPENROUTER_API_KEY" => open_router.map(str::to_owned),
        "MESHAPI_URL" | "OPENROUTER_URL" => Some(url.to_owned()),
        _ => None,
    };
    EnvKeys::read(read).unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_provider_is_added_in_four_steps_and_its_key_never_comes_back(pool: PgPool) {
    let panel = Panel::open(pool).await;
    let choices = panel.page("/settings/add").await;
    assert!(choices.contains(r#"href="/settings/add/open_router""#));
    // It is there already, because of the environment.
    assert!(!choices.contains(r#"href="/settings/add/mesh_api""#));
    let found = panel.page("/settings/add?q=groq").await;
    assert!(found.contains("/settings/add/groq") && !found.contains("/settings/add/open_router"));
    assert!(
        panel
            .page("/settings/add?q=zzz")
            .await
            .contains("No provider matches.")
    );

    let add = "/settings/add/open_router";
    assert!(panel.page(add).await.contains("Connect OpenRouter"));
    let wrong = "sk-or-v1-this-one-is-wrong";
    let page = panel.refused(add, &format!("key={wrong}")).await;
    assert!(page.contains("OpenRouter did not accept this key."));
    assert!(!page.contains(wrong), "a refused key came back");
    assert!(
        panel
            .refused(add, "key=+")
            .await
            .contains("Paste a key first.")
    );
    assert_eq!(panel.leads(&format!("{add}/models")).await, "/settings/add");

    let next = panel.send(add, &format!("key=+{KEY}+")).await;
    assert_eq!(next, format!("{add}/models"));
    let list = panel.page(&next).await;
    assert!(
        list.contains("3 models") && list.contains("Coder &lt;b"),
        "{list}"
    );
    assert!(list.contains("Set a price later to use it"));
    // One without a price is not switched on, even if a form asks for it.
    let next = panel
        .send(
            &next,
            "model=acme%2Fcoder&model=acme%2Ffree&model=acme%2Fnew",
        )
        .await;
    assert_eq!(next, format!("{add}/limits"));
    assert!(panel.page(&next).await.contains(r#"value="5.00""#));
    let low = panel.refused(&next, "day=0.1&month=50").await;
    assert!(low.contains("Enter an amount between"));
    assert_eq!(panel.send(&next, "day=4&month=40").await, SAVED_KEY);

    let settings = panel.page(SAVED_KEY).await;
    for expected in [
        "Provider added",
        "Show 2 of 3 models",
        "Connected",
        "of $4.00",
    ] {
        let plain = settings.replace("</b>", "").replace("<!-- -->", "");
        assert!(plain.contains(expected), "{expected}: {settings}");
    }
    let provider = panel.page("/settings/open_router").await;
    assert!(provider.contains("wxyz") && provider.contains("Key accepted, just now"));
    for page in [&settings, &provider, &panel.page("/").await] {
        assert!(
            !page.contains(KEY) && !page.contains(&KEY[..12]),
            "the key is in a page"
        );
    }
    let (sealed, end): (Vec<u8>, String) =
        sqlx::query_as("SELECT api_key, key_end FROM providers WHERE id = 'open_router'")
            .fetch_one(&panel.pool)
            .await
            .unwrap();
    assert_eq!(end, "wxyz");
    let holds_key = sealed.windows(8).any(|part| part == &KEY.as_bytes()[..8]);
    assert!(!holds_key, "the key is stored as it is");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn forms_of_other_sites_and_of_strangers_change_nothing(pool: PgPool) {
    let panel = Panel::open(pool).await;
    panel.add_open_router().await;
    let before = panel.settings().load().await.unwrap();
    let state = async || -> Vec<String> {
        // The server updates its lists by itself after it has started, which changes these times.
        let all = "SELECT (to_jsonb(p) - 'listed_at' - 'accepted_at')::text FROM providers p
                   UNION ALL SELECT to_jsonb(m)::text FROM provider_models m ORDER BY 1";
        sqlx::query_scalar(all)
            .fetch_all(&panel.pool)
            .await
            .unwrap()
    };
    let stored = state().await;
    let key = format!("key={OTHER_KEY}");
    for (url, body) in [
        ("/settings/mode", "mode=live_for_sure"),
        ("/settings/limits", "daily_usd=9&review_usd=9"),
        (
            "/settings/proofs-and-rules",
            "proof_usd=9&proof_minutes=30&reading_usd=9&runner=github",
        ),
        ("/settings/previews", "previews=true"),
        ("/settings/memory", "memory=true"),
        (
            "/settings/memory/model",
            "provider=open_router+acme/vectors",
        ),
        ("/agent-setup/knowledge/merged/9/7/forget", ""),
        ("/settings/automatic-reviews", "mode=manual"),
        ("/settings/automatic-proofs", "mode=automatic"),
        ("/settings/checks", "rules=false"),
        (
            "/agent-setup/prompts/steps/find",
            "seen=&text=x&model=open_router+acme/coder&backup=none",
        ),
        ("/agent-setup/prompts/steps/summarize/switch", "switch=off"),
        (
            "/agent-setup/prompts/steps/find/default",
            "seen=&choice=take",
        ),
        (
            "/agent-setup/prompts/new",
            "name=Mine&text=x&model=open_router+acme/coder&backup=none",
        ),
        ("/agent-setup/prompts/custom/1", "seen=&name=Mine&text=x"),
        ("/agent-setup/prompts/custom/1/switch", "switch=on"),
        ("/agent-setup/prompts/custom/1/delete", ""),
        ("/agent-setup/preview", "text=x"),
        ("/settings/add/open_router", &key),
        ("/settings/add/open_router/models", "model=acme%2Ffree"),
        ("/settings/add/open_router/limits", "day=9&month=9"),
        ("/settings/open_router/key", &key),
        ("/settings/open_router/test", ""),
        ("/settings/open_router/refresh", ""),
        (
            "/settings/open_router/limits",
            "day=9&month=9&at_limit=wait",
        ),
        ("/settings/open_router/switch", "switch=off"),
        ("/settings/open_router/model", "off=acme%2Fcoder"),
        (
            "/settings/open_router/price",
            "model=acme%2Fnew&input=1&output=1",
        ),
        ("/settings/open_router/remove", ""),
    ] {
        let forged = form(url, &panel.cookie, "cross-site", body);
        let forged = panel.router.clone().oneshot(forged).await.unwrap();
        assert_eq!(forged.status(), StatusCode::FORBIDDEN, "{url}");
        let stranger = form(url, "", "same-origin", body);
        let stranger = panel.router.clone().oneshot(stranger).await.unwrap();
        assert_eq!(stranger.headers()[LOCATION], "/sign-in", "{url}");
    }
    assert_eq!(panel.settings().load().await.unwrap(), before);
    assert_eq!(state().await, stored);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn models_need_a_price_and_stay_on_while_a_step_uses_them(pool: PgPool) {
    let panel = Panel::open(pool).await;
    panel.add_open_router().await;
    let page = "/settings/open_router";
    let switch = &format!("{page}/model");
    let refused = panel.refused(switch, "on=acme%2Fnew").await;
    assert!(refused.contains("Set a price first"));
    let asked = panel.page(&format!("{page}?price=acme/new")).await;
    assert!(asked.contains(r#"aria-label="Price in""#));
    for body in [
        "input=-1&output=2",
        "input=1",
        "input=x&output=2",
        "input=NaN&output=1",
    ] {
        let body = format!("model=acme%2Fnew&{body}");
        let refused = panel.refused(&format!("{page}/price"), &body).await;
        assert!(refused.contains("Enter both prices."), "{body}");
    }
    let free = "model=acme%2Fnew&input=0&output=0";
    panel.send(&format!("{page}/price"), free).await;
    // The filter of the list stays.
    let back = panel.send(switch, "on=acme%2Fnew&q=new&only=on").await;
    assert_eq!(back, format!("{page}?q=new&only=on&done=saved"));
    let shown = panel.page(&back).await;
    assert!(shown.contains("New Model") && !shown.contains("Free Small"));

    let find = "/agent-setup/prompts/steps/find";
    let models = "model=open_router+acme%2Fcoder&backup=open_router+acme%2Fnew";
    let step = panel.step_form("find", models).await;
    panel.send(find, &step).await;
    let settings = panel.settings().load().await.unwrap();
    let finder = settings.models(CallStep::Find).clone();
    let choice = |model| ModelChoice::new(GatewayKind::OpenRouter, model).unwrap();
    let expected = StepModels::try_from((choice("acme/coder"), Some(choice("acme/new"))));
    assert_eq!(finder, expected.unwrap());

    for (models, reason) in [
        ("model=open_router&backup=none", "Choose a model."),
        (
            "model=open_router+acme%2Ffree&backup=none",
            "Choose a model.",
        ),
        ("model=groq+x&backup=none", "Choose a model."),
        (
            "model=open_router+acme%2Fcoder&backup=open_router+acme%2Fcoder",
            "The backup must differ",
        ),
    ] {
        let body = panel.step_form("find", models).await;
        let refused = panel.refused(find, &body).await;
        assert!(refused.contains(reason), "{models}");
    }

    let models = "model=mesh_api+reviewer&backup=none";
    sqlx::query(
        "INSERT INTO provider_models (provider, id, name, is_on)
         VALUES ('mesh_api', 'reviewer', 'Reviewer', true) ON CONFLICT DO NOTHING",
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    let step = panel.step_form("find", models).await;
    panel.send(find, &step).await;
    panel.send(switch, "off=acme%2Fcoder").await;
    assert!(
        panel
            .page(&format!("{page}/remove"))
            .await
            .contains("deletes the key")
    );
    let gone = panel.send(&format!("{page}/remove"), "").await;
    assert_eq!(gone, "/settings/providers?done=removed");
    assert_eq!(panel.leads(page).await, "/settings/providers");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_saved_key_wins_over_the_environment_which_comes_back_when_it_is_removed(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, url| {
        app.env_keys = env_keys(url, Some(OTHER_KEY));
    })
    .await;
    let page = "/settings/open_router";
    let shown = panel.page(page).await;
    assert!(shown.contains("From .env") && shown.contains("abcd"));
    assert!(!shown.contains("/remove") && shown.contains("Switch off"));
    assert_eq!(panel.leads(&format!("{page}/remove")).await, page);

    let refused = panel
        .refused(&format!("{page}/key"), "key=sk-or-v1-this-one-is-wrong")
        .await;
    assert!(refused.contains("OpenRouter did not accept this key."));
    assert!(
        refused.contains("From .env"),
        "the working key was replaced"
    );
    let saved = panel
        .send(&format!("{page}/key"), &format!("key={KEY}"))
        .await;
    let shown = panel.page(&saved).await;
    assert!(shown.contains("wxyz") && !shown.contains("From .env"));

    let question = panel.page(&format!("{page}/remove")).await;
    assert!(question.contains("uses the key for OpenRouter from .env again"));
    panel.send(&format!("{page}/remove"), "").await;
    assert!(panel.page(page).await.contains("abcd"));
    panel.send(&format!("{page}/switch"), "switch=off").await;
    assert!(panel.page(page).await.contains("Switch on"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_a_secret_only_a_server_without_a_key_can_be_added(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, _| app.vault = None).await;
    let how = "set KNIGHTSABER_SECRET_KEY in .env and restart knightsaber";
    assert!(panel.page("/settings/providers").await.contains(how));
    let add = "/settings/add/open_router";
    let page = panel.page(add).await;
    assert!(page.contains(how) && !page.contains(r#"name="key""#));
    assert!(
        panel
            .refused(add, &format!("key={KEY}"))
            .await
            .contains(how)
    );

    let own = "/settings/add/own_server";
    let page = panel.page(own).await;
    assert!(page.contains("A local address is allowed."));
    for (address, reason) in [
        ("http%3A%2F%2F169.254.169.254%2Fv1", "is not allowed"),
        ("ftp%3A%2F%2Fmy-server", "Enter an address that starts with"),
        ("http%3A%2F%2Fme%3Apw%40my-server", "without a name"),
        // Nobody listens there.
        (
            "http%3A%2F%2F127.0.0.1%3A1%2Fv1",
            "Your server did not answer.",
        ),
    ] {
        let page = panel.refused(own, &format!("address={address}")).await;
        assert!(page.contains(reason), "{address}: {page}");
    }
    let address = format!("{}/own", panel.outside.uri());
    let address = address.replace(':', "%3A").replace('/', "%2F");
    panel.send(own, &format!("address={address}")).await;
    let page = panel.page("/settings/own_server").await;
    assert!(page.contains("local-coder") && page.contains("Server answered, just now"));
    // No list tells what it costs, so nobody can use it by accident.
    assert!(page.contains("No price known."));
}

/// Every step and its first model, without repeats.
async fn used_models(panel: &Panel) -> Vec<(GatewayKind, String)> {
    let settings = panel.settings().load().await.unwrap();
    let mut used: Vec<_> = CallStep::ALL
        .iter()
        .map(|step| settings.models(*step).first())
        .map(|choice| (choice.provider(), choice.model().to_owned()))
        .collect();
    used.dedup();
    used
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_first_provider_answers_all_prompts_and_a_later_one_changes_nothing(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, url| {
        let address = |name: &str| (name == "OPENROUTER_URL").then(|| url.to_owned());
        app.env_keys = EnvKeys::read(address).unwrap();
    })
    .await;
    let address = encoded(&format!("{}/own", panel.outside.uri()));
    let next = panel
        .send("/settings/add/own_server", &format!("address={address}"))
        .await;
    assert!(
        panel
            .page(&next)
            .await
            .contains("All prompts will use the models you tick")
    );
    panel.send(&next, "").await;
    let first = [(GatewayKind::OwnServer, "local-coder".to_owned())];
    assert_eq!(used_models(&panel).await, first);

    let next = panel
        .send("/settings/add/open_router", &format!("key={KEY}"))
        .await;
    assert!(
        !panel
            .page(&next)
            .await
            .contains("All prompts will use the models you tick")
    );
    panel.send(&next, "model=acme%2Fcoder").await;
    assert_eq!(used_models(&panel).await, first);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn prompts_use_what_was_ticked_at_the_first_provider(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, url| {
        let address = |name: &str| (name == "OPENROUTER_URL").then(|| url.to_owned());
        app.env_keys = EnvKeys::read(address).unwrap();
    })
    .await;
    let add = "/settings/add/open_router";
    let next = panel.send(add, &format!("key={KEY}")).await;
    // Left alone, it would be the stronger one.
    panel.send(&next, "model=acme%2Ffree").await;
    let ticked = (GatewayKind::OpenRouter, "acme/free".to_owned());
    assert_eq!(used_models(&panel).await, [ticked]);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_key_of_another_secret_has_to_be_entered_again(pool: PgPool) {
    let first = Panel::open(pool.clone()).await;
    first.add_open_router().await;
    drop(first);
    let panel = Panel::open_with(pool, |app, _| {
        let secret = "another secret that is long enough".into();
        app.vault = Some(knightsaber_server::Vault::new(&secret).unwrap());
    })
    .await;
    let unreadable = "The saved key for OpenRouter cannot be read. Enter it again.";
    assert!(panel.page("/").await.contains(unreadable));
    let page = "/settings/open_router";
    assert!(panel.page(page).await.contains("Key cannot be read"));
    panel
        .send(&format!("{page}/key"), &format!("key={KEY}"))
        .await;
    assert!(panel.page(page).await.contains("Connected"));
    assert!(!panel.page("/").await.contains(unreadable));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn going_live_is_asked_and_limits_must_fit_together(pool: PgPool) {
    let panel = Panel::open(pool).await;
    let asked = panel.send("/settings/mode", "mode=live").await;
    assert_eq!(panel.settings().load().await.unwrap().mode, Mode::Silent);
    assert!(
        panel
            .page(&asked)
            .await
            .contains("will post on every new pull request")
    );
    panel.send("/settings/mode", "mode=live_for_sure").await;
    assert_eq!(panel.settings().load().await.unwrap().mode, Mode::Live);
    panel.send("/settings/mode", "mode=silent").await;
    assert_eq!(panel.settings().load().await.unwrap().mode, Mode::Silent);

    let agent_setup = "/settings/proofs-and-rules";
    let low = "proof_usd=1&proof_minutes=30&reading_usd=0.5&runner=auto";
    panel.send(agent_setup, low).await;
    let before = panel.settings().load().await.unwrap();
    for (body, reason) in [
        (
            "daily_usd=1&review_usd=2",
            "cannot have a higher limit than a day",
        ),
        ("daily_usd=NaN&review_usd=1", "Enter an amount between"),
        ("daily_usd=5&review_usd=", "Enter an amount between"),
        ("daily_usd=5&review_usd=0.1", "Enter an amount between"),
    ] {
        let body = format!("{body}&answers_usd=1");
        let refused = panel.refused("/settings/limits", &body).await;
        assert!(refused.contains(reason), "{body}");
    }
    let body = "daily_usd=5&review_usd=1&answers_usd=0.1";
    let refused = panel.refused("/settings/limits", body).await;
    assert!(refused.contains("Enter an amount between"));
    assert_eq!(panel.settings().load().await.unwrap(), before);
    for (body, reason) in [
        (
            "proof_usd=1&proof_minutes=30&reading_usd=100000",
            "Enter an amount between",
        ),
        (
            "proof_usd=0&proof_minutes=30&reading_usd=1",
            "The limit for a proof has to",
        ),
        (
            "proof_usd=NaN&proof_minutes=30&reading_usd=1",
            "The limit for a proof has to",
        ),
        (
            "proof_usd=1&proof_minutes=30&reading_usd=",
            "Enter an amount between",
        ),
        (
            "proof_usd=1&proof_minutes=5&reading_usd=1",
            "between 10 and 120 whole minutes",
        ),
    ] {
        let body = format!("{body}&runner=auto");
        let refused = panel.refused(agent_setup, &body).await;
        assert!(refused.contains(reason), "{body}");
    }
    let saved = "proof_usd=2&proof_minutes=30&reading_usd=0.75&runner=auto";
    panel.send(agent_setup, saved).await;
    panel
        .send(
            "/settings/limits",
            "daily_usd=25&review_usd=1.5&answers_usd=0.75",
        )
        .await;
    // Both limits are checked against the day, whichever of them changes.
    let high = "proof_usd=2&proof_minutes=30&reading_usd=26&runner=auto";
    let refused = panel.refused(agent_setup, high).await;
    assert!(refused.contains("cannot have a higher limit than a day"));
    let low = "daily_usd=0.6&review_usd=0.5&answers_usd=0.5";
    let refused = panel.refused("/settings/limits", low).await;
    assert!(refused.contains("Lower it under Proofs and rules first."));
    let saved = panel.settings().load().await.unwrap();
    assert_eq!(saved.limits, Limits::new(25.0, 1.5).unwrap());
    for usd in [saved.reading_usd, saved.answers_usd] {
        assert!((usd - 0.75).abs() < f64::EPSILON);
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn home_starts_empty_and_shows_only_what_happened(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, _| app.env_keys = EnvKeys::default()).await;
    let home = panel.page("/").await;
    for expected in [
        "No reviews yet",
        "No provider yet. Add one to start reviewing.",
    ] {
        assert!(home.contains(expected), "{expected}");
    }
    sqlx::query(
        r#"INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                               title, author, findings, error, finished_at, created_at)
           VALUES (5, 9, 'acme/web', 7, 'a', 'main', 'saved', 'Draft <i>save', 'dev',
                   '[{"kind": "bug", "severity": "must_fix", "mark": "useful"},
                     {"kind": "bug", "severity": "should_fix", "mark": "wrong"},
                     {"kind": "minor", "severity": "suggestion"}]', NULL, now(), now()),
                  (5, 9, 'acme/web', 8, 'b', 'main', 'failed', NULL, NULL, '[]',
                   'the provider did not answer', now(), now() - interval '2 hours 10 minutes'),
                  (5, 9, 'acme/web', 9, 'c', 'main', 'saved', 'Long ago', 'dev', '[]', NULL,
                   now(), now() - interval '9 days')"#,
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    let home = panel.page("/").await;
    for expected in [
        "Draft &lt;i",
        "50%",
        "1 finding is not marked yet",
        "Pull request 8",
        "The provider did not answer",
        "2 of 3",
        "2 h ago",
        "Long ago",
        "No findings",
    ] {
        assert!(home.contains(expected), "{expected}: {home}");
    }
}

/// Everything from before providers could be set up goes on as it was.
#[sqlx::test(migrations = false)]
async fn an_older_server_keeps_its_settings_spending_and_calls(pool: PgPool) {
    MIGRATIONS.run_to(4, &pool).await.unwrap();
    for old in [
        "INSERT INTO spending VALUES (utc_today(), 'MeshAPI', 'reviewer', 1.25, 0.25),
                                     (utc_today(), 'Claude Platform', 'claude-x', 2, 0)",
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              gateways, finished_at)
         VALUES (5, 9, 'acme/web', 7, 'old', 'main', 'saved', '{OpenRouter,MeshAPI}', now())",
        "INSERT INTO reservations (review_id, gateway, model, usd) VALUES (1, 'MeshAPI', 'y', 3)",
    ] {
        sqlx::query(old).execute(&pool).await.unwrap();
    }
    MIGRATIONS.run(&pool).await.unwrap();
    let panel = Panel::open(pool).await;
    let page = panel.page("/settings/mesh_api").await;
    // The day may cost what the whole server could spend, so nothing stops that ran before.
    assert!(
        page.contains(r#"value="10000.00""#) && page.contains("$1.25"),
        "{page}"
    );
    let settings = panel.page("/settings/spending").await;
    assert!(settings.contains("Claude") && settings.contains("$3.25"));
    assert!(!settings.contains("cannot run"), "{settings}");
    assert!(
        panel
            .page("/reviews/1")
            .await
            .contains("OpenRouter, MeshAPI")
    );
    let held: String = sqlx::query_scalar("SELECT gateway FROM reservations")
        .fetch_one(&panel.pool)
        .await
        .unwrap();
    assert_eq!(held, "mesh_api");
}

/// Starts with MeshAPI for every step and OpenRouter as the backup of the finder.
async fn site_with_backup(pool: PgPool) -> Site {
    let fake = Fake::start().await;
    fake.world().open(7, "aaa", vec![file("a.py", "wrong()")]);
    fake.world().findings = findings(&[("a.py", "wrong()")]);
    let keys = env_keys(&fake.url, Some(OTHER_KEY));
    let site = Site::start_around(fake, pool, Mode::Live, |app| app.env_keys = keys).await;
    let store = SettingsStore::new(site.pool.clone());
    let mut settings = store.load().await.unwrap();
    let choice = |kind, model| ModelChoice::new(kind, model).unwrap();
    settings.finder = StepModels::try_from((
        choice(GatewayKind::MeshApi, "finder"),
        Some(choice(GatewayKind::OpenRouter, "backup-finder")),
    ))
    .unwrap();
    settings.verifier = models(GatewayKind::OpenRouter, "verifier");
    settings.summarizer = models(GatewayKind::OpenRouter, "summarizer");
    store.save(&settings).await.unwrap();
    sqlx::query(
        "INSERT INTO provider_models (provider, id, name, is_on) VALUES
             ('mesh_api', 'finder', 'finder', true),
             ('open_router', 'backup-finder', 'backup-finder', true),
             ('open_router', 'verifier', 'verifier', true),
             ('open_router', 'summarizer', 'summarizer', true)",
    )
    .execute(&site.pool)
    .await
    .unwrap();
    site
}

async fn spent_by(pool: &PgPool, gateway: &str) -> f64 {
    sqlx::query_scalar("SELECT COALESCE(sum(usd), 0) FROM spending WHERE gateway = $1")
        .bind(gateway)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn at_the_limit_of_a_provider_the_backup_answers_or_the_review_waits(pool: PgPool) {
    let site = site_with_backup(pool).await;
    let limit = async |waits: bool| {
        sqlx::query(
            "UPDATE providers SET day_usd = 0.5, waits_at_limit = $1 WHERE id = 'mesh_api'",
        )
        .bind(waits)
        .execute(&site.pool)
        .await
        .unwrap();
    };
    sqlx::query("INSERT INTO spending VALUES (utc_today(), 'mesh_api', 'finder', 0.5, 0)")
        .execute(&site.pool)
        .await
        .unwrap();
    limit(true).await;
    site.push("aaa").await;
    wait_until(async || {
        sqlx::query_scalar("SELECT over_limit FROM reviews")
            .fetch_one(&site.pool)
            .await
            .unwrap()
    })
    .await;
    assert!(site.fake.world().prompts.is_empty(), "a provider was asked");

    limit(false).await;
    assert_eq!(site.outcome("aaa").await, "posted");
    assert!((spent_by(&site.pool, "mesh_api").await - 0.5).abs() < 1e-9);
    assert!(spent_by(&site.pool, "open_router").await > 0.0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_model_that_the_key_may_not_use_is_named_and_the_backup_answers(pool: PgPool) {
    let site = site_with_backup(pool).await;
    site.fake.world().missing_model = Some("finder");
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let refused: Vec<(String, String)> =
        sqlx::query_as("SELECT provider, id FROM provider_models WHERE is_refused")
            .fetch_all(&site.pool)
            .await
            .unwrap();
    assert_eq!(refused, [("mesh_api".to_owned(), "finder".to_owned())]);
    let cookie = sign_in(&site.router).await;
    let page = async |url: &str| {
        let request = page_at(url, &cookie);
        text(site.router.clone().oneshot(request).await.unwrap()).await
    };
    let shown = page("/settings/mesh_api").await;
    assert!(shown.contains("Not available for this key"));
    let home = page("/").await;
    let problem = "Find, Sort and 2 more use finder, which MeshAPI does not offer for this key";
    assert!(home.contains(problem), "{home}");
}

//! Zero data retention, from the switch in the panel to what a review sends.

use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_server::{EnvKeys, MIGRATIONS, Mode, SettingsStore};
use serde_json::json;
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use crate::calls::StoredCall;
use crate::docs;
use crate::fake::{Fake, file};
use crate::faults::Site;
use crate::providers::Panel;
use crate::support::models;

const MODELS: [(CallStep, &str); 3] = [
    (CallStep::Find, "reviewer"),
    (CallStep::Verify, "verifier"),
    (CallStep::Summarize, "summarizer"),
];

/// A server that reviews through OpenRouter with the switch on, where `routes` are the models that
/// can be called without anything being kept.
async fn site(pool: PgPool, routes: &[&'static str]) -> Site {
    let fake = Fake::start().await;
    fake.world().zero_routes = routes.to_vec();
    let url = fake.url.clone();
    let site = Site::start_around(fake, pool.clone(), Mode::Live, |app| {
        app.env_keys = EnvKeys::default().with(GatewayKind::OpenRouter, "key", Some(&url));
    })
    .await;
    let store = SettingsStore::new(pool.clone());
    let mut settings = store.load().await.unwrap();
    settings.zero_retention.is_on = true;
    for (step, model) in MODELS {
        settings.share_models(step, models(GatewayKind::OpenRouter, model));
        sqlx::query(
            "INSERT INTO provider_models (provider, id, name, is_on)
             VALUES ('open_router', $1, $1, true)",
        )
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    }
    store.save(&settings).await.unwrap();
    site
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn every_call_of_a_review_demands_that_nothing_is_kept(pool: PgPool) {
    let site = site(pool, &["reviewer", "verifier", "summarizer"]).await;
    docs::open(&site, "aaa", true);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let calls = StoredCall::all(&site.pool).await;
    for step in [
        "find",
        "sort",
        "summarize",
        "extract_rules",
        "check_comments",
    ] {
        assert!(calls.iter().any(|call| call.step == step), "{step}");
    }
    let world = site.fake.world();
    assert!(world.model_calls.len() >= calls.len());
    for call in &world.model_calls {
        assert_eq!(call["provider"]["zdr"], true, "{call}");
        assert_eq!(call["provider"]["only"], json!(["strict"]), "{call}");
    }
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn without_a_route_nothing_is_sent_and_the_pull_request_says_so(pool: PgPool) {
    let site = site(pool, &["verifier", "summarizer"]).await;
    site.fake
        .world()
        .open(7, "aaa", vec![file("a.py", "wrong()")]);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "failed");
    site.no_check_is_left_spinning().await;
    let world = site.fake.world();
    assert!(world.model_calls.is_empty());
    let check = world.checks.last().unwrap();
    assert_eq!(check.title, "Not reviewed");
    assert!(
        check.text.contains("promise not to keep it"),
        "{}",
        check.text
    );
}

const LIST: &str = "/settings/providers";
const SWITCH: &str = "/settings/zero-retention";

#[sqlx::test(migrator = "MIGRATIONS")]
async fn the_panel_marks_models_without_a_route_and_asks_only_when_it_is_on(pool: PgPool) {
    let panel = Panel::open(pool).await;
    Mock::given(method("GET"))
        .and(path("/endpoints/zdr"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{
            "model_id": "acme/free", "tag": "strict", "safety_retention": false,
            "supported_parameters": ["response_format", "structured_outputs", "max_tokens"],
        }]})))
        .expect(1)
        .mount(&panel.outside)
        .await;
    panel.add_open_router().await;
    let list = format!("{LIST}?models=open_router");
    let off = panel.page(&list).await;
    assert!(off.contains("Zero data retention"));
    assert!(!off.contains("No zero retention") && !off.contains("Asked for on every call"));

    panel.send(SWITCH, "is_on=true").await;
    let on = panel.page(&list).await;
    assert!(on.contains("Asked for on every call"));
    assert_eq!(on.matches("No zero retention").count(), 1);
    let page = panel.page("/settings/open_router").await;
    // The other one is `acme/new`.
    assert_eq!(page.matches("No zero retention").count(), 2);
    assert!(
        panel
            .page("/settings/add/open_router/models")
            .await
            .contains("No zero retention")
    );

    panel.send(SWITCH, "is_on=false").await;
    assert!(!panel.page(&list).await.contains("No zero retention"));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn an_account_is_only_used_once_someone_says_that_it_has_it(pool: PgPool) {
    let panel = Panel::open(pool).await;
    let address = format!("{}/own", panel.outside.uri());
    let add = "/settings/add/own_server";
    panel.send(add, &format!("address={address}")).await;
    panel.send(&format!("{add}/limits"), "day=5&month=50").await;
    let confirm = "/settings/own_server/retention";

    panel.send(SWITCH, "is_on=true").await;
    assert!(panel.page(LIST).await.contains("Not confirmed, not used"));
    let back = panel
        .send(confirm, &format!("has_it=true&back={LIST}"))
        .await;
    assert_eq!(back, format!("{LIST}?done=saved"));
    let html = panel.page(LIST).await;
    assert!(html.contains("Confirmed by you, not checked"));

    // It was said about this server and no other one.
    Mock::given(method("GET"))
        .and(path("/other/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&panel.outside)
        .await;
    let other = format!("address={}/other", panel.outside.uri());
    panel.send("/settings/own_server/key", &other).await;
    assert!(panel.page(LIST).await.contains("Not confirmed, not used"));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_provider_that_knows_better_is_believed(pool: PgPool) {
    let panel = Panel::open_with(pool, |app, url| {
        let key = "xai-0123456789-wxyz";
        app.env_keys = EnvKeys::default().with(GatewayKind::Xai, key, Some(url));
    })
    .await;
    let says = |value: &str| {
        Mock::given(method("GET"))
            .and(path("/api-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({}))
                    .insert_header("x-zero-data-retention", value),
            )
    };
    says("false").mount(&panel.outside).await;
    panel.send(SWITCH, "is_on=true").await;
    let confirm = "/settings/xai/retention";
    let html = panel.refused(confirm, "has_it=true").await;
    assert!(html.contains("xAI says that your account does not have zero data retention"));
    assert!(
        panel
            .page(LIST)
            .await
            .contains("Your account keeps data, not used")
    );

    let now = says("true").with_priority(1);
    now.mount(&panel.outside).await;
    panel.send(confirm, "has_it=true").await;
    assert!(
        panel
            .page(LIST)
            .await
            .contains("Confirmed by you, not checked")
    );
}

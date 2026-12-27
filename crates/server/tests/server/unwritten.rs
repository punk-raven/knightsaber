//! Rules that nobody wrote down, from the button in the panel to a review that uses one.

use std::time::Duration;

use axum::http::header::LOCATION;
use axum::http::{Method, StatusCode};
use knightsaber_llm::Price;
use knightsaber_server::SettingsStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::types::Json;
use tower::ServiceExt;

use crate::admin::form;
use crate::fake::{Trouble, World};
use crate::knowledge::{Panel, number, write};

const RULE: &str = "Every route checks access through require_access.";
const OPEN: &str = "SELECT count(*) FROM unwritten_rules WHERE NOT is_settled";

fn proposal() -> Value {
    json!({
        "rule": RULE, "area": "access", "applies_to": ["src/**"], "about": r"@router\.",
        "keeps": "require_access", "within": "statement",
    })
}

/// Twelve routes in `src` that check the access and one that does not.
fn guarded(world: &mut World, branch: &str) {
    let route = |name: &str, guard: &str| {
        format!("@router.get(\"/{name}\")\ndef {name}(user={guard}):\n    return load(user)\n\n\n")
    };
    let guard = "require_access()";
    for number in 0..6 {
        let path = format!("src/orders{number}.py");
        let text = route("a", guard) + &route("b", guard);
        write(world, branch, &[(&path, &text)]);
    }
    write(world, branch, &[("src/old.py", &route("old", "None"))]);
    world.unwritten = json!([proposal()]);
}

async fn start(pool: PgPool) -> Panel {
    Panel::start_with(pool, |world| guarded(world, "main")).await
}

pub async fn set_price(pool: &PgPool, model: &str, price: &Price) {
    let result = sqlx::query("UPDATE provider_models SET own_price = $2 WHERE id = $1")
        .bind(model)
        .bind(Json(price))
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(result.rows_affected(), 1, "{model} is not known");
}

impl Panel {
    /// Agrees to the price and returns how the search ended.
    async fn search(&self) -> String {
        let next = self.post("search", "repo=9&place=9").await;
        assert_eq!(next, "/agent-setup/knowledge?repo=9");
        self.reading_ends(9).await
    }

    async fn suggested(&self) -> String {
        let id = number(&self.site.pool, "SELECT max(id) FROM unwritten_rules").await;
        format!("unwritten/{id}")
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_rule_is_found_shown_with_its_places_and_used_only_after_add(pool: PgPool) {
    let panel = start(pool).await;
    let html = panel.page().await;
    assert!(html.contains("Find unwritten rules"), "{html}");
    let (_, html) = panel.get("/agent-setup/knowledge/search?repo=9").await;
    for part in ["Find unwritten rules in acme/web?", "$100.00", "Find rules"] {
        assert!(html.contains(part), "{part} is missing in {html}");
    }
    assert_eq!(panel.world().rule_prompts.len(), 0, "asking costs nothing");

    assert_eq!(panel.search().await, "done");
    let page = format!("/agent-setup/knowledge/{}?repo=9", panel.suggested().await);
    let (_, list) = panel.get("/agent-setup/knowledge?repo=9&show=ask").await;
    let (_, detail) = panel.get(&page).await;
    for (html, part) in [
        (&list, "Suggested"),
        (&list, "acme/web · 12 of 13 places"),
        (&list, "Needs an answer 1"),
        (&list, "Looked for unwritten rules just now: 1 suggestion."),
        (&detail, RULE),
        (&detail, "12 places follow it, 1 does not."),
        (
            &detail,
            "https://github.com/acme/web/blob/main/src/old.py#L1",
        ),
        (
            &detail,
            "https://github.com/acme/web/blob/main/src/orders0.py#L1",
        ),
        (&detail, "Dismiss"),
    ] {
        assert!(html.contains(part), "{part} is missing in {html}");
    }
    let before = panel.review("before").await;
    assert!(!before.contains("require_access"), "{before}");

    let add = format!("kind=rule&name=Access&text={RULE}&repos=acme/web&folders=src/**");
    let next = panel
        .post(&format!("{}?repo=9", panel.suggested().await), &add)
        .await;
    assert!(next.contains("/agent-setup/knowledge/own/"), "{next}");
    assert_eq!(number(&panel.site.pool, OPEN).await, 0);
    let after = panel.review("after").await;
    assert!(after.contains(RULE), "{after}");

    // It is written down now.
    assert_eq!(panel.search().await, "done");
    assert_eq!(number(&panel.site.pool, OPEN).await, 0);
    let html = panel.page().await;
    assert!(
        html.contains("nothing new that the code clearly follows"),
        "{html}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_dismissed_rule_does_not_come_back_in_other_words(pool: PgPool) {
    let panel = start(pool).await;
    assert_eq!(panel.search().await, "done");
    let dismiss = format!("{}/dismiss?repo=9", panel.suggested().await);
    panel.post(&dismiss, "").await;
    assert_eq!(number(&panel.site.pool, OPEN).await, 0);

    let mut other = proposal();
    other["rule"] = "Handlers are guarded.".into();
    for rules in [json!([proposal()]), json!([other])] {
        panel.world().unwritten = rules;
        panel.world().rule_prompts.clear();
        assert_eq!(panel.search().await, "done");
        assert_eq!(number(&panel.site.pool, OPEN).await, 0);
        let world = panel.world();
        assert_eq!(world.rule_prompts.len(), 1, "no second look is paid for");
        assert!(world.rule_prompts[0].contains(&format!("Known rules:\n- {RULE}")));
    }
    let review = panel.review("later").await;
    assert!(!review.contains("require_access"), "{review}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_cancelled_search_suggests_nothing_and_never_runs_twice_at_once(pool: PgPool) {
    let panel = start(pool).await;
    let slow = Trouble::Slow(Duration::from_secs(60));
    panel
        .world()
        .go_wrong(Method::POST, "/chat/completions", 1, slow);
    tokio::join!(
        panel.post("search", "repo=9"),
        panel.post("search", "repo=9"),
        panel.post("read", "repo=9"),
    );
    let asked = async || panel.world().rule_prompts.len() == 1;
    panel.site.until("the model is asked", asked).await;
    let count = "SELECT count(*) FROM rule_readings";
    assert_eq!(number(&panel.site.pool, count).await, 1);
    // Whichever came first, the other one cannot begin.
    let html = panel.page().await;
    assert!(html.contains("Cancel the reading"), "{html}");
    assert!(!html.contains("Find unwritten rules"), "{html}");
    panel.post("cancel", "repo=9").await;
    assert_eq!(panel.reading_ends(9).await, "cancelled");

    let slow = Trouble::Slow(Duration::from_secs(60));
    panel.world().rule_prompts.clear();
    panel
        .world()
        .go_wrong(Method::POST, "/chat/completions", 1, slow);
    panel.post("search", "repo=9").await;
    panel.site.until("the model is asked", asked).await;
    let html = panel.page().await;
    assert!(html.contains("Looking for unwritten rules"), "{html}");
    panel.post("cancel", "repo=9").await;
    assert_eq!(panel.reading_ends(9).await, "cancelled");
    let html = panel.page().await;
    assert!(
        html.contains("was cancelled, so it suggests nothing"),
        "{html}"
    );
    assert_eq!(number(&panel.site.pool, OPEN).await, 0);
    assert_eq!(panel.search().await, "done");
    assert_eq!(number(&panel.site.pool, OPEN).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_spending_limit_ends_a_search_and_its_calls_are_in_the_logs(pool: PgPool) {
    let panel = start(pool).await;
    let store = SettingsStore::new(panel.site.pool.clone());
    let mut settings = store.load().await.unwrap();
    settings.reading_usd = 1.0;
    store.save(&settings).await.unwrap();
    set_price(&panel.site.pool, "verifier", &Price::flat(1.5, 7.5)).await;
    let (_, html) = panel.get("/agent-setup/knowledge/search?repo=9").await;
    let price = "It costs about $0.21 and never more than $1.00.";
    assert!(html.contains(price), "{html}");
    panel.world().reported_cost = Some(0.9);
    assert_eq!(panel.search().await, "partial");
    // The first call was paid, and there was nothing left for the second look.
    assert_eq!(panel.world().rule_prompts.len(), 1);
    assert_eq!(number(&panel.site.pool, OPEN).await, 0);
    let html = panel.page().await;
    assert!(
        html.contains("but only in part") && html.contains("$1.00"),
        "{html}"
    );

    panel.world().reported_cost = Some(0.1);
    assert_eq!(panel.search().await, "done");
    // The call that the limit refused is recorded too, with that reason.
    let answered = "SELECT step FROM model_calls WHERE problem IS NULL
                    ORDER BY reading_id, offset_ms, id";
    let steps: Vec<String> = sqlx::query_scalar(answered)
        .fetch_all(&panel.site.pool)
        .await
        .unwrap();
    assert_eq!(
        steps,
        ["find_unwritten", "find_unwritten", "check_unwritten"]
    );
    let last = number(&panel.site.pool, "SELECT max(id) FROM rule_readings").await;
    let (_, html) = panel.get(&format!("/logs/reading/{last}")).await;
    for part in [
        "Unwritten rules",
        "Find unwritten rules",
        "Check unwritten rules",
        "$0.20",
    ] {
        assert!(html.contains(part), "{part} is missing in {html}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_search_of_an_empty_repository_costs_nothing(pool: PgPool) {
    let panel = Panel::start_with(pool, |world| {
        world.tree.clear();
        world.unwritten = json!([proposal()]);
    })
    .await;
    assert_eq!(panel.search().await, "done");
    assert_eq!(panel.world().rule_prompts.len(), 0);
    let html = panel.page().await;
    assert!(
        html.contains("nothing new that the code clearly follows"),
        "{html}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_search_and_a_reading_leave_each_other_alone(pool: PgPool) {
    let panel = Panel::start_with(pool, |world| {
        guarded(world, "main");
        guarded(world, "api");
        world.repos = vec![(9, "acme/web"), (8, "acme/api")];
    })
    .await;
    panel.post("read", "repo=9").await;
    assert_eq!(panel.reading_ends(9).await, "done");
    assert_eq!(panel.search().await, "done");
    let html = panel.page().await;
    assert!(html.contains("Read just now from 1 file."), "{html}");
    assert!(
        html.contains("Looked for unwritten rules just now"),
        "{html}"
    );
    // Dismissing it for one repository says nothing about the other.
    let dismiss = format!("{}/dismiss?repo=9", panel.suggested().await);
    panel.post(&dismiss, "").await;
    panel.post("search", "repo=8").await;
    assert_eq!(panel.reading_ends(8).await, "done");
    let of_api = "SELECT count(*) FROM unwritten_rules WHERE NOT is_settled AND repo_id = 8";
    assert_eq!(number(&panel.site.pool, of_api).await, 1);
    let (_, html) = panel.get("/agent-setup/knowledge?repo=8").await;
    assert!(html.contains("acme/api · 12 of 13 places"), "{html}");
    assert!(!panel.page().await.contains("12 of 13 places"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_an_admin_on_the_page_itself_can_search_or_decide(pool: PgPool) {
    let panel = start(pool).await;
    assert_eq!(panel.search().await, "done");
    let suggested = panel.suggested().await;
    let router = &panel.site.router;
    for action in ["search", &suggested, &format!("{suggested}/dismiss")] {
        let url = format!("/agent-setup/knowledge/{action}");
        let body = "repo=9&kind=rule&name=a&text=b";
        let forged = form(&url, &panel.cookie, "cross-site", body);
        let forged = router.clone().oneshot(forged).await.unwrap();
        assert_eq!(forged.status(), StatusCode::FORBIDDEN, "{action}");
        let anonymous = form(&url, "", "same-origin", body);
        let anonymous = router.clone().oneshot(anonymous).await.unwrap();
        assert_eq!(anonymous.headers()[LOCATION], "/sign-in", "{action}");
    }
    assert_eq!(number(&panel.site.pool, OPEN).await, 1);
    let count = "SELECT count(*) FROM rule_readings";
    assert_eq!(number(&panel.site.pool, count).await, 1);
    let unknown = form(
        "/agent-setup/knowledge/search",
        &panel.cookie,
        "same-origin",
        "repo=123",
    );
    let unknown = router.clone().oneshot(unknown).await.unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

//! Rule packs, from the switch in the panel to a finding that names its rule.

use axum::http::StatusCode;
use axum::http::header::LOCATION;
use knightsaber_server::SettingsStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::form;
use crate::fake::{file, findings};
use crate::knowledge::Panel;

const PACK: &str = "/agent-setup/knowledge/packs/go";
const RULE: &str = "Copy a slice or map before keeping one";

/// Reviews a new Go file and returns what the finder was sent.
async fn review(panel: &Panel, head: &str) -> String {
    let line = format!("s.items = {head}");
    let changed = vec![file("src/c.go", &line)];
    panel.world().open(7, head, changed);
    panel.site.push(head).await;
    assert_eq!(panel.site.outcome(head).await, "posted");
    panel.world().prompts.last().unwrap().clone()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_pack_is_off_and_shows_what_is_in_it_until_an_admin_switches_it_on(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let list = panel.page().await;
    assert!(list.contains("Rule packs") && list.contains("Rule pack · 10 rules"));
    let (status, html) = panel.get(PACK).await;
    assert_eq!(status, StatusCode::OK);
    for part in [
        RULE,
        "go/shared-slice-or-map",
        "Both sides then hold the same memory",
        "return slices.Clone(c.items)",
        "It does not report names, the order of imports",
        "Use this pack",
    ] {
        assert!(html.contains(part), "{part} is missing in {html}");
    }
    let before = review(&panel, "before").await;
    assert!(!before.contains("Rule pack"), "{before}");

    let back = panel
        .post("packs/go/switch", &format!("switch=on&back={PACK}"))
        .await;
    assert!(back.starts_with(PACK), "{back}");
    assert!(panel.get(PACK).await.1.contains("Stop using"));
    let (_, used) = panel.get("/agent-setup/knowledge?show=used").await;
    assert!(used.contains("Rule pack · 10 rules"), "{used}");
    let on = review(&panel, "on").await;
    assert!(on.contains("\nRule packs:\nGo (for *.go"), "{on}");
    assert!(on.contains(&format!("\n1. {RULE}")), "{on}");
    // Not for a file of another language.
    let other = panel.review("other").await;
    assert!(!other.contains("Rule pack"), "{other}");

    panel.post("packs/go/switch", "switch=off").await;
    let after = review(&panel, "after").await;
    assert_eq!(after.replace("after", "before"), before);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_finding_names_the_pack_and_keeps_the_id_of_its_rule(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let pool = &panel.site.pool;
    sqlx::query(
        "INSERT INTO own_knowledge (repos, kind, title, text, patterns)
         VALUES ('[]', 'rule', 'Refunds', 'Two people sign a refund.', '{}')",
    )
    .execute(pool)
    .await
    .unwrap();
    panel.post("packs/go/switch", "switch=on").await;
    {
        let mut world = panel.world();
        world.findings = findings(&[("src/c.go", "s.items = one")]);
        // The own rule has the first number.
        world.rule_breaks = json!([{"finding": 1, "rule": 2}]);
    }
    let prompt = review(&panel, "one").await;
    let own = prompt.find("\n1. Two people sign a refund.").unwrap();
    let pack = prompt.find(&format!("\n2. {RULE}")).unwrap();
    assert!(own < pack, "{prompt}");

    let named = format!("Breaks a rule of the pack \"Go\": {RULE}");
    {
        let world = panel.world();
        let comment = world.inline.last().unwrap()["body"].as_str().unwrap();
        let to_fix = "It breaks this rule of the rule pack \"Go\": Copy a slice";
        assert!(comment.contains(to_fix), "{comment}");
        for text in [comment, &world.summaries.last().unwrap().1] {
            assert!(text.contains(&named), "{text}");
            assert!(text.contains("`go/shared-slice-or-map`"), "{text}");
        }
    }
    let (id, claim): (i64, i32) =
        sqlx::query_as("SELECT id, claim FROM reviews ORDER BY id DESC LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    let (_, html) = panel.get(&format!("/reviews/{id}/findings")).await;
    assert!(html.contains("go/shared-slice-or-map"), "{html}");

    // It can be marked like any other finding.
    let url = format!("/marks?review={id}&tab=findings&item=findings-0");
    let body = format!("review={id}&claim={claim}&list=findings&position=0&mark=wrong");
    let request = form(&url, &panel.cookie, "same-origin", &body);
    let marked = panel.site.router.clone().oneshot(request).await.unwrap();
    assert_eq!(marked.status(), StatusCode::SEE_OTHER);
    let stored: Value = sqlx::query_scalar("SELECT findings -> 0 FROM reviews WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored["mark"], "wrong");
    assert_eq!(stored["rule"]["pack_rule"], "go/shared-slice-or-map");
    assert_eq!(stored["rule"]["source"], "Go");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_an_admin_can_switch_a_pack_and_only_one_that_exists(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let send = async |pack: &str, cookie: &str, site: &str| {
        let url = format!("/agent-setup/knowledge/packs/{pack}/switch");
        let request = form(&url, cookie, site, "switch=on");
        panel.site.router.clone().oneshot(request).await.unwrap()
    };
    let forged = send("go", &panel.cookie, "cross-site").await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    let anonymous = send("go", "", "same-origin").await;
    assert_eq!(anonymous.headers()[LOCATION], "/sign-in");
    let unknown = send("cobol", &panel.cookie, "same-origin").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let settings = SettingsStore::new(panel.site.pool.clone());
    assert!(settings.load().await.unwrap().packs.is_empty());
}

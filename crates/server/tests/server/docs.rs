//! Pull requests whose rules or comments do not fit the code, from the webhook to the comment.

use axum::http::StatusCode;
use knightsaber_server::SettingsStore;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, sign_in};
use crate::calls::StoredCall;
use crate::fake::file;
use crate::faults::Site;

const RULE: &str = "- Handlers call a service.";

/// Opens a pull request that adds a rule and a comment, in a repository with three handlers.
fn open(site: &Site, head: &str, in_archive: bool) {
    let mut world = site.fake.world();
    let comment = "wait(6)  # five seconds";
    let own = if in_archive { "AGENTS.md" } else { "OTHER.txt" };
    for (path, line) in [
        (own, RULE),
        ("src/a.py", "service.get()"),
        ("src/b.py", "db.get()"),
        ("src/c.py", "db.put()"),
    ] {
        let place = (head.to_owned(), path.to_owned());
        world.tree.insert(place, format!("{line}\n"));
    }
    let files = vec![file("AGENTS.md", RULE), file("src/d.py", comment)];
    world.open(7, head, files);
    world.findings = json!([]);
    world.rules = json!([{
        "file": 1, "quote": "Handlers call a service.", "rule": "Handlers call a service.",
        "question": "Is it so?", "topic": "architecture", "applies_to": ["src/**"],
        "kind": "review", "enforced_by": null,
    }]);
    world.searches = json!([{"rule": 1, "patterns": [r"service\.", r"^db\."], "is_ban": false}]);
    let verdicts = (1..).zip(["follows", "breaks", "breaks"]);
    let places = verdicts.map(
        |(place, verdict)| json!({"place": place, "reason": "", "line": 0, "verdict": verdict}),
    );
    let places: Vec<_> = places.collect();
    world.judgement = json!([{"rule": 1, "places": places, "outdated": false, "summary": ""}]);
    world.mismatches = json!([{
        "text": 1, "words": "five seconds", "proof": "wait(6)", "kind": "unit",
        "title": "The wait is longer", "explanation": "The code waits for 6.",
        "example": "A caller gives up too early.", "harm": "other",
    }]);
    let decisions = [1, 2].map(
        |number| json!({"finding": number, "reason": "", "tier": "comment", "same_cause_as": null}),
    );
    world.triage = json!({"ranking": [], "decisions": decisions});
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn rules_and_comments_that_do_not_fit_the_code_get_a_comment(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    open(&site, "aaa", true);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    {
        let world = site.fake.world();
        let text = |path: &str| {
            let mut comments = world.inline.iter();
            let comment = comments.find(|comment| comment["path"] == path);
            let comment =
                comment.unwrap_or_else(|| panic!("{:?} {:?}", world.inline, world.summaries));
            comment["body"].as_str().unwrap().to_owned()
        };
        let rule = text("AGENTS.md");
        for part in ["1 of 3 places", "src/b.py:1", "src/c.py:1"] {
            assert!(rule.contains(part), "{rule}");
        }
        assert!(text("src/d.py").contains("The wait is longer"));
    }
    let calls = StoredCall::all(&site.pool).await;
    for step in [
        "extract_rules",
        "weigh_rules",
        "check_comments",
        "doubt_comments",
    ] {
        assert!(calls.iter().any(|call| call.step == step), "{step}");
    }
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM rules")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0, "a rule of a pull request is not learned");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_rule_file_that_could_not_be_compared_is_named(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    open(&site, "aaa", false);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let note = "AGENTS.md was not compared with the code: its rules could not be read.";
    assert_eq!(site.notes("aaa").await, [note]);
    let world = site.fake.world();
    let summary = &world.summaries.last().unwrap().1;
    let line = "not compared with the code: `AGENTS.md` (its rules could not be read).";
    assert!(summary.contains(line), "{summary}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_check_that_is_switched_off_says_nothing(pool: PgPool) {
    let site = Site::with_finding(pool.clone()).await;
    let cookie = sign_in(&site.router).await;
    for body in ["rules=false", "comments=false", "comments=true"] {
        let switch = form("/settings/checks", &cookie, "same-origin", body);
        let response = site.router.clone().oneshot(switch).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{body}");
    }
    let stored = SettingsStore::new(pool).load().await.unwrap().docs;
    assert!(!stored.rules && stored.comments);

    open(&site, "aaa", true);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let world = site.fake.world();
    let paths: Vec<_> = world.inline.iter().map(|own| &own["path"]).collect();
    assert_eq!(paths, ["src/d.py"]);
}

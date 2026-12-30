//! The look at the change that decides which findings are worth reading.

use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{page_at, sign_in, text};
use crate::calls::StoredCall;
use crate::fake::{file, findings};
use crate::faults::Site;
use crate::support::triage;

const FIRST: &str = "charge(order.total * 2)";
const SECOND: &str = "log(order.id)";

async fn site(pool: PgPool) -> Site {
    let site = Site::with_finding(pool).await;
    {
        let mut world = site.fake.world();
        world.open(7, "aaa", vec![file("a.py", FIRST), file("b.py", SECOND)]);
        world.findings = findings(&[("a.py", FIRST), ("b.py", SECOND)]);
        for finding in world.findings.as_array_mut().unwrap() {
            finding["severity"] = "should_fix".into();
        }
        world.verdicts = json!([1, 2].map(|number| {
            json!({
                "finding": number, "ruling": "confirmed", "impact": "low", "proof": "",
                "reason": "Seen.",
            })
        }));
        world.triage = triage(&["drop", "comment"]);
        world.weights = Some(json!([
            {"finding": 1, "same_as": null, "reason": "Doubles every charge.", "chance": 95},
            {"finding": 2, "same_as": null, "reason": "Only a log line.", "chance": 5},
        ]));
    }
    site
}

fn commented(site: &Site) -> Vec<String> {
    let world = site.fake.world();
    let paths = world.inline.iter().map(|comment| &comment["path"]);
    paths
        .map(|path| path.as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_what_is_likely_to_be_fixed_is_told_and_the_panel_says_why(pool: PgPool) {
    let site = site(pool).await;
    assert_eq!(site.review("aaa").await, "posted");
    assert_eq!(commented(&site), ["a.py"]);
    let sent = site.fake.world().weigh_prompts.clone();
    let [sent] = &sent[..] else {
        panic!("{sent:?}");
    };
    for part in [FIRST, SECOND, "1. a.py:1-1", "2. b.py:1-1"] {
        assert!(sent.contains(part), "{part} {sent}");
    }
    let cookie = sign_in(&site.router).await;
    let page = page_at("/reviews/1/findings", &cookie);
    let page = text(site.router.clone().oneshot(page).await.unwrap()).await;
    assert!(page.contains("Only a log line."), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn switched_off_the_sorting_decides_alone(pool: PgPool) {
    let site = site(pool).await;
    let cookie = sign_in(&site.router).await;
    let page = page_at("/agent-setup/prompts", &cookie);
    let page = text(site.router.clone().oneshot(page).await.unwrap()).await;
    assert!(page.contains("Weigh the findings"), "{page}");
    sqlx::query("UPDATE settings SET data = jsonb_set(data, '{off}', '[\"weigh_findings\"]')")
        .execute(&site.pool)
        .await
        .unwrap();
    assert_eq!(site.review("aaa").await, "posted");
    assert_eq!(commented(&site), ["b.py"]);
    let calls = StoredCall::all(&site.pool).await;
    assert!(calls.iter().all(|call| call.step != "weigh_findings"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_a_usable_answer_the_sorting_decides_and_the_review_says_so(pool: PgPool) {
    let site = site(pool).await;
    site.fake.world().weights = Some(json!("no list"));
    assert_eq!(site.review("aaa").await, "posted");
    assert_eq!(commented(&site), ["b.py"]);
    let note = "The findings were not weighed against the change, because the model gave no usable \
                answer.";
    assert_eq!(site.notes("aaa").await, [note]);
}

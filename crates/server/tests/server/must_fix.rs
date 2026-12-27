//! The last look at findings that would stop a merge, and the label they get in the end.

use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{page_at, sign_in, text};
use crate::calls::StoredCall;
use crate::fake::{file, findings};
use crate::faults::Site;
use crate::prompts::site_with_prompt;
use crate::support::triage;

const LINE: &str = "charge(order.total * 2)";
const REASON: &str = "Every buyer pays twice.";
const INSIDERS: &str = "Only people who may do the same anyway can cause it.";

/// Facts that make a finding stop the merge.
fn facts(number: usize) -> Value {
    json!({
        "finding": number, "proof": LINE, "reason": REASON, "set_off_by": "normal_use",
        "harm": "money", "limit": "nothing", "affects": "product",
    })
}

fn confirmed(impact: &str) -> Value {
    json!([{
        "finding": 1, "ruling": "confirmed", "impact": impact, "proof": LINE, "reason": "Seen.",
    }])
}

/// Opens a pull request with a finding that the check confirms and the sorting would stop at.
async fn stopped(pool: PgPool, severity: &str, facts: Value) -> Site {
    let site = Site::with_finding(pool).await;
    {
        let mut world = site.fake.world();
        world.open(7, "aaa", vec![file("a.py", LINE)]);
        world.findings = findings(&[("a.py", LINE)]);
        world.findings[0]["severity"] = severity.into();
        world.verdicts = confirmed("high");
        world.triage = triage(&["stop"]);
        world.facts = facts;
    }
    site
}

async fn reviewed(site: &Site) -> Value {
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    stored(site, "aaa").await
}

async fn stored(site: &Site, head: &str) -> Value {
    let findings: Value = sqlx::query_scalar("SELECT findings FROM reviews WHERE head_sha = $1")
        .bind(head)
        .fetch_one(&site.pool)
        .await
        .unwrap();
    findings[0].clone()
}

async fn panel(site: &Site) -> String {
    let cookie = sign_in(&site.router).await;
    let page = page_at("/reviews/1/findings", &cookie);
    text(site.router.clone().oneshot(page).await.unwrap()).await
}

/// Everything that people see on GitHub has to say the same.
fn assert_told_as(site: &Site, label: &str) {
    let world = site.fake.world();
    let [comment] = &world.inline[..] else {
        panic!("{:?}", world.inline);
    };
    let comment = comment["body"].as_str().unwrap();
    let summary = &world.summaries.last().unwrap().1;
    let (other, verdict) = match label {
        "Must fix" => ("Should fix", "1 finding must be fixed before merging."),
        _ => ("Must fix", "1 finding is worth fixing before merging."),
    };
    for text in [comment, summary] {
        assert!(text.contains(label) && !text.contains(other), "{text}");
        assert!(
            !text.contains(REASON) && !text.contains("stopper"),
            "{text}"
        );
    }
    assert!(summary.contains(verdict), "{summary}");
}

async fn asked(site: &Site) -> usize {
    let calls = StoredCall::all(&site.pool).await;
    let own = calls.iter().filter(|call| call.step == "doubt_must_fix");
    own.count()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn what_only_insiders_can_set_off_does_not_stop_a_merge(pool: PgPool) {
    let mut insiders = facts(1);
    insiders["set_off_by"] = "with_rights".into();
    let site = stopped(pool, "must_fix", json!([insiders])).await;
    let finding = reviewed(&site).await;
    assert_eq!(finding["severity"], "should_fix");
    assert_eq!(finding["label_reason"], INSIDERS);
    assert_told_as(&site, "Should fix");
    assert!(site.notes("aaa").await.is_empty());

    let page = panel(&site).await;
    let line = format!("Not a merge stopper. {INSIDERS}");
    assert!(page.contains(&line), "{page}");
    assert!(page.contains("Check Must fix again"), "{page}");
    let told = site.fake.world().fact_prompts[0].clone();
    for part in ["1. a.py:1-1", "Wrong total", LINE] {
        assert!(told.contains(part), "{part} {told}");
    }

    // The next commit leaves its code alone, so nobody asks again.
    {
        let mut world = site.fake.world();
        let listed = vec![file("a.py", LINE), file("b.py", "fine()")];
        world.open(7, "bbb", listed);
        world.findings = json!([]);
    }
    site.push("bbb").await;
    assert_eq!(site.outcome("bbb").await, "posted");
    let later = stored(&site, "bbb").await;
    assert_eq!(later["carried"], true);
    for name in ["severity", "label_reason", "calls"] {
        assert_eq!(later[name], finding[name], "{name}");
    }
    assert_eq!(asked(&site).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn proven_harm_stops_a_merge_whatever_the_finder_called_it(pool: PgPool) {
    let site = stopped(pool, "should_fix", json!([facts(1)])).await;
    assert_eq!(reviewed(&site).await["severity"], "must_fix");
    assert_told_as(&site, "Must fix");
    let page = panel(&site).await;
    let line = format!("Merge stopper. {REASON}");
    assert!(page.contains(&line), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_made_up_proof_stops_no_merge(pool: PgPool) {
    let mut made_up = facts(1);
    made_up["proof"] = "charge_everyone_twice()".into();
    let site = stopped(pool, "must_fix", json!([made_up])).await;
    assert_eq!(reviewed(&site).await["severity"], "should_fix");
    assert_told_as(&site, "Should fix");
    let page = panel(&site).await;
    let line = "Not a merge stopper. The shown code does not prove it.";
    assert!(page.contains(line), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_a_usable_answer_the_label_stays_and_the_review_is_posted(pool: PgPool) {
    let site = stopped(pool, "must_fix", json!("no list")).await;
    let finding = reviewed(&site).await;
    assert_eq!(finding["severity"], "must_fix");
    assert_eq!(finding["label_reason"], Value::Null);
    assert_told_as(&site, "Must fix");
    let note = "Not every \"Must fix\" label was checked again, because the model gave no usable \
                answer.";
    assert_eq!(site.notes("aaa").await, [note]);
    let world = site.fake.world();
    assert!(
        world
            .summaries
            .last()
            .unwrap()
            .1
            .contains("was checked again")
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn nobody_is_asked_when_nothing_would_stop_the_merge(pool: PgPool) {
    let site = stopped(pool, "must_fix", json!([facts(1)])).await;
    site.fake.world().verdicts = confirmed("low");
    let finding = reviewed(&site).await;
    assert_eq!(finding["severity"], "should_fix");
    assert_eq!(finding["label_reason"], Value::Null);
    assert_eq!(asked(&site).await, 0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn what_a_custom_prompt_finds_never_stops_a_merge(pool: PgPool) {
    let site = site_with_prompt(pool).await;
    {
        let mut world = site.fake.world();
        world.open(7, "aaa", vec![file("web/form.html", LINE)]);
        world.custom_findings = findings(&[("web/form.html", LINE)]);
        world.verdicts = confirmed("high");
        world.triage = triage(&["stop"]);
        world.facts = json!([facts(1)]);
    }
    let finding = reviewed(&site).await;
    assert!(finding["prompt"].is_string(), "{finding}");
    assert_eq!(finding["severity"], "should_fix");
    assert_eq!(asked(&site).await, 0);
}

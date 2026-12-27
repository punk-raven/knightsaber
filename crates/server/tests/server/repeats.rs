//! Later reviews of a pull request, which say nothing twice and look at what changed.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, page_at, sign_in, text as text_of};
use crate::fake::file;
use crate::faults::Site;
use crate::support::{opened, triage};

const PATH: &str = "till.py";

/// Forty lines, of which each says something else.
fn till(changed: &[usize]) -> String {
    let line = |number| {
        let word = if changed.contains(&number) {
            "new"
        } else {
            "old"
        };
        format!("{word}_step({number})\n")
    };
    (1..=40).map(line).collect()
}

/// Lets pull request 7 add this file at a new commit.
fn open(site: &Site, head: &str, text: &str) {
    let mut world = site.fake.world();
    world.tree.insert((head.into(), PATH.into()), text.into());
    let added: String = text.lines().map(|line| format!("+{line}\n")).collect();
    let count = text.lines().count();
    let mut listed = file(PATH, head);
    listed["patch"] = format!("@@ -0,0 +1,{count} @@\n{added}").into();
    listed["blob"] = text.into();
    world.open(7, head, vec![listed]);
}

fn problem(text: &str, line: usize, severity: &str, title: &str) -> Value {
    json!({
        "path": PATH, "start_line": line, "end_line": line, "severity": severity,
        "category": "reliability", "title": title, "explanation": format!("{title}, always."),
        "example": "", "evidence": text.lines().nth(line - 1).unwrap(), "replacement": null,
    })
}

fn verdict(number: usize, ruling: &str, impact: &str, proof: &str) -> Value {
    json!({"finding": number, "ruling": ruling, "impact": impact, "proof": proof, "reason": "Seen."})
}

fn compared(number: usize, same_as: Option<usize>, because_of_change: bool) -> Value {
    json!({
        "finding": number, "reason": "Seen.", "same_as": same_as,
        "because_of_change": because_of_change,
    })
}

async fn stored(site: &Site, head: &str, list: &str) -> Vec<Value> {
    let query = format!("SELECT {list} FROM reviews WHERE head_sha = $1");
    let list: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(head)
        .fetch_one(&site.pool)
        .await
        .unwrap();
    list.as_array().unwrap().clone()
}

fn titles(findings: &[Value]) -> Vec<&str> {
    let titles = findings.iter().map(|finding| finding["title"].as_str());
    titles.map(Option::unwrap).collect()
}

/// Reviews the file once, with an open finding, one that a person marks as wrong, and one that the
/// check refutes.
async fn reviewed_once(pool: PgPool) -> Site {
    let site = Site::with_finding(pool).await;
    let text = till(&[]);
    open(&site, "aaa", &text);
    {
        let mut world = site.fake.world();
        world.findings = json!([
            problem(&text, 5, "should_fix", "The till stays open"),
            problem(&text, 10, "should_fix", "The receipt is lost"),
            problem(&text, 15, "should_fix", "The drawer can jam"),
        ]);
        world.verdicts = json!([
            verdict(1, "confirmed", "low", ""),
            verdict(2, "confirmed", "low", ""),
            verdict(3, "refuted", "low", "old_step(15)"),
        ]);
    }
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    assert_eq!(site.fake.world().inline.len(), 2);

    let cookie = sign_in(&site.router).await;
    let (id, claim): (i64, i32) = sqlx::query_as("SELECT id, claim FROM reviews")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let findings = stored(&site, "aaa", "findings").await;
    let position = titles(&findings)
        .iter()
        .position(|title| *title == "The receipt is lost")
        .unwrap();
    let url = format!("/marks?review={id}&tab=findings&item=findings-{position}");
    let body = format!("review={id}&claim={claim}&list=findings&position={position}&mark=wrong");
    let marked = site
        .router
        .clone()
        .oneshot(form(&url, &cookie, "same-origin", &body));
    assert_eq!(marked.await.unwrap().status(), StatusCode::SEE_OTHER);
    site
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_second_review_tells_only_what_is_new_and_matters(pool: PgPool) {
    let site = reviewed_once(pool).await;
    let text = till(&[20]);
    open(&site, "bbb", &text);
    {
        let mut world = site.fake.world();
        // The finder quotes other lines this time, so nothing but the meaning is the same.
        world.findings = json!([
            problem(&text, 30, "must_fix", "Every sale is stored twice"),
            problem(&text, 6, "should_fix", "Nobody closes the till"),
            problem(&text, 11, "should_fix", "A receipt can go missing"),
            problem(&text, 16, "should_fix", "A stuck drawer is ignored"),
            problem(&text, 20, "should_fix", "The new step has no limit"),
            problem(&text, 35, "should_fix", "The log can grow"),
        ]);
        let harm = |number| if number == 1 { "high" } else { "low" };
        let verdicts = (1..=6).map(|number| verdict(number, "confirmed", harm(number), ""));
        world.verdicts = verdicts.collect();
        let tiers = [
            "stop", "comment", "comment", "comment", "comment", "comment",
        ];
        world.triage = triage(&tiers);
        // The one that a person marked follows the six new ones.
        world.triage["decisions"][2]["same_cause_as"] = 7.into();
        world.compared = json!([
            compared(1, None, false),
            compared(2, Some(1), false),
            compared(3, None, false),
            compared(4, Some(2), false),
            compared(5, None, true),
            compared(6, None, false),
        ]);
    }
    site.push("bbb").await;
    assert_eq!(site.outcome("bbb").await, "posted");

    let findings = stored(&site, "bbb", "findings").await;
    let expected = [
        "The till stays open",
        "Every sale is stored twice",
        "The new step has no limit",
    ];
    assert_eq!(titles(&findings), expected);
    let dropped = stored(&site, "bbb", "dropped").await;
    let causes: Vec<_> = dropped
        .iter()
        .map(|own| own["cause"].as_str().unwrap())
        .collect();
    assert_eq!(causes, ["answered", "known", "known", "late"]);
    assert_eq!(dropped[0]["reason"], "Marked in the panel.");
    assert_eq!(
        dropped[1]["reason"],
        "Same as \"The till stays open\". Seen."
    );

    let id: i64 = sqlx::query_scalar("SELECT id FROM reviews WHERE head_sha = 'bbb'")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let cookie = sign_in(&site.router).await;
    let url = format!("/reviews/{id}");
    let page = site.router.clone().oneshot(page_at(&url, &cookie));
    let page = text_of(page.await.unwrap()).await;
    for part in [
        "2 new, 1 still open, 1 gone",
        "1 possible problem that somebody has already decided about.",
        "2 possible problems that an earlier review already told or left out.",
        "1 possible problem that came up late, in code that did not change",
    ] {
        assert!(page.contains(part), "{part} {page}");
    }

    let world = site.fake.world();
    assert_eq!(world.inline.len(), 4, "two from each review");
    let summary = &world.summaries.last().unwrap().1;
    assert!(
        summary.contains("1 less important finding was left out."),
        "{summary}"
    );
    let asked = world.prompts.last().unwrap();
    assert!(
        asked.contains("Changed since the last review:\ntill.py: 20\n"),
        "{asked}"
    );
    let sorted = world.sort_prompts.last().unwrap();
    for part in [
        "1) till.py:5 (still open) The till stays open: The till stays open, always.",
        "7. till.py (Reliability, decided)\nThe receipt is lost\n",
        "2) till.py:15 (left out) The drawer can jam: Seen.",
        "=== till.py ===\n+    20 | new_step(20)\n",
    ] {
        assert!(sorted.contains(part), "{part} {sorted}");
    }
    assert!(!world.sort_prompts[0].contains("Earlier findings"));
}

/// Pushes a change of line 20, after which the finder also names a small problem in line 35. Tells
/// whether the author hears of that one.
async fn is_late_one_told(site: &Site, base: &str) -> bool {
    let text = till(&[20]);
    open(site, "bbb", &text);
    {
        let mut world = site.fake.world();
        world.pulls.get_mut(&7).unwrap().base = base.into();
        world.findings = json!([problem(&text, 35, "should_fix", "The log can grow")]);
        world.verdicts = json!([verdict(1, "confirmed", "low", "")]);
        world.compared = json!([compared(1, None, false)]);
    }
    let mut event = opened("bbb");
    event["pull_request"]["base"]["ref"] = base.into();
    assert_eq!(site.event(&event).await, StatusCode::ACCEPTED);
    assert_eq!(site.outcome("bbb").await, "posted");
    let findings = stored(site, "bbb", "findings").await;
    titles(&findings).contains(&"The log can grow")
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_small_problem_in_old_code_is_not_told_later(pool: PgPool) {
    let site = reviewed_once(pool).await;
    assert!(!is_late_one_told(&site, "main").await);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn another_base_branch_makes_all_code_new(pool: PgPool) {
    let site = reviewed_once(pool).await;
    assert!(is_late_one_told(&site, "release").await);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_file_is_new_when_its_reviewed_version_is_gone(pool: PgPool) {
    let site = reviewed_once(pool).await;
    site.fake.world().tree.clear();
    assert!(is_late_one_told(&site, "main").await);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_file_that_the_first_review_did_not_reach_is_new(pool: PgPool) {
    let site = reviewed_once(pool).await;
    sqlx::query("UPDATE reviews SET reviewed_files = '{}'")
        .execute(&site.pool)
        .await
        .unwrap();
    assert!(is_late_one_told(&site, "main").await);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_third_review_knows_what_the_second_left_out(pool: PgPool) {
    let site = reviewed_once(pool).await;
    assert!(!is_late_one_told(&site, "main").await);
    let text = till(&[20, 25]);
    open(&site, "ccc", &text);
    site.fake.world().compared = json!([compared(1, Some(2), false)]);
    site.push("ccc").await;
    assert_eq!(site.outcome("ccc").await, "posted");

    let dropped = stored(&site, "ccc", "dropped").await;
    assert_eq!(dropped[0]["cause"], "known", "{dropped:?}");
    assert_eq!(
        titles(&stored(&site, "ccc", "findings").await),
        ["The till stays open"]
    );
    let world = site.fake.world();
    let sorted = world.sort_prompts.last().unwrap();
    assert!(
        sorted.contains("2) till.py:35 (left out) The log can grow:"),
        "{sorted}"
    );
    assert!(world.prompts.last().unwrap().contains("till.py: 25\n"));
    assert_eq!(world.inline.len(), 2, "nothing new was posted");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_open_finding_that_a_person_rejects_leaves_the_summary(pool: PgPool) {
    let site = reviewed_once(pool).await;
    {
        let mut world = site.fake.world();
        world.findings = json!([]);
        let pull = world.pulls.get_mut(&7).unwrap();
        pull.head = "bbb".into();
        pull.files.push(file("notes.py", "fine()"));
        pull.changed_files = 2;
    }
    site.push("bbb").await;
    assert_eq!(site.outcome("bbb").await, "posted");
    let world = site.fake.world();
    let summary = &world.summaries.last().unwrap().1;
    assert!(summary.contains("The till stays open") && !summary.contains("The receipt is lost"));
}

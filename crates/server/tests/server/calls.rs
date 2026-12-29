//! What is stored about the calls of a review, whatever happens to it.

use axum::http::Method;
use knightsaber_server::MIGRATIONS;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::fake::{Trouble, file, findings};
use crate::faults::Site;

#[derive(Debug, sqlx::FromRow)]
pub struct StoredCall {
    pub id: i64,
    pub claim: i32,
    pub step: String,
    pub part: Option<i32>,
    pub turns: i32,
    pub cost_usd: f64,
    pub problem: Option<String>,
    pub asked_again: Option<String>,
}

impl StoredCall {
    pub async fn all(pool: &PgPool) -> Vec<Self> {
        sqlx::query_as("SELECT * FROM model_calls ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }
}

async fn stored_findings(pool: &PgPool, head_sha: &str) -> Value {
    sqlx::query_scalar("SELECT findings FROM reviews WHERE head_sha = $1")
        .bind(head_sha)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_keeps_its_calls_and_every_finding_names_its_own(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    site.fake.world().reported_cost = Some(0.5);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");

    let calls = StoredCall::all(&site.pool).await;
    let id_of = |step: &str| {
        let mut of_step = calls.iter().filter(|call| call.step == step);
        let id = of_step.next().unwrap().id;
        assert!(of_step.next().is_none(), "{calls:?}");
        id
    };
    let expected = json!({
        "found_by": id_of("find"), "verified_by": id_of("verify"), "sorted_by": id_of("sort"),
        "doubted_by": null,
    });
    let findings = stored_findings(&site.pool, "aaa").await;
    assert_eq!(findings[0]["calls"], expected);
    assert_eq!(findings[0]["example"], "A cart of $10 costs $10.");
    id_of("summarize");
    id_of("check_guides");
    assert_eq!(calls.len(), 5);
    assert_eq!(calls.iter().map(|call| call.cost_usd).sum::<f64>(), 2.5);

    let known: (String, String, String, String, bool) =
        sqlx::query_as("SELECT title, author, head_ref, base_ref, is_partial FROM reviews")
            .fetch_one(&site.pool)
            .await
            .unwrap();
    let expected = ["Add totals", "dev", "totals", "main"].map(str::to_owned);
    assert_eq!([known.0, known.1, known.2, known.3], expected);
    assert!(!known.4);

    // The next commit leaves the finding alone, so it still names the calls that found it.
    let world = || site.fake.world();
    let listed = vec![file("a.py", "wrong()"), file("b.py", "fine()")];
    world().open(7, "bbb", listed);
    world().findings = self::findings(&[]);
    site.push("bbb").await;
    assert_eq!(site.outcome("bbb").await, "posted");
    let later = stored_findings(&site.pool, "bbb").await;
    assert_eq!(later[0]["carried"], true, "{later}");
    assert_eq!(later[0]["calls"], findings[0]["calls"]);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn failed_and_repeated_calls_are_counted_and_quote_nobody(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    let down = Trouble::Refuse(503, vec![], "secret words of the provider");
    // Three are asked at once and each is tried three times, so the search for bugs fails for sure.
    site.fake
        .world()
        .go_wrong(Method::POST, "/chat/completions", 9, down);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");

    let calls = StoredCall::all(&site.pool).await;
    let failed: Vec<_> = calls.iter().filter(|call| call.problem.is_some()).collect();
    assert!(!failed.is_empty(), "{calls:?}");
    for call in &failed {
        assert_eq!(call.problem.as_deref(), Some("provider_error"));
        assert!(call.turns > 1, "{call:?}");
    }
    let turns: i32 = calls.iter().map(|call| call.turns).sum();
    let answered = calls.iter().filter(|call| call.problem.is_none()).count();
    let lost = usize::try_from(turns).unwrap() - answered;
    // A question that was given up when another one failed leaves no record.
    assert!((1..=9).contains(&lost), "{calls:?}");
    assert!(calls.iter().any(|call| call.claim > 1), "{calls:?}");
    let rows: Vec<String> = sqlx::query_scalar("SELECT row_to_json(c)::text FROM model_calls c")
        .fetch_all(&site.pool)
        .await
        .unwrap();
    for text in ["secret words", "wrong()", "Wrong total", "Drops tax"] {
        assert!(!rows.concat().contains(text), "{rows:?}");
    }
}

#[sqlx::test(migrations = false)]
async fn a_review_from_before_calls_were_recorded_is_continued(pool: PgPool) {
    MIGRATIONS.run_to(3, &pool).await.unwrap();
    let old = r#"INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref,
                                      status, findings, reviewed_files, finished_at)
        VALUES (5, 9, 'acme/web', 7, 'old', 'main', 'posted',
                '[{"fingerprint": "f", "kind": "minor", "uncertain": false, "path": "gone.py",
                   "start_line": 1, "end_line": 1, "severity": "suggestion",
                   "category": "design", "title": "Old", "explanation": "e", "example": "",
                   "carried": false, "calls": {}, "advisories": []}]', '{}', now())"#;
    sqlx::query(old).execute(&pool).await.unwrap();
    MIGRATIONS.run(&pool).await.unwrap();

    let site = Site::with_finding(pool).await;
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    assert_eq!(StoredCall::all(&site.pool).await.len(), 5);
    let findings = stored_findings(&site.pool, "aaa").await;
    assert_eq!(findings[0]["title"], "Wrong total");
}

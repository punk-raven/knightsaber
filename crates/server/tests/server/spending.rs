//! What a server may spend, and what it does once that is spent.

use axum::http::StatusCode;
use futures_util::future::join_all;
use knightsaber_server::{Limits, Mode};
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, open_page, sign_in};
use crate::fake::{Trouble, file, findings};
use crate::faults::{Site, wait_until};
use crate::knowledge::number;
use crate::support::{change, opened};

async fn set_limits(pool: &PgPool, daily_usd: f64, review_usd: f64) {
    let limits = Limits::new(daily_usd, review_usd).unwrap();
    change(pool, |settings| settings.limits = limits).await;
}

/// What was spent today, of it estimated, and what is still set aside.
async fn spent(pool: &PgPool) -> (f64, f64, f64) {
    sqlx::query_as(
        "SELECT COALESCE(sum(usd), 0), COALESCE(sum(estimated_usd), 0),
                COALESCE((SELECT sum(usd) FROM reservations), 0)
         FROM spending WHERE day = (now() AT TIME ZONE 'UTC')::date",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_reached_daily_limit_is_shown_and_waited_for_without_using_up_attempts(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    site.fake.world().reported_cost = Some(1.0);
    set_limits(&site.pool, 20.0, 20.0).await;
    sqlx::query(
        "INSERT INTO spending VALUES ((now() AT TIME ZONE 'UTC')::date, 'x', 'y', 19.9, 0)",
    )
    .execute(&site.pool)
    .await
    .unwrap();
    site.push("aaa").await;
    let waits = async || {
        let row: Option<(f64, i32)> = sqlx::query_as(
            "SELECT extract(epoch FROM available_at - (date_trunc('day', now(), 'UTC')
                        + interval '1 day'))::float8, attempts
             FROM reviews WHERE status = 'queued' AND over_limit",
        )
        .fetch_optional(&site.pool)
        .await
        .unwrap();
        // Shortly after midnight, but not all in the same second.
        row.is_some_and(|(late, attempts)| (-2.0..=602.0).contains(&late) && attempts == 0)
    };
    wait_until(waits).await;
    let check = site.fake.world().checks[0].clone();
    assert_eq!(check.status, "in_progress");
    assert_eq!(check.title, "Waiting, daily spending limit reached");
    assert!(site.fake.world().prompts.is_empty());

    // The next day.
    sqlx::query("UPDATE spending SET day = day - 1")
        .execute(&site.pool)
        .await
        .unwrap();
    assert_eq!(site.outcome("aaa").await, "posted");
    assert_eq!(site.last_check(), "Reviewed");
    // Summary, finder, guides, verifier, triage and the look at the change.
    assert_eq!(spent(&site.pool).await, (6.0, 0.0, 0.0));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn parallel_reviews_do_not_overshoot_the_daily_limit(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    // Every call costs nearly as much as the most it could. One about guides could not cost as much.
    site.fake.world().reported_cost = Some(1.6);
    set_limits(&site.pool, 10.0, 10.0).await;
    change(&site.pool, |settings| settings.packs.clear()).await;
    let events = (1..=12).map(|number| {
        let head = format!("head-{number}");
        site.fake
            .world()
            .open(number, &head, vec![file("a.py", "wrong()")]);
        let mut event = opened(&head);
        event["number"] = number.into();
        event
    });
    let events: Vec<_> = events.collect();
    join_all(events.iter().map(|event| site.event(event))).await;
    wait_until(async || {
        let busy = "SELECT count(*) FROM reviews WHERE finished_at IS NULL AND NOT over_limit";
        number(&site.pool, busy).await == 0
    })
    .await;
    let (total, _, held) = spent(&site.pool).await;
    assert!((8.0..=10.0).contains(&total), "spent {total}");
    assert!(held.abs() < 1e-9, "{held} is still set aside");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn one_huge_change_cannot_use_up_the_day(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    site.fake.world().reported_cost = Some(1.0);
    set_limits(&site.pool, 100.0, 5.0).await;
    let line = format!("huge(\"{}\")", "x".repeat(15_000));
    let files = (0..20).map(|n| file(&format!("f{n}.py"), &line)).collect();
    site.fake.world().open(7, "aaa", files);
    site.fake.world().pulls.get_mut(&7).unwrap().changed_files = 100;
    assert_eq!(site.review("aaa").await, "posted");
    let (total, ..) = spent(&site.pool).await;
    assert!(total <= 5.0, "spent {total}");
    let summary = site.fake.world().summaries[0].1.clone();
    assert!(
        summary.contains("the spending limit for one review was reached"),
        "{summary}"
    );
    let notes: Vec<String> = sqlx::query_scalar("SELECT unnest(notes) FROM reviews")
        .fetch_all(&site.pool)
        .await
        .unwrap();
    let unread = " not searched for bugs: for 80, GitHub does not list them; for ";
    let (total, why) = notes[0].split_once(unread).expect(&notes[0]);
    assert!(why.ends_with(", the spending limit for one review was reached."));
    let total = total.split(' ').next().unwrap();
    let paid = why.split(',').next().unwrap();
    let sum = 80 + paid.parse::<usize>().unwrap();
    assert_eq!(total.parse::<usize>().unwrap(), sum, "{notes:?}");
    let (top, _) = summary.split_once("<details").unwrap();
    assert!(top.contains(&notes[0]), "{summary}");
    let id: i64 = sqlx::query_scalar("SELECT id FROM reviews")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let cookie = sign_in(&site.router).await;
    let page = open_page(&site.router, &cookie, &format!("/reviews/{id}")).await;
    let (head, _) = page.split_once("rv-tabs").unwrap();
    assert!(head.contains(&notes[0]), "{head}");

    // Too little for even one call.
    set_limits(&site.pool, 100.0, 0.5).await;
    site.fake.world().open(7, "bbb", vec![file("b.py", "b()")]);
    assert_eq!(site.review("bbb").await, "failed");
    assert_eq!(site.last_check(), "Not reviewed, spending limit");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_failed_verifier_does_not_make_the_finder_work_again(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    site.fake.world().verdicts = json!("odd");
    // Postgres does not take this character.
    site.fake.world().findings[0]["explanation"] = json!("Drops \0 tax.");
    site.push("aaa").await;
    wait_until(async || {
        sqlx::query_scalar("SELECT error IS NOT NULL AND status = 'queued' FROM reviews")
            .fetch_one(&site.pool)
            .await
            .unwrap()
    })
    .await;
    site.fake.world().verdicts = json!([]);
    assert_eq!(site.outcome("aaa").await, "posted");
    assert_eq!(site.review_count(), 1);
    assert_eq!(
        site.fake.world().prompts.len(),
        1,
        "the finder was paid twice"
    );
    let kept: bool = sqlx::query_scalar("SELECT found IS NOT NULL FROM reviews")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert!(!kept, "code is kept after the review");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn calls_of_a_dead_worker_count_at_their_full_price(pool: PgPool) {
    sqlx::query(
        "INSERT INTO reservations (review_id, gateway, model, usd, made_at) VALUES
             (1, 'x', 'y', 2, now() - interval '11 minutes'),
             (1, 'x', 'y', 3, now() - interval '11 minutes'),
             (1, 'x', 'y', 4, now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    let site = Site::start(pool, Mode::Silent).await;
    wait_until(async || spent(&site.pool).await == (5.0, 5.0, 4.0)).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_unreported_price_is_estimated_and_a_lost_answer_counts_too(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    site.fake.world().findings = findings(&[]);
    // What a lost answer costs depends on the model, so it has to be the same one every time.
    site.fake
        .world()
        .next_call_goes_wrong("reviewer", Trouble::LoseReply);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let (total, estimated, held) = spent(&site.pool).await;
    // One lost answer at the full price of about 1.60, and three tiny ones by the table.
    assert!((1.6..1.7).contains(&total), "spent {total}");
    assert!((total - estimated).abs() < 1e-9);
    assert!(held.abs() < 1e-9);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_raised_limit_continues_at_once_what_waits_for_tomorrow(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    sqlx::query("INSERT INTO spending VALUES ((now() AT TIME ZONE 'UTC')::date, 'x', 'y', 19, 0)")
        .execute(&site.pool)
        .await
        .unwrap();
    set_limits(&site.pool, 19.0, 19.0).await;
    site.push("aaa").await;
    wait_until(async || {
        sqlx::query_scalar("SELECT over_limit FROM reviews")
            .fetch_one(&site.pool)
            .await
            .unwrap()
    })
    .await;
    let settings = "daily_usd=100&review_usd=50&answers_usd=1";
    let cookie = sign_in(&site.router).await;
    let save = form("/settings/limits", &cookie, "same-origin", settings);
    let saved = site.router.clone().oneshot(save).await.unwrap();
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    // Without the help of [`Site::until`], which makes waiting reviews due.
    wait_until(async || site.status("aaa").await.as_deref() == Some("posted")).await;
}

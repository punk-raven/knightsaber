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
use crate::strangers::{ASK, comment, comment_on};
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

    // Whoever asks again gets the rest, until nothing is left that a limit has kept out.
    assert!(top.contains("comment /review"), "{summary}");
    let read =
        "SELECT count(DISTINCT path) FROM reviews, jsonb_object_keys(reviewed_files) AS path";
    let mut files = number(&site.pool, read).await;
    assert!(files < 20, "{files}");
    site.fake
        .world()
        .people
        .insert("dev".into(), "write".into());
    // How many files one review gets read depends on the speed of the machine, but it is never none.
    for request in 1..=20 {
        let rounds = "SELECT count(*) FROM reviews WHERE status = 'posted'";
        let before = number(&site.pool, rounds).await;
        comment_on(&site, &comment(request, 7, "dev", ASK)).await;
        wait_until(async || number(&site.pool, rounds).await == before + 1).await;
        let now = number(&site.pool, read).await;
        assert!(now > files, "{now} files after {files}");
        files = now;
        if files == 20 {
            break;
        }
    }
    assert_eq!(files, 20);
    let twice = "SELECT count(*) - count(DISTINCT finding ->> 'fingerprint')
                 FROM reviews, jsonb_array_elements(findings) AS finding
                 WHERE finding -> 'carried' IS DISTINCT FROM 'true'";
    assert_eq!(number(&site.pool, twice).await, 0);
    let summary = site.fake.world().summaries[0].1.clone();
    assert!(!summary.contains("comment /review"), "{summary}");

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
async fn calls_of_a_dead_worker_count_at_what_they_probably_cost(pool: PgPool) {
    sqlx::query(
        "INSERT INTO reservations (review_id, gateway, model, usd, likely_usd, made_at) VALUES
             (1, 'x', 'y', 2, NULL, now() - interval '31 minutes'),
             (1, 'x', 'y', 30, 3, now() - interval '31 minutes'),
             (1, 'x', 'y', 4, 1, now() - interval '21 minutes')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let site = Site::start(pool, Mode::Silent).await;
    wait_until(async || spent(&site.pool).await == (5.0, 5.0, 4.0)).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_goes_on_at_once_after_a_restart(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    set_limits(&site.pool, 100.0, 5.0).await;
    site.push("aaa").await;
    site.outcome("aaa").await;
    let (before, ..) = spent(&site.pool).await;
    // Its worker died in the middle of calls that hold all of its limit.
    let died = "WITH died AS (
                    UPDATE reviews SET status = 'queued', finished_at = NULL, spent_usd = 0,
                                       available_at = now() RETURNING id)
                INSERT INTO reservations (review_id, gateway, model, usd, likely_usd)
                SELECT id, 'x', 'y', 5, 0.5 FROM died";
    sqlx::query(died).execute(&site.pool).await.unwrap();
    let began = std::time::Instant::now();
    wait_until(async || {
        let ended = "SELECT count(*) FROM reviews WHERE status = 'posted'";
        number(&site.pool, ended).await == 1
    })
    .await;
    assert!(began.elapsed() < std::time::Duration::from_secs(60));
    let (total, _, held) = spent(&site.pool).await;
    assert!(held.abs() < 1e-9, "{held} is still set aside");
    assert!((0.5..1.5).contains(&(total - before)), "{before} {total}");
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
    // One lost answer at a quarter of the full price of 1.60, and three tiny ones by the table.
    assert!((0.4..0.45).contains(&total), "spent {total}");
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

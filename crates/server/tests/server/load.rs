use std::time::{Duration, Instant};

use axum::http::StatusCode;
use futures_util::{StreamExt, stream};
use knightsaber_server::Mode;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{TestServer, WEBHOOK_SECRET, opened, webhook};

const EVENTS: i64 = 5_000;
const AT_ONCE: usize = 200;

/// Run with `cargo test --release -p knightsaber-server -- --ignored --nocapture burst`.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
#[ignore = "measures speed, so it needs a release build and a quiet machine"]
async fn a_burst_of_webhooks_is_accepted_and_every_review_runs_once(
    _: PgPoolOptions,
    options: PgConnectOptions,
) {
    let pool = PgPoolOptions::new()
        .max_connections(20)
        .connect_with(options)
        .await
        .unwrap();
    let server = TestServer::start(pool.clone(), Mode::Silent).await;
    server.any_closed_pull_request().await;

    let started = Instant::now();
    let mut waits: Vec<Duration> = stream::iter(0..EVENTS)
        .map(|number| {
            let mut event = opened(&format!("commit-{number}"));
            event["number"] = number.into();
            let request = webhook(&event, WEBHOOK_SECRET);
            let server = &server;
            async move {
                let sent = Instant::now();
                assert_eq!(server.send(request).await.status(), StatusCode::ACCEPTED);
                sent.elapsed()
            }
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    let accepted_in = started.elapsed();
    while unfinished(&pool).await > 0 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let finished_in = started.elapsed();

    let claims: Vec<i32> = sqlx::query_scalar("SELECT DISTINCT claim FROM reviews")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(claims, [1], "a review was claimed more than once");
    waits.sort_unstable();
    println!(
        "accepted {:.0}/s, p50 {:?}, p99 {:?}; reviews ended at {:.0}/s",
        waits.len() as f64 / accepted_in.as_secs_f64(),
        waits[waits.len() / 2],
        waits[waits.len() * 99 / 100],
        waits.len() as f64 / finished_in.as_secs_f64(),
    );
}

async fn unfinished(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM reviews WHERE finished_at IS NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

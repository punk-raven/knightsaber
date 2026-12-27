//! Proofs that nobody asked for.

use super::*;

const OTHER: &str = "cccccccccccccccccccccccccccccccccccccccc";

async fn switch_on(pool: &PgPool) {
    store_settings(pool, json!({"automatic": {"is_on": true}})).await;
}

/// Stores that a commit was pushed some minutes ago and reviewed at once.
async fn reviewed(pool: &PgPool, head: &str, minutes: i32) {
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, title,
                              status, created_at, available_at, finished_at)
         SELECT 5, 9, 'acme/web', 7, $1, 'main', 'Show the total', 'posted', at, at, at
         FROM (SELECT now() - make_interval(mins => $2) AS at) AS pushed",
    )
    .bind(head)
    .bind(minutes)
    .execute(pool)
    .await
    .unwrap();
}

async fn number(pool: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(pool).await.unwrap()
}

/// Every proof that ended, with why it did not start.
async fn problems(pool: &PgPool) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT head_sha, result ->> 'problem' FROM proofs WHERE status = 'done'")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Longer than the server takes to look twice for proofs to start.
async fn a_while() {
    tokio::time::sleep(Duration::from_secs(11)).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_reviewed_change_is_proven_by_itself_and_only_once(pool: PgPool) {
    switch_on(&pool).await;
    let mut hub = Hub::new(runner(good));
    hub.reviews = true;
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    let mut event = opened(HEAD);
    event["repository"]["id"] = json!(9);
    let answer = site.send(webhook(&event, WEBHOOK_SECRET)).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    let ended = crate::support::outcome(&pool, HEAD).await;
    assert_eq!(ended, "posted");
    // Somebody could still be pushing.
    a_while().await;
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 0);

    let quiet = "UPDATE reviews SET created_at = created_at - interval '6 minutes',
                                    available_at = available_at - interval '6 minutes'";
    sqlx::query(quiet).execute(&pool).await.unwrap();
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
    let comment = site.last_comment();
    assert!(comment.contains("started by itself"), "{comment}");
    let cookie = sign_in(&site.router).await;
    let page = site.send(get("/agent-setup/proofs/results", &cookie)).await;
    let page = text(page).await;
    assert!(page.contains("by itself"), "{page}");

    a_while().await;
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 1);
    // Asking for one still works, and does not count.
    site.ask(1).await;
    site.until("the second ends", async || site.count("done").await == 2)
        .await;
    let counted = "SELECT count(*) FROM proofs WHERE counts_on IS NOT NULL";
    assert_eq!(number(&pool, counted).await, 1);
    assert_eq!(site.hub().runs.len(), 2);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn nothing_starts_without_every_condition(pool: PgPool) {
    type Change = fn(&mut Hub);
    let cases: [(Change, &str); 9] = [
        (|hub| hub.is_fork = true, "fork"),
        (|hub| hub.is_draft = true, "draft"),
        (|hub| hub.permission = "read", "no write access"),
        (
            |hub| hub.author = json!({"login": "dependabot[bot]", "type": "Bot"}),
            "bot",
        ),
        (|hub| hub.author = Value::Null, "no write access"),
        (|hub| hub.change = ("README.md", "+More."), "No code"),
        (|hub| hub.change = ("server.mjs", "+// More."), "No code"),
        (
            |hub| drop(hub.files.remove(".knightsaber/PROOF.md")),
            "has no .knightsaber/PROOF.md",
        ),
        (
            |hub| drop(hub.files.remove(".github/workflows/knightsaber-proof.yml")),
            "has no .github/workflows",
        ),
    ];
    switch_on(&pool).await;
    let site = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    for (index, (change, reason)) in cases.into_iter().enumerate() {
        let head = format!("{index:040}");
        {
            let mut hub = site.hub();
            let runner = hub.runner.clone();
            *hub = Hub::new(runner);
            hub.head = head.clone();
            change(&mut hub);
        }
        // Each push is newer than the one before.
        reviewed(&pool, &head, 20 - index as i32).await;
        site.until(reason, async || {
            // Only the newest commit has an entry.
            matches!(&problems(&pool).await[..], [(of, Some(why))] if *of == head && why.contains(reason))
        })
        .await;
        let hub = site.hub();
        assert!(hub.writes.is_empty(), "{reason}: {:?}", hub.writes);
        assert!(hub.prompts.is_empty(), "{reason}");
    }
    let cookie = sign_in(&site.router).await;
    let page = site.send(get("/agent-setup/proofs/results", &cookie)).await;
    let page = text(page).await;
    assert!(page.contains("Not started"), "{page}");
    assert!(page.contains("has no .github/workflows"), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_draft_starts_once_it_is_ready(pool: PgPool) {
    switch_on(&pool).await;
    let mut hub = Hub::new(runner(good));
    hub.is_draft = true;
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    reviewed(&pool, HEAD, 10).await;
    site.result().await;
    site.hub().is_draft = false;
    let mut event = opened(HEAD);
    event["action"] = json!("ready_for_review");
    event["repository"]["id"] = json!(9);
    let answer = site.send(webhook(&event, WEBHOOK_SECRET)).await;
    assert!(answer.status().is_success());
    site.until("it runs", async || {
        site.count("done").await == 1 && site.hub().runs.len() == 1
    })
    .await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_limits_hold_and_the_switch_does_too(pool: PgPool) {
    let site = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    reviewed(&pool, HEAD, 10).await;
    a_while().await;
    let all = "SELECT count(*) FROM proofs";
    assert_eq!(number(&pool, all).await, 0, "it is off at first");
    let since = time::OffsetDateTime::now_utc().unix_timestamp();
    for other in [
        json!({"is_on": true, "repos": [{"id": 8, "name": "acme/api"}]}),
        json!({"is_on": true, "since": since}),
    ] {
        store_settings(&pool, json!({"automatic": other})).await;
        a_while().await;
        assert_eq!(number(&pool, all).await, 0, "{other}");
    }

    let earlier = |number: i64, count: i64, day: &'static str| {
        let query = format!(
            "INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, head_sha,
                                 is_automatic, counts_on, status, run_id, preview_token)
             SELECT 5, 9, 'acme/web', {number}, '', n::text, true, {day}, 'replaced', 1,
                    '{number}-' || n
             FROM generate_series(1, {count}) AS n"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(query)).execute(&pool)
    };
    earlier(8, 2, "utc_today()").await.unwrap();
    store_settings(&pool, json!({"automatic": {"is_on": true, "a_day": 2}})).await;
    let result = site.result().await;
    assert_eq!(result["problem"], "The limit of 2 a day was reached.");

    earlier(7, 3, "utc_today() - 1").await.unwrap();
    store_settings(&pool, json!({"automatic": {"is_on": true}})).await;
    site.hub().head = OTHER.into();
    reviewed(&pool, OTHER, 9).await;
    site.until("the other commit is refused", async || {
        matches!(&problems(&pool).await[..], [(of, Some(why))] if of == OTHER && why.starts_with("3 proofs"))
    })
    .await;
    assert!(site.hub().writes.is_empty());
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_push_ends_it_and_the_new_commit_waits_for_its_review(pool: PgPool) {
    switch_on(&pool).await;
    let mut hub = Hub::new(runner(good));
    hub.new_run = ("in_progress", DEFAULT);
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    reviewed(&pool, HEAD, 10).await;
    site.until("it runs", async || site.count("running").await == 1)
        .await;
    assert!(site.hub().comments.is_empty());
    site.hub().head = OTHER.into();
    let mut event = opened(OTHER);
    event["action"] = json!("synchronize");
    event["repository"]["id"] = json!(9);
    let answer = site.send(webhook(&event, WEBHOOK_SECRET)).await;
    assert!(answer.status().is_success());
    site.until("the old run is stopped", async || {
        site.hub().runs[0].conclusion == Some("cancelled")
    })
    .await;
    a_while().await;
    assert_eq!(site.count("replaced").await, 1);
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn two_servers_and_a_restart_start_it_once(pool: PgPool) {
    switch_on(&pool).await;
    reviewed(&pool, HEAD, 1).await;
    let before = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    a_while().await;
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 0);
    drop(before);

    let first = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    // Both talk to the same GitHub.
    let hub = first.hub.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let outside = Router::new().fallback(handle).with_state(hub.clone());
    tokio::spawn(async { axum::serve(listener, outside).await.unwrap() });
    let (_router, _stop) = serve_with(pool.clone(), Mode::Live, &url, |_| {}).await;
    sqlx::query("UPDATE reviews SET created_at = created_at - interval '5 minutes', available_at = available_at - interval '5 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    first.result().await;
    a_while().await;
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 1);
    assert_eq!(hub.lock().unwrap().runs.len(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_choice_is_kept_and_starts_nothing_old(pool: PgPool) {
    sqlx::raw_sql(
        "INSERT INTO sweeps (repo_id, installation_id, swept_until, searched, repo)
         VALUES (9, 5, now(), true, 'acme/web')",
    )
    .execute(&pool)
    .await
    .unwrap();
    // A GitHub that answers would say that the repository is missing.
    let (router, _stop) =
        serve_with(pool.clone(), Mode::Silent, "http://127.0.0.1:1", |_| {}).await;
    let cookie = sign_in(&router).await;
    let post = async |page: &str, body: &str| {
        let request = form(page, &cookie, "same-origin", body);
        router.clone().oneshot(request).await.unwrap().status()
    };
    let scope = "/settings/automatic-proofs/scope";
    for wrong in [
        "a_day=0",
        "a_day=101",
        "a_day=x",
        "a_day=5&repos=acme%2Fother",
    ] {
        let status = post(scope, wrong).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    let saved = post(scope, "a_day=5&repos=acme%2Fweb").await;
    assert_eq!(saved, StatusCode::SEE_OTHER);
    let saved = post("/settings/automatic-proofs", "mode=automatic").await;
    assert_eq!(saved, StatusCode::SEE_OTHER);
    let stored: Value = sqlx::query_scalar("SELECT data -> 'automatic' FROM proof_settings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored["repos"], json!([{"id": 9, "name": "acme/web"}]));
    assert_eq!(
        (&stored["is_on"], &stored["a_day"]),
        (&json!(true), &json!(5))
    );
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    assert!(now - stored["since"].as_i64().unwrap() < 60, "{stored}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn with_manual_reviews_a_proof_follows_the_one_that_someone_starts(pool: PgPool) {
    switch_on(&pool).await;
    let mut hub = Hub::new(runner(good));
    hub.reviews = true;
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    let cookie = sign_in(&site.router).await;
    let send = async |page: &str, body: &str| {
        let sent = site.send(form(page, &cookie, "same-origin", body)).await;
        assert_eq!(sent.status(), StatusCode::SEE_OTHER, "{page}");
    };
    send("/settings/automatic-reviews", "mode=manual").await;
    let mut event = opened(HEAD);
    event["repository"]["id"] = json!(9);
    let answer = site.send(webhook(&event, WEBHOOK_SECRET)).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    let quiet = "UPDATE reviews SET created_at = created_at - interval '6 minutes',
                                    available_at = available_at - interval '6 minutes'";
    sqlx::query(quiet).execute(&pool).await.unwrap();
    a_while().await;
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 0);

    let id = number(&pool, "SELECT id FROM reviews").await;
    send(&format!("/reviews/{id}/again"), "").await;
    site.until("the review is posted", async || {
        number(
            &pool,
            "SELECT count(*) FROM reviews WHERE status = 'posted'",
        )
        .await
            == 1
    })
    .await;
    sqlx::query(quiet).execute(&pool).await.unwrap();
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_panel_starts_a_proof_like_a_comment(pool: PgPool) {
    let mut hub = Hub::new(runner(good));
    hub.new_run = ("in_progress", DEFAULT);
    // Nobody commented, so the access of nobody is looked up.
    hub.permission = "read";
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    reviewed(&pool, HEAD, 10).await;
    let cookie = sign_in(&site.router).await;
    let id = number(&pool, "SELECT id FROM reviews").await;
    let page = format!("/reviews/{id}/prove");
    for _ in 0..2 {
        let sent = site.send(form(&page, &cookie, "same-origin", "")).await;
        let next = format!("/reviews/{id}?asked=proof_queued");
        assert_eq!(sent.headers()[LOCATION], *next);
        let told = text(site.send(get(&next, &cookie)).await).await;
        assert!(told.contains("The proof is on its way"), "{told}");
    }
    assert_eq!(number(&pool, "SELECT count(*) FROM proofs").await, 1);
    site.until("it runs", async || site.count("running").await == 1)
        .await;

    // A push starts it over, still without asking who commented.
    {
        let mut hub = site.hub();
        hub.head = OTHER.into();
        hub.new_run = Hub::new(runner(good)).new_run;
    }
    let mut event = opened(OTHER);
    event["action"] = json!("synchronize");
    event["repository"]["id"] = json!(9);
    let answer = site.send(webhook(&event, WEBHOOK_SECRET)).await;
    assert!(answer.status().is_success());
    site.result().await;
    let done = "SELECT count(*) FROM proofs WHERE from_panel AND NOT is_automatic
                AND (status = 'replaced' OR head_sha = 'cccccccccccccccccccccccccccccccccccccccc')";
    assert_eq!(number(&pool, done).await, 2);
    assert!(!site.last_comment().contains("by itself"));
}

use std::convert::Infallible;
use std::time::Duration;

use crate::support::{
    TestServer, WEBHOOK_SECRET, finding, found, models, opened, signed, summary, webhook,
};
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use futures_util::future::join_all;
use futures_util::{StreamExt, stream};
use knightsaber_llm::GatewayKind;
use knightsaber_server::{Mode, NewReview, Queue, SettingsStore};
use serde_json::{Value, json};
use sqlx::PgPool;

const REVIEWS: &str = "/repos/acme/web/pulls/7/reviews";
const SUMMARY: &str = "/repos/acme/web/issues/7/comments";
const MODEL: &str = "/chat/completions";

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_signed_events_are_queued_and_only_once(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    server.pull_request("aaa", &[]).await;

    let forged = server.send(webhook(&opened("aaa"), "guess")).await;
    assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);
    let mut draft = opened("draft");
    draft["pull_request"]["draft"] = json!(true);
    let ignored = server.send(webhook(&draft, WEBHOOK_SECRET)).await;
    assert_eq!(ignored.status(), StatusCode::NO_CONTENT);
    for _ in 0..3 {
        assert_eq!(server.push("aaa").await.status(), StatusCode::ACCEPTED);
    }

    let queued: Vec<String> = sqlx::query_scalar("SELECT head_sha FROM reviews")
        .fetch_all(&server.pool)
        .await
        .unwrap();
    assert_eq!(queued, ["aaa"]);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn odd_webhooks_queue_nothing(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let answer = async |event: &str, body: Vec<u8>| {
        let request = signed(event, body, WEBHOOK_SECRET);
        server.send(request).await.status()
    };
    let mut traversal = opened("aaa");
    traversal["repository"]["full_name"] = json!("acme/../../orgs");
    let mut unknown = opened("aaa");
    unknown["action"] = json!("transmogrified");
    for (event, body, expected) in [
        ("ping", b"{}".to_vec(), StatusCode::NO_CONTENT),
        ("issues", vec![0xff], StatusCode::NO_CONTENT),
        (
            "pull_request",
            unknown.to_string().into(),
            StatusCode::NO_CONTENT,
        ),
        ("pull_request", vec![], StatusCode::BAD_REQUEST),
        ("pull_request", vec![0xff], StatusCode::BAD_REQUEST),
        (
            "pull_request",
            b"[".repeat(100_000),
            StatusCode::BAD_REQUEST,
        ),
        (
            "pull_request",
            b"{\"action\":\"opened\"}".to_vec(),
            StatusCode::BAD_REQUEST,
        ),
        (
            "pull_request",
            traversal.to_string().into(),
            StatusCode::BAD_REQUEST,
        ),
        (
            "pull_request",
            vec![b' '; 26 << 20],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        assert_eq!(answer(event, body).await, expected);
    }
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM reviews")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert_eq!(queued, 0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn unfinished_bodies_cannot_use_up_the_memory(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let unfinished = || {
        let part = Bytes::from(vec![b' '; 10 << 20]);
        let sent = stream::iter([Ok::<_, Infallible>(part)]).chain(stream::pending());
        let request = Request::post("/webhooks/github").body(Body::from_stream(sent));
        server.send(request.unwrap())
    };
    let answers = join_all((0..10).map(|_| unfinished()));
    let answers = tokio::time::timeout(Duration::from_secs(120), answers)
        .await
        .expect("a body was waited for without end");
    let count = |status| answers.iter().filter(|a| a.status() == status).count();
    assert_eq!(
        count(StatusCode::REQUEST_TIMEOUT),
        6,
        "10 MiB each in 64 MiB"
    );
    assert_eq!(count(StatusCode::SERVICE_UNAVAILABLE), 4);
    assert_eq!(server.push("aaa").await.status(), StatusCode::ACCEPTED);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_new_push_reviews_only_changed_files_and_repeats_nothing(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Live).await;
    server.model_answers("summarizer", summary()).await;
    server
        .pull_request("aaa", &[("a.py", "a1", "bad"), ("b.py", "b1", "good")])
        .await;
    server
        .model_answers("reviewer", found(json!([finding("a.py", "bad")])))
        .await;
    server.push("aaa").await;
    assert_eq!(server.outcome("aaa").await, "posted");

    let first = server.sent("POST", REVIEWS).await;
    assert_eq!(first[0]["commit_id"], "aaa");
    let comment = &first[0]["comments"][0];
    assert_eq!(
        (&comment["path"], &comment["line"]),
        (&json!("a.py"), &json!(1))
    );
    assert!(
        comment["body"]
            .as_str()
            .unwrap()
            .contains("```suggestion\nfixed\n```")
    );

    server
        .pull_request("bbb", &[("a.py", "a1", "bad"), ("b.py", "b2", "worse")])
        .await;
    server
        .model_answers("reviewer", found(json!([finding("b.py", "worse")])))
        .await;
    server.push("bbb").await;
    assert_eq!(server.outcome("bbb").await, "posted");

    let prompts = server.sent("POST", MODEL).await;
    let is_finder = |prompt: &&Value| prompt.to_string().contains("missing_tests");
    let last_review = prompts.iter().rfind(is_finder).unwrap();
    let prompt = last_review["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains("=== b.py") && !prompt.contains("=== a.py"));
    assert_eq!(server.sent("POST", REVIEWS).await.len(), 2);
    assert_eq!(server.sent("POST", SUMMARY).await.len(), 1);
    let edited = server
        .sent("PATCH", "/repos/acme/web/issues/comments/1")
        .await;
    assert_eq!(edited.len(), 1);

    server
        .pull_request("ccc", &[("a.py", "a1", "bad"), ("b.py", "b3", "worse")])
        .await;
    server.push("ccc").await;
    assert_eq!(server.outcome("ccc").await, "posted");
    assert_eq!(server.sent("POST", REVIEWS).await.len(), 2);

    server
        .pull_request("ddd", &[("a.py", "a1", "bad"), ("b.py", "b3", "worse")])
        .await;
    server.push("ddd").await;
    assert_eq!(server.outcome("ddd").await, "skipped");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn silent_mode_saves_the_review_without_writing_to_github(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    server.model_answers("summarizer", summary()).await;
    server
        .model_answers("reviewer", found(json!([finding("a.py", "bad")])))
        .await;
    server.pull_request("aaa", &[("a.py", "a1", "bad")]).await;
    server.push("aaa").await;
    assert_eq!(server.outcome("aaa").await, "saved");

    let writes: Vec<String> = server
        .outside
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.method.as_str() != "GET")
        .map(|request| request.url.path().to_owned())
        .filter(|url| url.starts_with("/repos"))
        .collect();
    assert!(writes.is_empty(), "{writes:?}");
    let stored: String = sqlx::query_scalar("SELECT findings::text FROM reviews")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert!(stored.contains("Drops tax."));
    assert!(!stored.contains("bad") && !stored.contains("fixed"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_without_a_key_says_so_at_once_and_does_not_block(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Live).await;
    server.pull_request("aaa", &[("a.py", "a1", "bad")]).await;
    let mut settings = SettingsStore::new(server.pool.clone())
        .load()
        .await
        .unwrap();
    settings.finder = models(GatewayKind::Anthropic, "claude-x");
    SettingsStore::new(server.pool.clone())
        .save(&settings)
        .await
        .unwrap();
    server.push("aaa").await;
    assert_eq!(server.outcome("aaa").await, "failed");
    let check = server.sent("PATCH", "/repos/acme/web/check-runs/1").await;
    assert_eq!(check[0]["conclusion"], "neutral");
    assert_eq!(check[0]["output"]["title"], "Not reviewed");
    let (attempts, error): (i32, String) = sqlx::query_as("SELECT attempts, error FROM reviews")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1);
    assert_eq!(error, "Find cannot run: Claude has no API key");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_late_event_for_an_old_commit_still_reviews_the_current_one(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    server.model_answers("summarizer", summary()).await;
    server.model_answers("reviewer", found(json!([]))).await;
    server.pull_request("new", &[("a.py", "a1", "good")]).await;
    server.push("old").await;
    assert_eq!(server.outcome("old").await, "superseded");
    assert_eq!(server.outcome("new").await, "saved");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_newer_commit_replaces_only_its_own_pull_request(pool: PgPool) {
    let queue = Queue::new(pool.clone());
    for (number, head_sha) in [(7, "first"), (8, "other"), (7, "second"), (7, "first")] {
        queue
            .push(&NewReview {
                installation_id: 5,
                repo_id: 9,
                repo: "acme/web".into(),
                number,
                head_sha: head_sha.into(),
                base_ref: "main".into(),
            })
            .await
            .unwrap();
    }
    let queued: Vec<String> = sqlx::query_scalar(
        "SELECT head_sha FROM reviews WHERE status = 'queued' ORDER BY head_sha",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(queued, ["first", "other"]);
}

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use knightsaber_server::{Mode, PublicUrl};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::fake::{Fake, file, findings};
use crate::support::{TestServer, WEBHOOK_SECRET, opened, outcome, serve, serve_with, webhook};

fn get(url: &str) -> Request<Body> {
    Request::get(url).body(Body::empty()).unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn anyone_can_load_the_pictures_and_nothing_else(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    for name in [
        "must-fix",
        "api-contract",
        "score-1",
        "answer-wrong",
        "finding-must-fix-security",
        "finding-suggestion-api-contract",
    ] {
        let response = server.send(get(&format!("/art/v1/{name}.svg"))).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        for (header, value) in [
            ("content-type", "image/svg+xml"),
            ("x-content-type-options", "nosniff"),
            ("content-security-policy", "default-src 'none'; sandbox"),
            ("cache-control", "public, max-age=31536000, immutable"),
        ] {
            assert_eq!(response.headers()[header], value);
        }
        assert!(!response.headers().contains_key("set-cookie"));
        let svg = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(svg.starts_with(b"<svg ") && svg.ends_with(b"</svg>"));
    }
    for unknown in [
        "/art/v1/",
        "/art/v1/must-fix",
        "/art/v1/MUST-FIX.svg",
        "/art/v1/matched.svg",
        "/art/v1/label-minor.svg",
        "/art/v2/must-fix.svg",
        "/art/v1/../../Cargo.toml",
        "/art/v1/..%2f..%2fCargo.toml",
        "/art/v1/%2e%2e/pages.js",
        "/art/v1/must-fix.svg/..",
        "/art/v1/must-fix.svg%00",
        "/art/v1//etc/passwd",
    ] {
        let response = server.send(get(unknown)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{unknown}");
    }
    let sent = Request::post("/art/v1/must-fix.svg").body(Body::empty());
    let sent = server.send(sent.unwrap()).await;
    assert_eq!(sent.status(), StatusCode::METHOD_NOT_ALLOWED);
    let panel = server.send(get("/")).await;
    assert_eq!(panel.status(), StatusCode::SEE_OTHER);
    assert_eq!(panel.headers()["location"], "/sign-in");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn another_look_keeps_the_comments_that_are_already_there(pool: PgPool) {
    let fake = Fake::start().await;
    fake.world().open(7, "aaa", vec![file("a.py", "wrong()")]);
    fake.world().findings = findings(&[("a.py", "wrong()")]);
    let (router, stop) = serve(pool.clone(), Mode::Live, &fake.url).await;
    let event = webhook(&opened("aaa"), WEBHOOK_SECRET);
    router.oneshot(event).await.unwrap();
    assert_eq!(outcome(&pool, "aaa").await, "posted");
    let summary = fake.world().summaries[0].1.clone();
    let released = "<img src=\"https://raw.githubusercontent.com/punk-raven/knightsaber/";
    assert!(summary.contains(released), "{summary}");
    drop(stop);

    let (router, _stop) = serve_with(pool.clone(), Mode::Live, &fake.url, |app| {
        app.public_url = PublicUrl::parse("https://reviews.example.com").unwrap();
    })
    .await;
    let files = vec![file("a.py", "wrong()"), file("b.py", "fine()")];
    fake.world().open(7, "bbb", files);
    let event = webhook(&opened("bbb"), WEBHOOK_SECRET);
    router.oneshot(event).await.unwrap();
    assert_eq!(outcome(&pool, "bbb").await, "posted");
    let world = fake.world();
    assert_eq!(world.reviews.len(), 1, "a finding was posted again");
    assert_eq!(world.summaries.len(), 1, "the summary was not found again");
    let summary = &world.summaries[0].1;
    let score = r#"<img src="https://reviews.example.com/art/v1/score-4.svg" alt="Review score 4 of 5, low merge risk" height="40">"#;
    assert!(summary.contains(score), "{summary}");
    // The link shows that the older comment was recognized.
    assert!(summary.contains("[Wrong total](https://"), "{summary}");
}

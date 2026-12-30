//! The pages of reviews and logs, with GitHub in every state.

use std::io::Read;
use std::time::{Duration, Instant};

use axum::body::to_bytes;
use axum::http::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_RANGE,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, LOCATION, RANGE, VARY,
};
use axum::http::{HeaderMap, StatusCode};
use flate2::read::GzDecoder;
use knightsaber_server::Mode;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::admin::{form, page_at, sign_in, text};
use crate::fake::{Fake, Trouble, file};
use crate::support::serve;
use axum::Router;
use axum::http::Method;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;

const HOSTILE: &str = "\"><script>alert(1)</script>\u{202e}<img src=x onerror=alert(2)>";

struct Panel {
    fake: Fake,
    pool: PgPool,
    router: Router,
    cookie: String,
    _stop: DropGuard,
}

impl Panel {
    async fn start(pool: PgPool) -> Self {
        let fake = Fake::start().await;
        // A server that finds no installation deletes the rule readings.
        let down = Trouble::Refuse(503, vec![], "down");
        fake.world()
            .go_wrong(Method::GET, "/app/installations", usize::MAX, down);
        let (router, stop) = serve(pool.clone(), Mode::Silent, &fake.url).await;
        let cookie = sign_in(&router).await;
        Self {
            fake,
            pool,
            router,
            cookie,
            _stop: stop,
        }
    }

    async fn get(&self, url: &str) -> (StatusCode, String) {
        let request = page_at(url, &self.cookie);
        let response = self.router.clone().oneshot(request).await.unwrap();
        (response.status(), text(response).await)
    }

    async fn html(&self, url: &str) -> String {
        let (status, html) = self.get(url).await;
        assert_eq!(status, StatusCode::OK, "{url}: {html}");
        html
    }

    async fn post(&self, url: &str, site: &str, body: &str) -> (StatusCode, String) {
        let request = form(url, &self.cookie, site, body);
        let response = self.router.clone().oneshot(request).await.unwrap();
        let location = response.headers().get(LOCATION);
        let location = location.map(|url| url.to_str().unwrap().to_owned());
        (response.status(), location.unwrap_or_default())
    }

    /// Stores a finished review of pull request 7 and returns its id.
    async fn review(&self, head_sha: &str, findings: &Value) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref,
                                  status, claim, findings, title, author, head_ref, spent_usd,
                                  input_tokens, output_tokens, finished_at)
             VALUES (5, 9, 'acme/web', 7, $1, 'main', 'saved', 1, $2, 'Add totals', 'dev',
                     'totals', 0.25, 1000, 200, now())
             RETURNING id",
        )
        .bind(head_sha)
        .bind(findings)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn call(&self, review: i64, step: &str, cost: f64, thinking: Option<i64>) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO model_calls (review_id, claim, step, part, gateway, model, input_tokens,
                                      output_tokens, thinking_tokens, turns, offset_ms,
                                      duration_ms, cost_usd, estimated_usd)
             VALUES ($1, 1, $2, 1, 'open_router', 'vendor/model', 3000, 600, $4, 1, 500, 2000, $3, 0)
             RETURNING id",
        )
        .bind(review)
        .bind(step)
        .bind(cost)
        .bind(thinking)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

/// The status, the headers and the bytes that a browser gets, which can unpack gzip.
async fn load(panel: &Panel, url: &str, range: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = page_at(url, &panel.cookie);
    let headers = request.headers_mut();
    headers.insert(ACCEPT_ENCODING, "gzip, deflate, br, zstd".parse().unwrap());
    if let Some(range) = range {
        headers.insert(RANGE, range.parse().unwrap());
    }
    let response = panel.router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, bytes.into())
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn pages_and_styles_are_sent_compressed(pool: PgPool) {
    let panel = Panel::start(pool).await;
    for url in ["/reviews", "/assets/cyberpunk.css", "/assets/proa-free.js"] {
        let raw = panel.router.clone().oneshot(page_at(url, &panel.cookie));
        let raw = raw.await.unwrap();
        assert!(!raw.headers().contains_key(CONTENT_ENCODING), "{url}");
        assert_eq!(raw.headers()[VARY], "accept-encoding", "{url}");
        let raw = text(raw).await;

        let (status, headers, packed) = load(&panel, url, None).await;
        assert_eq!(status, StatusCode::OK, "{url}");
        assert_eq!(headers[CONTENT_ENCODING], "gzip", "{url}");
        assert_eq!(headers[VARY], "accept-encoding", "{url}");
        assert_eq!(headers["x-robots-tag"], "noindex, nofollow", "{url}");
        assert!(packed.len() * 2 < raw.len(), "{url}: {}", packed.len());
        let mut unpacked = String::new();
        GzDecoder::new(&packed[..])
            .read_to_string(&mut unpacked)
            .unwrap();
        assert!(unpacked == raw, "{url}");
    }
    let (_, headers, _) = load(&panel, "/reviews", None).await;
    assert_eq!(headers[CACHE_CONTROL], "no-store");
    assert!(headers.contains_key(CONTENT_SECURITY_POLICY));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn recordings_pictures_and_fonts_are_sent_as_they_are(pool: PgPool) {
    let panel = Panel::start(pool).await;
    // This would shrink a lot.
    let video = vec![7; 5000];
    let proof: i64 = sqlx::query_scalar(
        "INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token,
                             status, finished_at)
         VALUES (5, 9, 'acme/web', 7, 'dev', 'token', 'done', now())
         RETURNING id",
    )
    .fetch_one(&panel.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO proof_files VALUES ($1, 'c1-new.webm', $2)")
        .bind(proof)
        .bind(&video)
        .execute(&panel.pool)
        .await
        .unwrap();
    let url = format!("/proofs/{proof}/files/c1-new.webm");
    let (status, headers, bytes) = load(&panel, &url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers.contains_key(CONTENT_ENCODING));
    assert_eq!(headers[ACCEPT_RANGES], "bytes");
    assert!(bytes == video);

    let (status, headers, bytes) = load(&panel, &url, Some("bytes=1000-3999")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert!(!headers.contains_key(CONTENT_ENCODING));
    assert_eq!(headers[CONTENT_RANGE], "bytes 1000-3999/5000");
    assert_eq!(bytes.len(), 3000);

    for url in [
        "/assets/fonts/inter-latin.woff2",
        "/art/v1/finding-must-fix-security.svg",
    ] {
        let (status, headers, bytes) = load(&panel, url, None).await;
        assert_eq!(status, StatusCode::OK, "{url}");
        assert!(bytes.len() > 1024, "{url}");
        assert!(!headers.contains_key(CONTENT_ENCODING), "{url}");
    }
}

fn finding(path: &str, line: u32, title: &str) -> Value {
    json!({
        "fingerprint": title, "kind": "bug", "uncertain": false, "path": path, "start_line": line, "end_line": line,
        "severity": "must_fix", "category": "security", "title": title,
        "explanation": "What it does.", "example": "someone does this.", "carried": false,
        "calls": {}, "advisories": [],
    })
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_missing_review_is_not_found(pool: PgPool) {
    let panel = Panel::start(pool).await;
    for url in [
        "/reviews/999",
        "/reviews/999/findings",
        "/reviews/999/files",
        "/reviews/999/log",
        "/reviews/999/marks",
        "/logs/review/999",
        "/logs/reading/999",
    ] {
        assert_eq!(panel.get(url).await.0, StatusCode::NOT_FOUND, "{url}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_list_can_be_narrowed_down(pool: PgPool) {
    let panel = Panel::start(pool).await;
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              title, author, created_at)
         VALUES (5, 9, 'acme/web', 1, 'a', 'main', 'saved', 'Blue button', 'ann', now()),
                (5, 8, 'acme/api', 2, 'b', 'main', 'failed', 'Red button', 'bob', now()),
                (5, 7, 'acme/old', 3, 'c', 'main', 'saved', 'Old button', 'eve',
                 now() - interval '20 days')",
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    for (query, shown) in [
        ("", [true, true, false]),
        ("?days=30", [true, true, true]),
        ("?repo=8", [false, true, false]),
        ("?repo=8&repo=9", [true, true, false]),
        ("?q=blue", [true, false, false]),
        ("?q=%232", [false, true, false]),
        ("?result=failed", [false, true, false]),
        ("?author=ann", [true, false, false]),
        ("?q=%25", [false, false, false]),
    ] {
        let html = panel.html(&format!("/reviews{query}")).await;
        let found = ["Blue button", "Red button", "Old button"].map(|title| html.contains(title));
        assert_eq!(found, shown, "{query}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn findings_stand_at_their_lines_in_the_changes(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let files = vec![
        file("a.py", "one()"),
        json!({"filename": "new.py", "previous_filename": "old.py", "status": "renamed",
               "sha": "r", "changes": 0}),
        json!({"filename": "logo.png", "status": "added", "sha": "p", "changes": 0}),
        json!({"filename": "lock.json", "status": "modified", "sha": "l", "changes": 90_000}),
    ];
    panel.fake.world().open(7, "aaa", files);
    let found = json!([
        finding("a.py", 1, "In place"),
        finding("gone.py", 3, "Elsewhere")
    ]);
    let id = panel.review("aaa", &found).await;
    for layout in ["unified", "split"] {
        let html = panel
            .html(&format!("/reviews/{id}/files?layout={layout}"))
            .await;
        let place = |text: &str| {
            html.find(text)
                .unwrap_or_else(|| panic!("no {text} in {html}"))
        };
        let order = [
            "These findings are in files that this commit does not change.",
            "Elsewhere",
            r#"id="file-0""#,
            "In place",
            // The files stand in the order of the tree, not in that of GitHub.
            r#"id="file-3""#,
            "lock.json",
            "This change is too large to show here.",
            r#"id="file-2""#,
            "logo.png",
            "No lines to show, because the file is empty or not text.",
            r#"id="file-1""#,
            "from old.py",
            "Renamed",
            "The file has a new name.",
        ];
        let start = place(order[0]);
        let places = order.map(|text| start + html[start..].find(text).unwrap());
        assert!(places.is_sorted(), "{places:?} {html}");
    }
    let part = panel.html(&format!("/reviews/{id}/diff/0/0")).await;
    assert!(part.contains("In place") && !part.contains("<html"));
    // Nothing is there for a file or a part that does not exist.
    for url in ["9/0", "0/9", "1/0"] {
        let part = panel.html(&format!("/reviews/{id}/diff/{url}")).await;
        assert!(!part.contains("<tr"), "{url}: {part}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_tree_shows_folders_types_and_findings(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let deleted = json!({"filename": "shop/mail/old.html", "status": "removed", "sha": "d",
                         "changes": 1, "patch": "@@ -1 +0,0 @@\n-old"});
    let files = vec![
        file("Dockerfile", "FROM x"),
        file("shop/total.py", "one()"),
        deleted,
        file("clippy.toml", "a = 1"),
    ];
    panel.fake.world().open(7, "aaa", files);
    let mut minor = finding("shop/total.py", 1, "Small `x`");
    minor["severity"] = json!("suggestion");
    let found = json!([minor, finding("shop/total.py", 1, "Big")]);
    let id = panel.review("aaa", &found).await;
    let html = panel.html(&format!("/reviews/{id}/files")).await;
    let (_, tree) = html.split_once(r#"aria-label="Changed files""#).unwrap();
    let (tree, changes) = tree.split_once("</nav>").unwrap();

    let order = [
        r#"title="shop""#,
        r#"title="mail""#,
        "shop/mail/old.html",
        "/assets/file-icons/html.svg?v=",
        r#"title="deleted""#,
        "shop/total.py",
        "/assets/file-icons/python.svg?v=",
        r#"title="2 findings""#,
        r#"title="added""#,
        // Capitals come first, as in Git.
        "Dockerfile",
        "/assets/file-icons/docker.svg?v=",
        "clippy.toml",
        "/assets/file-icons/toml.svg?v=",
        "/assets/file-icons/toml_light.svg?v=",
    ];
    let places = order.map(|text| {
        tree.find(text)
            .unwrap_or_else(|| panic!("{text} in {tree}"))
    });
    assert!(places.is_sorted(), "{places:?} {tree}");
    // The worst finding gives the number its color.
    assert!(tree.contains(r#"data-weight="must_fix""#) && !tree.contains(r#"data-weight="minor""#));
    for index in 0..4 {
        assert_eq!(
            tree.matches(&format!(r##"href="#file-{index}""##)).count(),
            1
        );
        assert_eq!(changes.matches(&format!(r#"id="file-{index}""#)).count(), 1);
    }
    assert!(html.contains("4 files") && html.contains("0 of 4 viewed"));
    // Without a script, links lead to the findings.
    assert_eq!(html.matches("data-jump=").count(), 2);
    assert!(html.contains(r##"href="#finding-0""##) && html.contains(r#"title="Small x""#));
    // The page allows no styles of its own.
    assert!(!html.contains("style=") && !html.contains("<style"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_icons_are_kept_by_the_browser(pool: PgPool) {
    let panel = Panel::start(pool).await;
    for (icon, status) in [("python", 200), ("toml_light", 200), ("missing", 404)] {
        let request = page_at(&format!("/assets/file-icons/{icon}.svg"), "");
        let response = panel.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), status, "{icon}");
        if status == 200 {
            assert_eq!(response.headers()[CONTENT_TYPE], "image/svg+xml");
            let kept = response.headers()[CACHE_CONTROL].to_str().unwrap();
            assert!(kept.contains("immutable"), "{kept}");
        }
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_the_changes_the_rest_of_the_page_still_works(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel
        .fake
        .world()
        .open(7, "newer", vec![file("a.py", "one()")]);
    let found = json!([finding("a.py", 1, "Still shown")]);
    let refuse = |status| Trouble::Refuse(status, vec![], "no");
    for (head, path, trouble, line) in [
        // A later one would still have a token.
        ("a2", "/access_tokens", refuse(404), "can no longer read"),
        ("a1", "/pulls/7", refuse(503), "GitHub did not answer"),
        ("a3", "/nothing", refuse(404), "no longer has this commit"),
        (
            "a4",
            "/pulls/7",
            Trouble::Refuse(403, vec![("retry-after", "600")], "secondary rate limit"),
            "takes no more requests",
        ),
    ] {
        let verb = if path == "/access_tokens" {
            Method::POST
        } else {
            Method::GET
        };
        panel.fake.world().recover();
        panel.fake.world().go_wrong(verb, path, 99, trouble);
        let id = panel.review(head, &found).await;
        // This waits for longer than the page does, which would only say that it is loading.
        let (status, _) = panel.get(&format!("/reviews/{id}/diff/0/0")).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let html = panel.html(&format!("/reviews/{id}/files")).await;
        assert!(html.contains(line), "{head}: {html}");
        assert!(html.contains("Still shown"), "{head}");
        let overview = panel.html(&format!("/reviews/{id}")).await;
        assert!(overview.contains("$0.25"), "{overview}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_slow_github_does_not_hold_up_the_page(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel
        .fake
        .world()
        .open(7, "aaa", vec![file("a.py", "one()")]);
    let slow = Trouble::Slow(Duration::from_secs(15));
    panel
        .fake
        .world()
        .go_wrong(Method::GET, "/pulls/7", 1, slow);
    let id = panel.review("aaa", &json!([])).await;
    let start = Instant::now();
    panel.html(&format!("/reviews/{id}")).await;
    let html = panel.html(&format!("/reviews/{id}/files")).await;
    // Neither page waited for GitHub, with room for a busy machine.
    assert!(start.elapsed() < Duration::from_secs(12));
    assert!(html.contains("Loading the changes") && html.contains("http-equiv=\"refresh\""));
    // The page that comes next has the changes.
    let part = panel.html(&format!("/reviews/{id}/diff/0/0")).await;
    assert!(part.contains("one"));
    let html = panel.html(&format!("/reviews/{id}/files")).await;
    assert!(html.contains("a.py") && !html.contains("http-equiv=\"refresh\""));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn long_changes_come_in_parts(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let lines: String = (0..4000).map(|line| format!("+call_{line}()\n")).collect();
    let long = json!({"filename": "long.py", "status": "added", "sha": "s", "changes": 4000,
                      "patch": format!("@@ -0,0 +1,4000 @@\n{lines}")});
    panel.fake.world().open(7, "aaa", vec![long]);
    // A part with a finding always comes with the page.
    let found = json!([finding("long.py", 3901, "Far down")]);
    let id = panel.review("aaa", &found).await;
    let html = panel.html(&format!("/reviews/{id}/files")).await;
    assert!(html.contains("call_0") && html.contains("call_3900") && html.contains("Far down"));
    assert!(!html.contains("call_3000"));
    let parts = html.split("data-part=\"/").skip(1);
    let mut later = String::new();
    for url in parts.map(|rest| rest.split('"').next().unwrap()) {
        later.push_str(&panel.html(&format!("/{}", url.replace("&amp;", "&"))).await);
    }
    for line in 0..4000 {
        let call = format!("call_{line}<");
        let times = html.matches(&call).count() + later.matches(&call).count();
        assert_eq!(times, 1, "{call}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_long_path_is_copied_as_a_whole(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let path = format!("{}a.py", "deep/".repeat(100));
    panel
        .fake
        .world()
        .open(7, "aaa", vec![file(&path, "one()")]);
    let id = panel.review("aaa", &json!([])).await;
    let html = panel.html(&format!("/reviews/{id}/files")).await;
    assert!(html.contains(&format!(r#"data-copy="{path}""#)), "{html}");
}

/// A file of 1200 lines that changed in lines 20 and 1000.
fn changed_twice() -> Value {
    let text: String = (1..=1200).map(|line| format!("call_{line}()\n")).collect();
    json!({"filename": "long.py", "status": "modified", "sha": "s", "changes": 4, "blob": text,
           "patch": "@@ -20 +20 @@\n-old()\n+call_20()\n@@ -1000 +1000 @@\n-old()\n+call_1000()"})
}

/// The addresses behind the links that show more lines.
fn folds(html: &str) -> Vec<String> {
    let links = html.split("data-lines=\"").skip(1);
    links
        .map(|rest| rest.split('"').next().unwrap().replace("&amp;", "&"))
        .collect()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_file_is_read_once_however_many_of_its_lines_are_unfolded(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel.fake.world().open(7, "aaa", vec![changed_twice()]);
    let id = panel.review("aaa", &json!([])).await;
    let part = panel.html(&format!("/reviews/{id}/diff/0/0")).await;
    let mut next = folds(&part);
    assert_eq!(next.len(), 2, "{part}");
    let mut shown = String::new();
    let mut clicks = 0;
    // A long gap ends with a link to the rest of it.
    while let Some(url) = next.pop() {
        let lines = panel.html(&url).await;
        next.extend(folds(&lines));
        shown.push_str(&lines);
        clicks += 1;
    }
    assert_eq!(clicks, 4);
    for line in 1..=1200 {
        let is_left_out = line < 1000 && line != 20;
        let times = shown.matches(&format!("call_{line}<")).count();
        assert_eq!(times, usize::from(is_left_out), "{line}");
    }
    let world = panel.fake.world();
    let reads = world
        .asked
        .iter()
        .filter(|path| path.ends_with("/git/blobs/s"));
    assert_eq!(reads.count(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn lines_that_github_did_not_hand_out_are_asked_for_again(pool: PgPool) {
    let panel = Panel::start(pool).await;
    for (head, status) in [("aaa", 404), ("bbb", 503)] {
        panel.fake.world().open(7, head, vec![changed_twice()]);
        let id = panel.review(head, &json!([])).await;
        let part = panel.html(&format!("/reviews/{id}/diff/0/0")).await;
        let url = folds(&part).swap_remove(0);
        let refuse = Trouble::Refuse(status, vec![], "no");
        panel
            .fake
            .world()
            .go_wrong(Method::GET, "/git/blobs/s", 99, refuse);
        let lines = panel.html(&url).await;
        assert!(lines.contains("GitHub did not hand out these lines."));
        panel.fake.world().recover();
        let lines = panel.html(&url).await;
        assert!(lines.contains("call_19<"), "{status}: {lines}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_shared_call_is_shown_as_shared(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let id = panel.review("aaa", &json!([])).await;
    let shared = panel.call(id, "find", 0.2, None).await;
    let own = panel.call(id, "verify", 0.05, Some(100)).await;
    let mut found = [finding("a.py", 1, "First"), finding("a.py", 2, "Second")];
    found[0]["calls"] = json!({"found_by": shared, "verified_by": own, "sorted_by": null});
    found[1]["calls"] = json!({"found_by": shared, "verified_by": null, "sorted_by": null});
    sqlx::query("UPDATE reviews SET findings = $1")
        .bind(json!(found))
        .execute(&panel.pool)
        .await
        .unwrap();
    let html = panel.html(&format!("/reviews/{id}/findings")).await;
    assert_eq!(html.matches("shared by 2 findings").count(), 2, "{html}");
    let cards: Vec<_> = html.split(r#"id="finding-"#).skip(1).collect();
    // Half of the shared call, and for the first finding its own check on top.
    assert!(cards[0].contains("$0.15"), "{}", cards[0]);
    assert!(cards[1].contains("$0.10"), "{}", cards[1]);
    let log = panel.html(&format!("/reviews/{id}/log")).await;
    assert!(log.contains("Not reported") && log.contains("$0.25"));
    let trace = panel.html(&format!("/logs/review/{id}?step={own}")).await;
    for text in ["Find", "Verify", "vendor/model", "OpenRouter"] {
        assert!(trace.contains(text), "{text} in {trace}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_call_that_a_backup_answered_names_both_providers(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let id = panel.review("aaa", &json!([])).await;
    let call = panel.call(id, "find", 0.25, None).await;
    let trace = format!("/logs/review/{id}?step={call}");
    let alone = panel.html(&trace).await;
    assert!(
        alone.contains("<dt>Provider</dt><dd>OpenRouter</dd>"),
        "{alone}"
    );
    sqlx::query(
        "INSERT INTO model_call_shares VALUES
             ($1, 0, 'gemini', 'gemini-x', 1200, 50, 20, 2, 0.05, 0, 'model_unavailable'),
             ($1, 1, 'open_router', 'vendor/model', 1800, 550, NULL, 1, 0.2, 0, NULL)",
    )
    .bind(call)
    .execute(&panel.pool)
    .await
    .unwrap();
    for url in [trace, format!("/reviews/{id}/log")] {
        let html = panel.html(&url).await;
        for expected in [
            "gemini-x at Gemini, then vendor/model at OpenRouter",
            "Gemini",
            "OpenRouter",
            "1,200",
            "$0.050",
            "The provider does not offer this model for this key",
            "1,800",
            "$0.20",
        ] {
            assert!(html.contains(expected), "{expected} in {html}");
        }
        assert!(!html.contains("open_router"), "{html}");
    }
    sqlx::query("UPDATE reviews SET gateways = '{open_router,gemini}'")
        .execute(&panel.pool)
        .await
        .unwrap();
    let html = panel.html(&format!("/reviews/{id}")).await;
    assert!(html.contains("OpenRouter, Gemini"), "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn reviews_from_before_the_logs_show_only_totals(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let old = json!([finding("a.py", 1, "Old finding")]);
    let id = panel.review("aaa", &old).await;
    sqlx::query("UPDATE reviews SET title = NULL, author = NULL, head_ref = NULL")
        .execute(&panel.pool)
        .await
        .unwrap();
    for url in ["/reviews", "/logs"] {
        let html = panel.html(url).await;
        assert!(
            html.contains("$0.25") && html.contains("Not reported"),
            "{html}"
        );
    }
    for url in [
        format!("/reviews/{id}"),
        format!("/reviews/{id}/log"),
        format!("/logs/review/{id}"),
    ] {
        let html = panel.html(&url).await;
        assert!(html.contains("1,200") && html.contains("$0.25"), "{html}");
        assert!(!html.contains("were interrupted"), "{html}");
        assert!(!html.contains("data-pick"));
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn logs_hold_reviews_and_rule_readings_and_no_text_of_them(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel
        .review("aaa", &json!([finding("a.py", 1, "Private title")]))
        .await;
    let reading: i64 = sqlx::query_scalar(
        "INSERT INTO rule_readings (installation_id, repo_id, repo, status, limit_usd, claim,
                                    rule_count, finished_at)
         VALUES (5, 9, 'acme/web', 'done', 1, 1, 20, now()) RETURNING id",
    )
    .fetch_one(&panel.pool)
    .await
    .unwrap();
    let both = panel.html("/logs").await;
    assert_eq!(both.matches(">View log<").count(), 2);
    assert!(both.contains("20 rules") && !both.contains("Private title"));
    for (kind, has_rules) in [("review", false), ("reading", true)] {
        let html = panel.html(&format!("/logs?type={kind}")).await;
        assert_eq!(html.matches(">View log<").count(), 1);
        assert_eq!(html.contains("20 rules"), has_rules);
    }
    let detail = panel.html(&format!("/logs/reading/{reading}")).await;
    assert!(detail.contains("Rules of the repository"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn text_of_others_stays_text(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let patch = format!("@@ -1 +1 @@\n-{HOSTILE}\n+'{HOSTILE}' // {HOSTILE}");
    let hostile = json!({"filename": HOSTILE, "previous_filename": format!("old{HOSTILE}"),
                         "status": "renamed", "sha": "s", "changes": 2, "patch": patch});
    panel.fake.world().open(7, "aaa", vec![hostile]);
    let mut bad = finding(HOSTILE, 1, HOSTILE);
    for field in ["explanation", "example", "fingerprint"] {
        bad[field] = json!(HOSTILE);
    }
    bad["rule"] = json!({"text": HOSTILE, "source": HOSTILE, "is_own": false});
    let id = panel.review("aaa", &json!([bad])).await;
    sqlx::query(
        "UPDATE reviews SET title = $1, author = $1, head_ref = $1, base_ref = 'main',
                notes = ARRAY[$1], error = $1, summary = $2,
                dropped = $3",
    )
    .bind(HOSTILE)
    .bind(json!({
        "overview": HOSTILE, "change_type": "feature", "focus": [HOSTILE],
        "walkthrough": [{"label": HOSTILE, "files": [HOSTILE], "summary": HOSTILE}],
    }))
    .bind(
        json!([{"path": HOSTILE, "start_line": 1, "title": HOSTILE, "reason": HOSTILE,
                  "cause": "verifier", "calls": {}}]),
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    let call = panel.call(id, "find", 0.1, None).await;
    sqlx::query("UPDATE model_calls SET model = $1, gateway = $1")
        .bind(HOSTILE)
        .execute(&panel.pool)
        .await
        .unwrap();
    let shown = async |url: &str| {
        let html = panel.html(url).await;
        assert!(html.contains("alert"), "{url}: {html}");
        for bad in ["<script>alert", "<img src=x"] {
            assert!(!html.contains(bad), "{url} has {bad:?}");
        }
        // A filter needs the exact name to find it again, and nobody sees that or an address.
        let html = html.replace(" href=\"", " value=\"");
        let visible = html.split(" value=\"").enumerate().map(|(at, piece)| {
            let end = if at == 0 { 0 } else { piece.find('"').unwrap() };
            &piece[end..]
        });
        assert!(!visible.collect::<String>().contains('\u{202e}'), "{url}");
    };
    for layout in ["unified", "split"] {
        shown(&format!("/reviews/{id}/files?layout={layout}")).await;
        shown(&format!("/reviews/{id}/diff/0/0?layout={layout}")).await;
    }
    sqlx::query("UPDATE reviews SET repo = $1")
        .bind(HOSTILE)
        .execute(&panel.pool)
        .await
        .unwrap();
    for url in [
        "/reviews".to_owned(),
        "/logs".to_owned(),
        format!("/reviews/{id}"),
        format!("/reviews/{id}/findings"),
        format!("/reviews/{id}/log"),
        format!("/logs/review/{id}?step={call}"),
        format!("/reviews?q={}", "%22%3E%3Cscript%3Ealert(1)%3C/script%3E"),
    ] {
        shown(&url).await;
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn code_in_texts_looks_like_code(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let mut found = finding("a.py", 1, "`add` loses <b> a ` row");
    found["explanation"] = "It calls `x < 1`.".into();
    let id = panel.review("aaa", &json!([found])).await;
    sqlx::query(
        r#"UPDATE reviews SET title = 'Fix `total`', summary = '{"overview": "Adds `sum`.",
               "walkthrough": [], "focus": ["Look at `sum`."]}'"#,
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    let code = |text: &str| format!(r#"<code class="pb-code">{text}</code>"#);

    let html = panel.html(&format!("/reviews/{id}/findings")).await;
    let title = format!("<h3>{} loses &lt;b&gt; a ` row</h3>", code("add"));
    assert!(html.contains(&title), "{html}");
    assert!(html.contains(&code("x &lt; 1")), "{html}");
    assert!(html.contains(r#"aria-label="Mark: add loses "#), "{html}");
    let html = panel.html(&format!("/reviews/{id}")).await;
    assert_eq!(html.matches(&code("sum")).count(), 2, "{html}");
    for list in ["/reviews", "/logs", "/"] {
        let html = panel.html(list).await;
        assert!(html.contains(&format!("Fix {}", code("total"))), "{html}");
        assert!(!html.contains('`'), "{list}: {html}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_run_without_a_result_has_no_lone_dash_on_a_phone(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel.review("aaa", &json!([])).await;
    let empty = r#"is-short is-empty"#;
    assert!(!panel.html("/logs").await.contains(empty));
    sqlx::query("UPDATE reviews SET status = 'failed'")
        .execute(&panel.pool)
        .await
        .unwrap();
    let html = panel.html("/logs").await;
    assert_eq!(html.matches(empty).count(), 1, "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_can_be_asked_for_again_when_there_is_something_new(pool: PgPool) {
    let panel = Panel::start(pool).await;
    panel
        .fake
        .world()
        .open(7, "aaa", vec![file("a.py", "one()")]);
    let id = panel.review("aaa", &json!([])).await;
    let again = async || {
        let url = format!("/reviews/{id}/again");
        let (status, location) = panel.post(&url, "same-origin", "").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        location
    };
    assert_eq!(again().await, format!("/reviews/{id}?asked=same"));
    sqlx::query("UPDATE reviews SET is_partial = true")
        .execute(&panel.pool)
        .await
        .unwrap();
    let partial = again().await;
    assert_eq!(partial, format!("/reviews/{id}?asked=partial"));
    let told = "The next one also reads the files that this one left out.";
    assert!(panel.html(&partial).await.contains(told));
    panel
        .fake
        .world()
        .open(7, "bbb", vec![file("a.py", "two()")]);
    let queued = again().await;
    let new: i64 = sqlx::query_scalar("SELECT id FROM reviews WHERE head_sha = 'bbb'")
        .fetch_one(&panel.pool)
        .await
        .unwrap();
    assert_eq!(queued, format!("/reviews/{new}?asked=queued"));
    assert!(panel.html(&queued).await.contains("on its way"));
    panel.fake.world().pulls.get_mut(&7).unwrap().is_open = false;
    assert_eq!(again().await, format!("/reviews/{id}?asked=closed"));
    let down = Trouble::Refuse(503, vec![], "down");
    panel
        .fake
        .world()
        .go_wrong(Method::GET, "/pulls/7", 99, down);
    assert_eq!(again().await, format!("/reviews/{id}?asked=no_answer"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn marks_come_back_as_a_part_of_the_page(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let findings = json!([finding("a.py", 1, "One")]);
    let id = panel.review("aaa", &findings).await;
    // A made-up place to go back to is ignored.
    let url = format!("/marks?review={id}&tab=files&item=//evil.example");
    let body = format!("review={id}&claim=1&list=findings&position=0&mark=useful");
    let (_, back) = panel.post(&url, "same-origin", &body).await;
    assert_eq!(back, format!("/reviews/{id}/files"));
    let marks = panel.html(&format!("/reviews/{id}/marks")).await;
    assert_eq!(marks.matches(r#"aria-pressed="true""#).count(), 1);
    assert!(marks.contains("1 of 1") && !marks.contains("<html"));
}

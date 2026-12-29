use crate::fake::{Fake, file, findings};
use crate::knowledge::number;
use crate::support::{
    PASSWORD, TestServer, WEBHOOK_SECRET, finding, opened, outcome, serve, serve_with, triage,
    webhook,
};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{Request, Response, StatusCode};
use futures_util::future::join_all;
use knightsaber_server::{Mode, Settings, SettingsStore};
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

pub fn form(url: &str, cookie: &str, site: &str, body: &str) -> Request<Body> {
    Request::post(url)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, cookie)
        .header("sec-fetch-site", site)
        .body(Body::from(body.to_owned()))
        .unwrap()
}

fn page(cookie: &str) -> Request<Body> {
    page_at("/settings", cookie)
}

pub fn page_at(url: &str, cookie: &str) -> Request<Body> {
    Request::get(url)
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

pub async fn text(response: Response<Body>) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.into()).unwrap()
}

pub async fn sign_in(router: &Router) -> String {
    let body = format!("password={}", PASSWORD.replace(' ', "+"));
    let request = form("/sign-in", "", "same-origin", &body);
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    let (session, flags) = cookie.split_once("; ").unwrap();
    let expected = "Path=/; Max-Age=43200; Secure; HttpOnly; SameSite=Strict";
    assert_eq!(flags, expected);
    assert!(session.starts_with("__Host-session="));
    session.to_owned()
}

/// Opens a page that has to be there, and returns its text.
pub async fn open_page(router: &Router, cookie: &str, url: &str) -> String {
    let response = router.clone().oneshot(page_at(url, cookie)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{url}");
    text(response).await
}

/// Sends a form that is accepted, and returns where it leads.
pub async fn send_form(router: &Router, cookie: &str, url: &str, body: &str) -> String {
    let request = form(url, cookie, "same-origin", body);
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url} {body}");
    response.headers()[LOCATION].to_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_panel_needs_a_valid_session(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let visitor = server.send(page("")).await;
    assert_eq!(visitor.headers()[LOCATION], "/sign-in");
    let wrong = server
        .send(form("/sign-in", "", "same-origin", "password=guess"))
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert!(!wrong.headers().contains_key(SET_COOKIE));

    let cookie = sign_in(&server.router).await;
    assert_eq!(server.send(page(&cookie)).await.status(), StatusCode::OK);
    server
        .send(form("/sign-out", &cookie, "same-origin", ""))
        .await;
    let after = server.send(page(&cookie)).await;
    assert_eq!(after.status(), StatusCode::SEE_OTHER);
}

/// Without https, browsers do not say where a request comes from.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_sign_in_says_that_it_needs_https(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let explained = "This page needs https";
    let shown = server.send(page_at("/sign-in", "")).await;
    assert_eq!(shown.status(), StatusCode::OK);
    let shown = text(shown).await;
    assert!(
        shown.contains(explained) && !shown.contains("<form"),
        "{shown}"
    );

    let mut sent = form("/sign-in", "", "", "password=guess");
    sent.headers_mut().remove("sec-fetch-site");
    let refused = server.send(sent).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(text(refused).await.contains(explained));

    let mut safe = page_at("/sign-in", "");
    let site = "none".parse().unwrap();
    safe.headers_mut().insert("sec-fetch-site", site);
    let form = text(server.send(safe).await).await;
    assert!(
        form.contains("<form") && !form.contains(explained),
        "{form}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn settings_in_an_older_shape_fall_back_to_the_defaults(pool: PgPool) {
    let store = SettingsStore::new(pool.clone());
    let server = TestServer::start(pool, Mode::Live).await;
    let cookie = sign_in(&server.router).await;
    let model = json!({"review": "m", "summary": ""});
    sqlx::query("UPDATE settings SET data = $1")
        .bind(json!({
            "route": ["open_router", null], "mode": "live",
            "models": {"mesh_api": model, "open_router": model, "anthropic": model, "gemini": model},
        }))
        .execute(&server.pool)
        .await
        .unwrap();
    assert_eq!(store.load().await.unwrap(), Settings::default());

    // This server holds only a MeshAPI key, which none of the defaults uses.
    let html = text(server.send(page(&cookie)).await).await;
    let home = text(server.send(page_at("/", &cookie)).await).await;
    for steps in [
        "Find, Sort and 2 more",
        "Check the guides, Verify and 14 more",
    ] {
        let missing = format!("{steps} cannot run: OpenRouter has no API key");
        assert!(html.contains(&missing), "{missing}");
        assert!(home.contains(&missing), "{missing}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_panel_keeps_bugs_remarks_missing_tests_and_dropped_findings_apart(pool: PgPool) {
    let fake = Fake::start().await;
    {
        let mut world = fake.world();
        let files = ["one()", "two()", "three()", "four()", "five()", "six()"];
        let files = files.iter().enumerate();
        let files = files.map(|(index, line)| file(&format!("{index}.py"), line));
        world.open(7, "aaa", files.collect());
        let mut found = findings(&[
            ("0.py", "one()"),
            ("1.py", "two()"),
            ("2.py", "three()"),
            ("4.py", "five()"),
            ("5.py", "six()"),
        ]);
        found[0]["title"] = json!("Unproven bug");
        found[1]["title"] = json!("Slow loop");
        found[1]["category"] = json!("performance");
        found[2]["title"] = json!("Imagined \u{0} bug");
        found[3]["title"] = json!("Tiny slip");
        found[4]["title"] = json!("Same bug elsewhere");
        world.findings = found;
        // They are compared without the refuted finding and with the unproven one last.
        world.triage = triage(&["comment", "list", "comment", "comment"]);
        world.triage["decisions"][2]["same_cause_as"] = json!(1);
        let mut untested = finding("3.py", "four()");
        untested["title"] = json!("Refunds have no test");
        world.missing_tests = json!([{"harm": "money", "finding": untested}]);
        let verdict = |number: u8, ruling: &str, proof: &str, reason: &str| {
            json!({"finding": number, "ruling": ruling, "impact": "high", "proof": proof,
                   "reason": reason})
        };
        world.verdicts = json!([
            verdict(1, "unclear", "", "Depends."),
            verdict(2, "confirmed", "", "It is."),
            verdict(4, "confirmed", "", "It is."),
            verdict(5, "confirmed", "", "It is."),
            verdict(3, "refuted", "three()", "A guard \u{0} prevents it."),
        ]);
    }
    let (router, _stop) = serve(pool.clone(), Mode::Silent, &fake.url).await;
    let send = async |request| router.clone().oneshot(request).await.unwrap();
    send(webhook(&opened("aaa"), WEBHOOK_SECRET)).await;
    assert_eq!(outcome(&pool, "aaa").await, "saved");

    let cookie: &str = &sign_in(&router).await;
    let id = number(&pool, "SELECT id FROM reviews").await;
    let html = text(send(page_at(&format!("/reviews/{id}/findings"), cookie)).await).await;
    let place = |text: &str| {
        html.find(text)
            .unwrap_or_else(|| panic!("no {text} in {html}"))
    };
    let order = [
        "Slow loop",
        "Refunds have no test",
        "Tiny slip",
        "Left out",
        "Imagined  bug",
        "A guard  prevents it.",
        "Same bug elsewhere",
        "Same cause as another finding.",
    ];
    assert!(order.map(place).is_sorted(), "{html}");
    assert!(place("Unproven bug") < place("Left out"));
    assert_eq!(html.matches("Not certain").count(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn findings_of_a_silent_review_can_be_marked_and_are_counted_once(pool: PgPool) {
    let fake = Fake::start().await;
    {
        let mut world = fake.world();
        let lines = [("0.py", "one()"), ("1.py", "two()"), ("2.py", "three()")];
        let files = lines.iter().map(|(name, line)| file(name, line));
        world.open(7, "aaa", files.collect());
        world.findings = findings(&lines);
        let verdict = |number: u8, ruling: &str, proof: &str| {
            json!({"finding": number, "ruling": ruling, "impact": "high", "proof": proof,
                   "reason": "Because."})
        };
        world.verdicts = json!([
            verdict(1, "confirmed", ""),
            verdict(2, "confirmed", ""),
            verdict(3, "refuted", "three()"),
        ]);
        world.triage = triage(&["comment", "list"]);
    }
    let (router, _stop) = serve(pool.clone(), Mode::Silent, &fake.url).await;
    let send = async |request| router.clone().oneshot(request).await.unwrap();
    send(webhook(&opened("aaa"), WEBHOOK_SECRET)).await;
    assert_eq!(outcome(&pool, "aaa").await, "saved");
    // The minor finding is carried over to this review, but must not count twice.
    let changed = vec![file("0.py", "new()"), file("1.py", "two()")];
    fake.world().open(7, "bbb", changed);
    fake.world().findings = json!([]);
    send(webhook(&opened("bbb"), WEBHOOK_SECRET)).await;
    assert_eq!(outcome(&pool, "bbb").await, "saved");
    let requests = fake.world().requests;

    let cookie: &str = &sign_in(&router).await;
    let (id, claim): (i64, i32) =
        sqlx::query_as("SELECT id, claim FROM reviews WHERE head_sha = 'aaa'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let body = |claim: i32, list: &str, position: usize, mark: &str| {
        format!("review={id}&claim={claim}&list={list}&position={position}&mark={mark}")
    };
    let later = number(&pool, "SELECT id FROM reviews WHERE head_sha = 'bbb'").await;
    let url = &format!("/marks?review={later}&tab=findings&item=findings-0");
    let mark = async |list: &str, position: usize, mark: &str| {
        let body = body(claim, list, position, mark);
        send(form(url, cookie, "same-origin", &body)).await.status()
    };
    // Useful, trivial, wrong and not marked, for each place in turn.
    let totals = async || {
        let html = text(send(page_at("/reviews/marks", cookie)).await).await;
        let start = html.find("mark-totals").unwrap();
        let table = &html[start..start + html[start..].find("</tbody>").unwrap()];
        assert_eq!(table.matches(">reviewer<").count(), 3, "{table}");
        let cells = table.split("<span data-count=").skip(1);
        let numbers = cells.map(|cell| {
            let number = cell.split(['>', '<']).nth(1).unwrap();
            number.parse::<u8>().unwrap()
        });
        numbers.collect::<Vec<_>>()
    };
    // Counting reads every review, so the list only leads to the numbers.
    let list = text(send(page_at("/reviews", cookie)).await).await;
    assert!(list.contains(r#"href="/reviews/marks""#), "{list}");
    assert!(!list.contains("data-count="), "{list}");
    let unmarked = [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1];
    assert_eq!(totals().await, unmarked);

    for (cookie, site, claim_offset, status) in [
        (cookie, "cross-site", 0, StatusCode::FORBIDDEN),
        ("", "same-origin", 0, StatusCode::SEE_OTHER),
        (cookie, "same-origin", 1, StatusCode::CONFLICT),
    ] {
        let sent = body(claim + claim_offset, "findings", 0, "useful");
        assert_eq!(send(form(url, cookie, site, &sent)).await.status(), status);
    }
    assert_eq!(mark("findings", 2, "useful").await, StatusCode::CONFLICT);
    let unknown = mark("findings", 0, "splendid").await;
    assert_eq!(unknown, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(totals().await, unmarked);

    for (list, position, value) in [
        ("findings", 0, "useful"),
        ("findings", 1, "useful"),
        ("findings", 1, "trivial"),
        ("dropped", 0, "wrong"),
    ] {
        assert_eq!(mark(list, position, value).await, StatusCode::SEE_OTHER);
    }
    let again = body(claim, "findings", 0, "useful");
    let saved = send(form(url, cookie, "same-origin", &again)).await;
    let back = format!("/reviews/{later}/findings#finding-0");
    assert_eq!(saved.headers()[LOCATION], back.as_str());
    assert_eq!(totals().await, [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0]);
    assert_eq!(fake.world().requests, requests, "a mark left the server");
    // The later review shows the open finding with the mark that it got in the first one.
    for (review, marked) in [(id, 3), (later, 1)] {
        let url = format!("/reviews/{review}/findings");
        let html = text(send(page_at(&url, cookie)).await).await;
        assert_eq!(
            html.matches(r#"aria-pressed="true""#).count(),
            marked,
            "{html}"
        );
    }
    for (list, position) in [("findings", 0), ("findings", 1), ("dropped", 0)] {
        assert_eq!(mark(list, position, "clear").await, StatusCode::SEE_OTHER);
    }
    assert_eq!(totals().await, unmarked);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn older_reviews_are_reached_page_by_page(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status)
         SELECT 5, 9, 'acme/web', number, 'aaa', 'main', 'saved'
         FROM generate_series(1, 51) AS number ORDER BY number",
    )
    .execute(&server.pool)
    .await
    .unwrap();
    let cookie = sign_in(&server.router).await;
    let newest = text(server.send(page_at("/reviews", &cookie)).await).await;
    assert_eq!(newest.matches(">View review<").count(), 50);
    let older = newest.split(r#"rel="next" href=""#).nth(1).unwrap();
    let older = older.split('"').next().unwrap().replace("&amp;", "&");
    let last = text(server.send(page_at(&older, &cookie)).await).await;
    assert_eq!(last.matches(">View review<").count(), 1);
    assert!(last.contains("#1<") && !last.contains(r#"rel="next""#));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_panel_escapes_text_and_never_shows_keys(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              error)
         VALUES (5, 9, 'acme/web', 7, 'aaa', 'main', 'failed', '<script>alert(1)</script>')",
    )
    .execute(&server.pool)
    .await
    .unwrap();
    let cookie = sign_in(&server.router).await;
    let reviews = text(server.send(page_at("/reviews", &cookie)).await).await;
    assert!(!reviews.contains("<script>alert"));
    assert!(reviews.contains("alert(1)"));
    let providers = page_at("/settings/providers", &cookie);
    let html = text(server.send(providers).await).await;
    assert!(!html.contains(">key<"));
    assert!(html.contains("From .env"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn guessing_gets_slower_for_the_guesser_and_not_for_the_admin(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let attempt = |client: &str, password: &str| {
        let mut request = form(
            "/sign-in",
            "",
            "same-origin",
            &format!("password={password}"),
        );
        let named = format!("192.0.2.66, {client}").parse().unwrap();
        request.headers_mut().insert("x-forwarded-for", named);
        server.send(request)
    };
    let right = PASSWORD.replace(' ', "+");
    // All at once, so that none can slip through while the others are being checked.
    let guesses = join_all((0..12).map(|_| attempt("198.51.100.1", "guess"))).await;
    let count = |status| {
        guesses
            .iter()
            .filter(|guess| guess.status() == status)
            .count()
    };
    assert_eq!(count(StatusCode::UNAUTHORIZED), 5);
    assert_eq!(count(StatusCode::TOO_MANY_REQUESTS), 7);

    let blocked = attempt("198.51.100.1", &right).await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.headers().contains_key("retry-after"));
    assert!(text(blocked).await.contains("Try again in"));
    let admin = attempt("198.51.100.2", &right).await;
    assert_eq!(admin.status(), StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn another_password_ends_every_session(pool: PgPool) {
    let server = TestServer::start(pool.clone(), Mode::Silent).await;
    let cookie = sign_in(&server.router).await;
    let after_restart = async |password: &str| {
        let url = server.outside.uri();
        let (router, _stop) = serve_with(pool.clone(), Mode::Silent, &url, |app| {
            app.admin_password = password.into();
        })
        .await;
        router.oneshot(page(&cookie)).await.unwrap().status()
    };
    assert_eq!(after_restart(PASSWORD).await, StatusCode::OK);
    assert_eq!(
        after_restart("another long password").await,
        StatusCode::SEE_OTHER
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn pages_cannot_be_framed_stored_or_sniffed(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let cookie = sign_in(&server.router).await;
    let sign_in_page = Request::get("/sign-in").body(Body::empty()).unwrap();
    let reviews = page_at("/reviews", &cookie);
    for request in [page(&cookie), reviews, page(""), sign_in_page] {
        let response = server.send(request).await;
        for (name, value) in [
            ("x-frame-options", "DENY"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
            ("referrer-policy", "same-origin"),
        ] {
            assert_eq!(response.headers()[name], value);
        }
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap();
        assert!(policy.contains("default-src 'none'") && policy.contains("frame-ancestors 'none'"));
    }
}

/// Every file that a page names is served, may be kept for good, and changes its address with its
/// content.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn pages_name_files_that_exist(pool: PgPool) {
    let server = TestServer::start(pool, Mode::Silent).await;
    let html = text(server.send(page_at("/sign-in", "")).await).await;
    let links = html.split("=\"/assets/").skip(1);
    let links: Vec<_> = links.map(|rest| rest.split('"').next().unwrap()).collect();
    assert_eq!(links.len(), 13, "{html}");
    for link in links {
        let answer = server.send(page_at(&format!("/assets/{link}"), "")).await;
        assert_eq!(answer.status(), StatusCode::OK, "{link}");
        assert!(
            answer.headers()["cache-control"]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        assert!(link.contains("?v=") || link.ends_with(".woff2"), "{link}");
    }
}

/// One field that this version cannot read is no reason to lose all others.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn unreadable_settings_are_never_replaced_by_the_defaults(pool: PgPool) {
    let panel = crate::providers::Panel::open(pool.clone()).await;
    panel.add_open_router().await;
    let store = SettingsStore::new(pool.clone());
    let mut settings = store.load().await.unwrap();
    settings.mode = Mode::Live;
    settings.zero_retention.is_on = true;
    settings.ignored_paths = vec!["legal/**".into()];
    store.save(&settings).await.unwrap();
    assert!(!panel.page("/settings").await.contains("cannot be read"));

    let damage = r#"UPDATE settings
                    SET data = jsonb_set(data, '{finder}', '[["a_newer_provider", "x"], null]')"#;
    sqlx::query(damage).execute(&pool).await.unwrap();
    // Everything that a refused form could have changed.
    let stored = async || -> Vec<String> {
        sqlx::query_scalar(
            "SELECT data::text FROM settings
             UNION ALL SELECT data::text FROM proof_settings
             UNION ALL SELECT concat_ws(' ', provider, id, is_on) FROM provider_models
             UNION ALL SELECT concat_ws(' ', step, text) FROM step_prompts
             UNION ALL SELECT id FROM providers ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = stored().await;
    for (url, body) in [
        ("/settings/checks", "callers=true"),
        ("/settings/zero-retention", "is_on=false"),
        (
            "/settings/proofs-and-rules",
            "proof_usd=9&proof_minutes=30&reading_usd=1&runner=auto",
        ),
        ("/agent-setup/prompts/steps/summarize/switch", "switch=off"),
        ("/settings/open_router/model", "on=acme%2Ffree"),
        ("/settings/add/open_router/models", "model=acme%2Ffree"),
        ("/settings/open_router/remove", ""),
    ] {
        let request = form(url, &panel.cookie, "same-origin", body);
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let said = text(answer).await;
        assert_eq!(stored().await, before, "{url} answered {status}: {said}");
        assert_eq!(status, StatusCode::CONFLICT, "{url}: {said}");
        assert!(said.starts_with("Nothing was saved"), "{url}: {said}");
    }
    for page in [
        "/",
        "/settings",
        "/settings/spending",
        "/agent-setup/prompts",
    ] {
        let html = panel.page(page).await;
        assert!(
            html.contains("The stored settings cannot be read"),
            "{page}"
        );
    }

    // Once the row is repaired, everything is as it was, and changes are saved again.
    let repair = "UPDATE settings SET data = jsonb_set(data, '{finder}', $1)";
    let finder = serde_json::to_value(&settings.finder).unwrap();
    sqlx::query(repair)
        .bind(finder)
        .execute(&pool)
        .await
        .unwrap();
    panel.send("/settings/checks", "callers=true").await;
    settings.shows_callers = true;
    assert_eq!(store.load().await.unwrap(), settings);
}

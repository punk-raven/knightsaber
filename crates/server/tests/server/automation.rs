//! Reviews and proofs that start by themselves or by hand, and what every page says about it.

use axum::Router;
use axum::body::Body;
use axum::http::header::LOCATION;
use axum::http::{Response, StatusCode};
use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_server::{Mode, SettingsStore};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tower::ServiceExt;

use crate::admin::{form, page_at, sign_in, text};
use crate::fake::Fake;
use crate::faults::{Site, hours_ago, swept, wait_until};
use crate::onboarding::without_app;
use crate::strangers::{ASK, comment, comment_on, listed, open_by};
use crate::support::{
    WEBHOOK_SECRET, models, opened, outcome, save_settings, serve_saved, serve_with, signed,
};

struct Panel<'a> {
    router: &'a Router,
    cookie: String,
}

impl<'a> Panel<'a> {
    async fn of(router: &'a Router) -> Self {
        let cookie = sign_in(router).await;
        Self { router, cookie }
    }

    async fn get(&self, url: &str) -> Response<Body> {
        let request = page_at(url, &self.cookie);
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn html(&self, url: &str) -> String {
        let response = self.get(url).await;
        assert_eq!(response.status(), StatusCode::OK, "{url}");
        text(response).await
    }

    /// Sends a form and returns where it leads.
    async fn send(&self, url: &str, body: &str) -> String {
        let request = form(url, &self.cookie, "same-origin", body);
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url} {body}");
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    async fn reviews(&self, mode: &str) {
        let body = format!("mode={mode}");
        let page = self.send("/settings/automatic-reviews", &body).await;
        assert_eq!(page, "/settings/automation?done=saved");
    }

    /// The words of the line on top of a page, without what unfolds.
    async fn strip(&self, url: &str) -> String {
        let html = self.html(url).await;
        assert_eq!(html.matches("class=\"pb-starts\"").count(), 1, "{url}");
        let strip = html.split("class=\"pb-starts\"").nth(1).unwrap();
        let strip = strip.split("</section>").next().unwrap();
        let strip = strip.split("<details").next().unwrap();
        let strip = strip
            .split_inclusive("</p>")
            .filter(|part| part.ends_with("</p>"));
        let strip: String = strip.collect();
        let mut words = String::new();
        for part in strip.split('<').skip(1) {
            words.push_str(part.split_once('>').unwrap().1);
            if part.starts_with("/p>") {
                words.push(' ');
            }
        }
        words.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

fn event(action: &str, head: &str) -> Value {
    let mut event = opened(head);
    event["action"] = json!(action);
    event["pull_request"]["title"] = json!("Add totals");
    event["pull_request"]["user"] = json!({"login": "dev"});
    event
}

/// Every review with its status, by number and in the order they came.
async fn stored(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as("SELECT head_sha, status::text FROM reviews ORDER BY number, id")
        .fetch_all(pool)
        .await
        .unwrap()
}

fn rows(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(head, status): &(&str, &str)| (head.to_string(), status.to_string());
    expected.iter().map(owned).collect()
}

/// Lets the server look for pull requests again, like it does each hour.
async fn search(pool: &PgPool, router: &Router) {
    sqlx::query("UPDATE sweeps SET swept_until = now() - interval '2 hours'")
        .execute(pool)
        .await
        .unwrap();
    let event = json!({"action": "added", "installation": {"account": {"login": "acme"}}});
    let body = event.to_string().into();
    let request = signed("installation_repositories", body, WEBHOOK_SECRET);
    router.clone().oneshot(request).await.unwrap();
    wait_until(async || swept(pool).await).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn events_start_no_review_while_someone_has_to_ask(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    let panel = Panel::of(&site.router).await;
    panel.reviews("manual").await;
    for (action, head) in [
        ("opened", "aaa"),
        ("synchronize", "bbb"),
        ("reopened", "bbb"),
        ("ready_for_review", "bbb"),
    ] {
        open_by(&site.fake, 7, head, "dev");
        let answer = site.event(&event(action, head)).await;
        assert_eq!(answer, StatusCode::ACCEPTED, "{action}");
    }
    let expected = rows(&[("aaa", "superseded"), ("bbb", "waiting")]);
    assert_eq!(stored(&site.pool).await, expected);
    let list = panel.html("/reviews").await;
    assert!(list.contains("Add totals") && list.contains("Waits until someone starts it"));
    let id: i64 = sqlx::query_scalar("SELECT id FROM reviews WHERE head_sha = 'bbb'")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let page = panel.html(&format!("/reviews/{id}")).await;
    assert!(page.contains("Reviews are set to Manual"), "{page}");
    assert!(page.contains("Start review") && !page.contains("Review again"));

    // Who may ask is the same as ever.
    comment_on(&site, &comment(1, 7, "stranger", ASK)).await;
    wait_until(async || {
        let answered = "SELECT count(*) FROM review_requests WHERE answered_at IS NOT NULL";
        let answered: i64 = sqlx::query_scalar(answered)
            .fetch_one(&site.pool)
            .await
            .unwrap();
        answered == 1
    })
    .await;
    assert_eq!(stored(&site.pool).await, expected);
    assert!(site.fake.world().prompts.is_empty(), "nobody has asked yet");
    assert!(site.fake.world().checks.is_empty(), "nothing is said yet");
    comment_on(&site, &comment(2, 7, "dev", ASK)).await;
    site.until("the review is posted", async || {
        site.status("bbb").await.as_deref() == Some("posted")
    })
    .await;

    // The next commit waits again, and goes on waiting after the switch back.
    open_by(&site.fake, 7, "ccc", "dev");
    site.event(&event("synchronize", "ccc")).await;
    assert_eq!(site.outcome("ccc").await, "waiting");
    panel.reviews("automatic").await;
    open_by(&site.fake, 8, "other", "dev");
    let mut other = event("opened", "other");
    other["number"] = json!(8);
    site.event(&other).await;
    assert_eq!(site.outcome("other").await, "posted");
    assert_eq!(site.outcome("ccc").await, "waiting");
    open_by(&site.fake, 7, "ddd", "dev");
    site.event(&event("synchronize", "ddd")).await;
    assert_eq!(site.outcome("ddd").await, "posted");
}

/// Someone has started it, so a push must not leave it with a result for an old commit.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_under_way_moves_on_to_the_new_commit(pool: PgPool) {
    save_settings(&pool, Mode::Silent).await;
    let fake = Fake::start().await;
    open_by(&fake, 7, "bbb", "dev");
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              available_at)
         VALUES (5, 9, 'acme/web', 7, 'aaa', 'main', 'queued', now() + interval '1 hour')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (router, _stop) = serve_saved(pool.clone(), &fake.url, |_| {}).await;
    Panel::of(&router).await.reviews("manual").await;
    let body = event("synchronize", "bbb").to_string().into();
    let request = signed("pull_request", body, WEBHOOK_SECRET);
    router.clone().oneshot(request).await.unwrap();
    assert_eq!(outcome(&pool, "bbb").await, "saved");
    let expected = rows(&[("aaa", "superseded"), ("bbb", "saved")]);
    assert_eq!(stored(&pool).await, expected);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn searches_start_only_what_someone_asked_for(pool: PgPool) {
    let fake = Fake::start().await;
    fake.world().installed_at = Some(hours_ago(48));
    let update = |number: i64, head: &str, updated_at: String| {
        open_by(&fake, number, head, "dev");
        let mut world = fake.world();
        let pull = world.pulls.get_mut(&number).unwrap();
        pull.created_at = hours_ago(20);
        pull.updated_at = updated_at;
    };
    update(1, "one", hours_ago(1));
    update(2, "two", hours_ago(1));
    let (router, first) =
        serve_with(pool.clone(), Mode::Silent, "http://127.0.0.1:1", |_| {}).await;
    Panel::of(&router).await.reviews("manual").await;
    drop(first);

    let (router, _stop) = serve_saved(pool.clone(), &fake.url, |_| {}).await;
    wait_until(async || swept(&pool).await).await;
    let expected = rows(&[("one", "waiting"), ("two", "waiting")]);
    assert_eq!(stored(&pool).await, expected);

    // Later searches find a new commit, a new pull request and a comment.
    update(2, "two-b", hours_ago(1));
    update(3, "three", hours_ago(1));
    fake.world().comments = vec![listed(10, 3, "boss", &hours_ago(1))];
    search(&pool, &router).await;
    wait_until(async || outcome(&pool, "three").await == "saved").await;
    let expected = rows(&[
        ("one", "waiting"),
        ("two", "superseded"),
        ("two-b", "waiting"),
        ("three", "saved"),
    ]);
    assert_eq!(stored(&pool).await, expected);

    // Nothing from before the switch is reviewed, not even what was not known yet.
    update(4, "four", hours_ago(1));
    Panel::of(&router).await.reviews("automatic").await;
    search(&pool, &router).await;
    let mut expected = expected;
    expected.extend(rows(&[("four", "waiting")]));
    assert_eq!(stored(&pool).await, expected);
    assert_eq!(fake.world().prompts.len(), 1);

    let soon = OffsetDateTime::now_utc() + time::Duration::MINUTE;
    let soon = soon.format(&Rfc3339).unwrap();
    // A comment changes the time as well, but not the commit.
    update(1, "one", soon.clone());
    update(4, "four-b", soon);
    search(&pool, &router).await;
    assert_eq!(outcome(&pool, "four-b").await, "saved");
    assert_eq!(outcome(&pool, "one").await, "waiting");
}

/// Stores a repository that the App was found on.
async fn know_repo(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO sweeps (repo_id, installation_id, repo, swept_until, searched)
         VALUES (9, 5, 'acme/web', now(), true)",
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_and_a_proof_start_in_the_panel(pool: PgPool) {
    know_repo(&pool).await;
    let fake = Fake::start().await;
    fake.world().installed_at = Some(hours_ago(1));
    let site = Site::start_around(fake, pool, Mode::Silent, |_| {}).await;
    let panel = Panel::of(&site.router).await;
    panel.reviews("manual").await;
    open_by(&site.fake, 7, "aaa", "stranger");
    assert!(
        panel
            .html("/reviews")
            .await
            .contains("Review a pull request")
    );
    for wrong in ["repo=9&number=8", "repo=10&number=7", "repo=9&number=x"] {
        let page = panel.send("/reviews/start", wrong).await;
        assert_eq!(page, "/reviews?asked=no_access", "{wrong}");
        assert!(
            panel
                .html(&page)
                .await
                .contains("cannot read this pull request")
        );
    }
    let page = panel.send("/reviews/start", "repo=9&number=%237").await;
    let id: i64 = sqlx::query_scalar("SELECT id FROM reviews")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(page, format!("/reviews/{id}?asked=queued"));
    // The admin answers for a stranger, like someone who comments.
    assert_eq!(site.outcome("aaa").await, "saved");

    let prove = format!("/reviews/{id}/prove");
    let asked = async || -> Vec<(String, String, bool)> {
        sqlx::query_as("SELECT head_sha, title, from_panel FROM proofs ORDER BY id")
            .fetch_all(&site.pool)
            .await
            .unwrap()
    };
    site.fake.world().pulls.get_mut(&7).unwrap().is_open = false;
    for (url, body) in [(&*prove, ""), ("/reviews/start", "repo=9&number=7")] {
        let page = panel.send(url, body).await;
        assert!(page.ends_with("?asked=closed"), "{page}");
        assert!(
            panel
                .html(&page)
                .await
                .contains("closed, so nothing was started")
        );
    }
    assert!(asked().await.is_empty());
    let nothing = panel.get("/reviews/999/prove").await.status();
    assert_eq!(nothing, StatusCode::METHOD_NOT_ALLOWED);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn old_addresses_of_settings_still_work(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    let panel = Panel::of(&site.router).await;
    let old = panel.get("/settings/agent-setup").await;
    assert_eq!(old.status(), StatusCode::SEE_OTHER);
    assert_eq!(old.headers()[LOCATION], "/settings/proofs-and-rules");
    let limits = "runner=auto&proof_usd=1&proof_minutes=10&reading_usd=1";
    let saved = panel.send("/settings/agent-setup", limits).await;
    assert_eq!(saved, "/settings/proofs-and-rules?done=saved");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn every_page_says_how_to_start_a_review_and_a_proof(pool: PgPool) {
    know_repo(&pool).await;
    let fake = Fake::start().await;
    fake.world().installed_at = Some(hours_ago(1));
    let site = Site::start_around(fake, pool, Mode::Silent, |_| {}).await;
    let panel = Panel::of(&site.router).await;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              finished_at)
         VALUES (5, 9, 'acme/web', 7, 'aaa', 'main', 'saved', now()) RETURNING id",
    )
    .fetch_one(&site.pool)
    .await
    .unwrap();
    let switch = async |models: &str, is_on: bool| {
        sqlx::query(
            "INSERT INTO provider_models (provider, id, name, is_on)
             SELECT 'mesh_api', id, id, $2 FROM unnest(string_to_array($1, ' ')) AS id
             ON CONFLICT (provider, id) DO UPDATE SET is_on = excluded.is_on",
        )
        .bind(models)
        .bind(is_on)
        .execute(&site.pool)
        .await
        .unwrap();
    };
    let silent = "Silent mode, so nothing is posted";
    let both =
        format!("Review: starts by itself, or comment /review Proof: comment /prove {silent}");
    for page in [
        "/",
        "/reviews",
        &format!("/reviews/{id}"),
        &format!("/reviews/{id}/findings"),
        "/logs",
        &format!("/logs/review/{id}"),
        "/agent-setup/prompts",
        "/agent-setup/proofs",
        "/agent-setup/proofs/results",
        "/agent-setup/knowledge",
        "/settings",
        "/settings/automation",
        "/settings/proofs-and-rules",
        "/settings/memory",
        "/settings/spending",
        "/settings/providers",
        "/settings/mesh_api",
        "/settings/github",
        "/settings/github/add",
    ] {
        assert_eq!(panel.strip(page).await, both, "{page}");
    }

    panel.reviews("manual").await;
    panel
        .send("/settings/automatic-proofs", "mode=automatic")
        .await;
    let manual = "Review: comment /review Proof: starts after the review, or comment /prove";
    assert_eq!(panel.strip("/").await, format!("{manual} {silent}"));
    let page = panel.html("/settings/automation").await;
    assert!(page.contains("a proof only follows a review that someone has started"));
    panel.send("/settings/mode", "mode=live_for_sure").await;
    assert_eq!(panel.strip("/").await, manual);
    let scope = "a_day=5&repos=acme%2Fweb";
    panel.send("/settings/automatic-proofs/scope", scope).await;
    let one = "Proof: starts after the review in 1 repository, or comment /prove";
    assert!(panel.strip("/").await.ends_with(one));

    let off = "not possible, no model for it is on";
    let store = SettingsStore::new(site.pool.clone());
    let mut settings = store.load().await.unwrap();
    let planner = models(GatewayKind::MeshApi, "planner");
    settings.models.insert(CallStep::PlanProof, planner);
    store.save(&settings).await.unwrap();
    let review = "Review: comment /review";
    assert_eq!(panel.strip("/").await, format!("{review} Proof: {off}"));
    switch("planner", true).await;
    assert_eq!(panel.strip("/").await, format!("{review} {one}"));
    switch("reviewer", false).await;
    assert_eq!(panel.strip("/").await, format!("Review: {off} {one}"));
    switch("reviewer", true).await;
    sqlx::query("UPDATE providers SET is_on = false")
        .execute(&site.pool)
        .await
        .unwrap();
    assert_eq!(
        panel.strip("/").await,
        format!("Review: {off} Proof: {off}")
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_an_app_the_line_leads_to_it_and_the_setup_has_none(pool: PgPool) {
    let fake = Fake::start().await;
    let (router, _stop) = serve_with(pool, Mode::Silent, &fake.url, without_app).await;
    let panel = Panel::of(&router).await;
    let line = panel.strip("/settings/automation").await;
    assert!(line.contains("no GitHub App is connected"), "{line}");
    assert!(!line.contains("/review"), "{line}");
    let setup = panel.html("/setup/github").await;
    assert!(!setup.contains("class=\"pb-starts\""));
}

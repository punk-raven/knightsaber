//! The button at the top of Home: how the server stands with GitHub, and which repository is shown.

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::header::LOCATION;
use axum::http::{Method, Response, StatusCode};
use knightsaber_server::{AllowedAccounts, App, Mode};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;

use crate::admin::{form, open_page, page_at, sign_in, text};
use crate::fake::{Fake, OtherAccount, Trouble};
use crate::faults::wait_until;
use crate::support::{WEBHOOK_SECRET, serve_with, signed};

const CONNECT: &str = "Connect GitHub";
const OPEN: &str = "/settings/github/open";
const INSTALL: &str = "https://github.com/apps/knightsaber-acme/installations/new";
const FROM_GITHUB: &str = "/setup/repositories?installation_id=5&setup_action=update";
/// A failed look at GitHub is not repeated before.
const FAILURE_KEPT: Duration = Duration::from_millis(10_200);

/// A server with its App in the environment.
struct Home {
    fake: Fake,
    pool: PgPool,
    router: Router,
    cookie: String,
    _stop: DropGuard,
}

impl Home {
    /// The App is installed on `acme` with the repository `acme/web`.
    async fn installed(pool: PgPool) -> Self {
        Self::start(pool, Some("2026-01-01T00:00:00Z"), |_| {}).await
    }

    async fn start(
        pool: PgPool,
        installed_at: Option<&str>,
        change: impl FnOnce(&mut App),
    ) -> Self {
        let fake = Fake::start().await;
        fake.world().installed_at = installed_at.map(str::to_owned);
        let (router, stop) = serve_with(pool.clone(), Mode::Silent, &fake.url, change).await;
        let cookie = sign_in(&router).await;
        Self {
            fake,
            pool,
            router,
            cookie,
            _stop: stop,
        }
    }

    async fn get(&self, url: &str) -> Response<Body> {
        let request = page_at(url, &self.cookie);
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn page(&self, url: &str) -> String {
        open_page(&self.router, &self.cookie, url).await
    }

    /// Where a page leads.
    async fn target(&self, url: &str) -> String {
        let response = self.get(url).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url}");
        response.headers()[LOCATION].to_str().unwrap().to_owned()
    }

    /// GitHub tells that something changed about an installation.
    async fn event(&self, account: &str) {
        let event = json!({
            "action": "deleted", "installation": {"id": 5, "account": {"login": account}},
        });
        let event = signed("installation", event.to_string().into(), &WEBHOOK_SECRET);
        let answer = self.router.clone().oneshot(event).await.unwrap();
        assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    }

    async fn review(&self, repo_id: i64, repo: &str, head: &str, mark: Option<&str>) -> i64 {
        let finding = json!([{
            "path": "a.py", "start_line": 1, "end_line": 1, "severity": "must_fix",
            "category": "functional_correctness", "title": format!("Bug in {head}"),
            "explanation": "", "example": "", "evidence": "", "replacement": "",
            "outcome": "comment", "mark": mark,
        }]);
        sqlx::query_scalar(
            "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                                  finished_at, title, findings)
             VALUES (5, $1, $2, 7, $3, 'main', 'saved', now(), $4, $5)
             RETURNING id",
        )
        .bind(repo_id)
        .bind(repo)
        .bind(head)
        .bind(format!("Change {head}"))
        .bind(finding)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// A model call of a review that began and took so many seconds.
    async fn call(&self, review: i64, claim: i32, began: i64, took: i64) {
        sqlx::query(
            "INSERT INTO model_calls (review_id, claim, step, gateway, model, input_tokens,
                                      output_tokens, turns, offset_ms, duration_ms, cost_usd,
                                      estimated_usd)
             VALUES ($1, $2, 'find_problems', 'gemini', 'x', 1, 1, 1, $3 * 1000, $4 * 1000, 0, 0)",
        )
        .bind(review)
        .bind(claim)
        .bind(began)
        .bind(took)
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

/// The menu, without the rest of the page.
fn menu(html: &str) -> &str {
    let start = html.find("<details class=\"hm-menu\"").expect("a menu");
    let end = html[start..].find("</details>").unwrap();
    &html[start..start + end]
}

/// The value of a number at the top of Home.
fn tile<'a>(html: &'a str, label: &str) -> &'a str {
    let start = html.find(&format!(">{label}</dt>")).unwrap();
    let value = &html[start..][..html[start..].find("</dd>").unwrap()];
    value.split("data-part=\"value\">").nth(1).unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_app_that_is_installed_nowhere_is_connected_from_home(pool: PgPool) {
    let home = Home::start(pool, None, |_| {}).await;
    let html = home.page("/").await;
    assert!(
        html.contains(CONNECT) && !html.contains("hm-menu"),
        "{html}"
    );
    assert!(html.contains("No repository is connected yet. Install the App on GitHub."));
    assert!(html.contains(&format!("href=\"{OPEN}\"")));
    assert_eq!(home.target(OPEN).await, INSTALL);

    home.fake.world().installed_at = Some("2026-01-01T00:00:00Z".to_owned());
    assert_eq!(home.target(FROM_GITHUB).await, "/");
    let html = home.page("/").await;
    assert!(menu(&html).contains(">acme</span>") && !html.contains(CONNECT));
    // No event came, and the other pages know the repository all the same.
    wait_until(async || {
        let html = home.page("/reviews").await;
        html.contains("Review a pull request") && html.contains(">acme/web<")
    })
    .await;

    // Someone has to approve it first.
    home.fake.world().installed_at = None;
    home.fake.world().app_requests = vec!["acme"];
    home.event("acme").await;
    let html = home.page("/").await;
    assert!(html.contains("An owner of acme still has to approve the App"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_app_that_was_uninstalled_or_suspended_says_so_and_leads_back(pool: PgPool) {
    let home = Home::installed(pool).await;
    assert!(menu(&home.page("/").await).contains("?repo=9"));
    home.fake.world().is_suspended = true;
    home.event("acme").await;
    let html = home.page("/").await;
    assert!(html.contains("The App is suspended for acme.") && html.contains(CONNECT));
    let manage = format!("{OPEN}?account=acme");
    assert!(html.contains(&format!("href=\"{manage}\"")));
    assert_eq!(
        home.target(&manage).await,
        "https://github.com/settings/installations/5"
    );

    home.fake.world().installed_at = None;
    home.event("acme").await;
    let html = home.page("/").await;
    assert!(html.contains("No repository is connected yet") && html.contains(CONNECT));
    // An old address still shows a page.
    let old = home.get("/?repo=9").await;
    assert_eq!(old.status(), StatusCode::NOT_FOUND);
    let html = text(old).await;
    assert!(html.contains("This repository is not connected.") && html.contains(CONNECT));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_account_is_only_allowed_when_someone_presses_the_button(pool: PgPool) {
    let home = Home::installed(pool).await;
    {
        let mut world = home.fake.world();
        world.account = "stranger".to_owned();
        world.repos = vec![(9, "stranger/web")];
    }
    let html = home.page("/").await;
    assert!(html.contains("stranger has the App, but is not allowed yet."));
    assert!(html.contains(CONNECT) && !html.contains("hm-menu"));
    let count = "SELECT count(*) FROM allowed_accounts";
    let count = async || -> i64 {
        let count = sqlx::query_scalar(count).fetch_one(&home.pool);
        count.await.unwrap()
    };
    assert_eq!(count().await, 0);

    let body = "account=stranger&from=home";
    let request = form("/settings/github/allow", &home.cookie, "same-origin", body);
    let allowed = home.router.clone().oneshot(request).await.unwrap();
    assert_eq!(allowed.headers()[LOCATION], "/?done=account_allowed");
    let html = home.page("/?done=account_allowed").await;
    assert!(html.contains("Account allowed"));
    let menu = menu(&html);
    assert!(menu.contains(">stranger</span>") && menu.contains("href=\"/?repo=9\""));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_repository_that_was_just_added_is_there_after_the_way_back(pool: PgPool) {
    let home = Home::installed(pool).await;
    let html = home.page("/").await;
    let menu_before = menu(&html);
    let add = format!("{OPEN}?account=acme");
    assert!(menu_before.contains(&format!("href=\"{add}\"")));
    assert!(menu_before.contains("href=\"/settings/github/add\""));
    let repos = [(9, "acme/web"), (10, "acme/api")];
    home.fake.world().repos = repos.to_vec();
    assert_eq!(home.target(FROM_GITHUB).await, "/");
    let html = home.page("/").await;
    let (api, web) = (
        html.find("?repo=10").unwrap(),
        html.find("?repo=9").unwrap(),
    );
    assert!(api < web, "they are sorted by name");
    // An App whose settings name no way back: the button itself makes Home ask again.
    home.target(&add).await;
    home.fake.world().repos.push((11, "acme/docs"));
    assert!(menu(&home.page("/").await).contains("?repo=11"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn home_is_about_the_chosen_repository(pool: PgPool) {
    let home = Home::installed(pool).await;
    home.fake.world().repos = vec![(9, "acme/web"), (10, "acme/api")];
    home.review(9, "acme/web", "one", Some("useful")).await;
    home.review(9, "acme/web", "two", None).await;
    home.review(10, "acme/api", "three", Some("wrong")).await;

    let all = home.page("/").await;
    assert_eq!(tile(&all, "Reviews this week"), "3");
    assert_eq!(tile(&all, "Marked useful"), "50%");
    assert!(all.contains("Change one") && all.contains("Change three"));
    assert!(all.contains("href=\"/reviews\">All reviews"));
    assert!(tile(&all, "Spent today").contains("of $"));

    let web = home.page("/?repo=9").await;
    assert_eq!(tile(&web, "Reviews this week"), "2");
    assert_eq!(tile(&web, "Marked useful"), "100%");
    assert!(web.contains("Change one") && !web.contains("Change three"));
    assert!(web.contains("href=\"/reviews?repo=9\">All reviews"));
    assert!(web.contains("1 finding is not marked yet"));
    assert!(
        web.matches("href=\"/reviews?repo=9\"").count() == 2,
        "{web}"
    );
    assert!(tile(&web, "Spent today, all repos").contains("of $"));
    let menu = menu(&web);
    assert!(menu.contains("href=\"/?repo=9\" aria-current=\"true\""));
    assert_eq!(menu.matches("aria-current").count(), 1);
    // Reviews can show the same.
    let reviews = home.page("/reviews?repo=9").await;
    assert!(reviews.contains("Change one") && !reviews.contains("Change three"));

    // The choice of all repositories, and addresses that name none.
    assert!(home.page("/?repo=").await.contains("Change three"));
    for unknown in ["77", "-1", "x", "99999999999999999999", "%3Cb%3E"] {
        let response = home.get(&format!("/?repo={unknown}")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{unknown}");
        let html = text(response).await;
        assert!(html.contains("This repository is not connected. You see all"));
        assert!(html.contains("Change three") && html.contains("hm-menu"));
        assert!(!html.contains("<b>\""), "{unknown}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_time_per_review_is_about_the_finished_reviews_of_this_week(pool: PgPool) {
    let home = Home::installed(pool).await;
    home.fake.world().repos = vec![(9, "acme/web"), (10, "acme/api")];
    // Two attempts: 60 s until the last answer of the first one, then 30 s.
    let twice = home.review(9, "acme/web", "twice", None).await;
    home.call(twice, 1, 10, 50).await;
    home.call(twice, 1, 0, 20).await;
    home.call(twice, 2, 0, 30).await;
    let once = home.review(9, "acme/web", "once", None).await;
    home.call(once, 1, 5, 25).await;
    let other = home.review(10, "acme/api", "other", None).await;
    home.call(other, 1, 0, 180).await;
    // None of these count.
    home.review(9, "acme/web", "without calls", None).await;
    let failed = home.review(9, "acme/web", "failed", None).await;
    home.call(failed, 1, 0, 1000).await;
    let old = home.review(9, "acme/web", "old", None).await;
    home.call(old, 1, 0, 2000).await;
    sqlx::raw_sql(
        "UPDATE reviews SET status = 'failed' WHERE head_sha = 'failed';
         UPDATE reviews SET created_at = now() - interval '8 days' WHERE head_sha = 'old';
         INSERT INTO rule_readings (installation_id, repo_id, repo, status, limit_usd, finished_at)
         VALUES (5, 9, 'acme/web', 'done', 1, now());
         INSERT INTO model_calls (reading_id, claim, step, gateway, model, input_tokens,
                                  output_tokens, turns, offset_ms, duration_ms, cost_usd,
                                  estimated_usd)
         SELECT id, 1, 'extract_rules', 'gemini', 'x', 1, 1, 1, 0, 4000000, 0, 0 FROM rule_readings",
    )
    .execute(&home.pool)
    .await
    .unwrap();

    let all = home.page("/").await;
    assert_eq!(tile(&all, "Reviews this week"), "5");
    assert_eq!(tile(&all, "Time per review"), "1 min 40 s");
    let web = home.page("/?repo=9").await;
    assert_eq!(tile(&web, "Reviews this week"), "4");
    assert_eq!(tile(&web, "Time per review"), "1 min");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn several_accounts_stand_apart(pool: PgPool) {
    let home = Home::start(pool, Some("2026-01-01T00:00:00Z"), |app| {
        app.accounts = AllowedAccounts::parse("acme,beta-labs").unwrap();
    })
    .await;
    home.fake.world().more_accounts = vec![
        OtherAccount {
            installation: 6,
            name: "Beta-Labs",
            repos: vec![(20, "Beta-Labs/web"), (21, "Beta-Labs/a.b_c-d")],
        },
        OtherAccount {
            installation: 7,
            name: "stranger",
            repos: vec![(30, "stranger/secret")],
        },
    ];
    let html = home.page("/").await;
    let menu_of_all = menu(&html);
    for expected in [
        "<h2>acme</h2>",
        "<h2>Beta-Labs</h2>",
        "<span>a.b_c-d</span>",
        "and 1 more",
        "Not allowed yet",
        "All repositories",
    ] {
        assert!(menu_of_all.contains(expected), "{expected}: {menu_of_all}");
    }
    assert!(!html.contains("secret"));
    // GitHub asks for the account, unless a repository says which one it is.
    assert!(menu_of_all.contains(&format!("href=\"{OPEN}\"")));
    let html = home.page("/?repo=21").await;
    let menu_of_one = menu(&html);
    assert!(menu_of_one.contains("<span class=\"hm-name\">Beta-Labs</span>"));
    assert!(menu_of_one.contains(&format!("href=\"{OPEN}?account=Beta-Labs\"")));
    assert_eq!(home.get("/?repo=30").await.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn names_never_become_markup_and_long_lists_have_a_search(pool: PgPool) {
    let home = Home::installed(pool).await;
    assert!(!home.page("/").await.contains("find-repo"));
    home.fake.world().repos = vec![
        (9, "acme/web"),
        (10, "acme/<img src=x>\"&'"),
        (11, "acme/c"),
        (12, "acme/d"),
        (13, "acme/e"),
        (14, "acme/f"),
        (15, "acme/g"),
        (16, "acme/h"),
    ];
    home.event("acme").await;
    for page in ["/", "/?repo=10"] {
        let html = home.page(page).await;
        assert!(html.contains("find-repo"));
        assert!(
            !html.contains("<img") && html.contains("&lt;img src=x"),
            "{html}"
        );
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn home_does_not_wait_for_a_slow_github(pool: PgPool) {
    let home = Home::installed(pool).await;
    // The start of the server has stored which repositories there are.
    let stored = "SELECT EXISTS (SELECT FROM sweeps WHERE repo = 'acme/web')";
    wait_until(async || {
        let stored = sqlx::query_scalar(stored).fetch_one(&home.pool);
        stored.await.unwrap()
    })
    .await;
    let slow = Trouble::Slow(Duration::from_secs(30));
    home.fake.world().go_wrong(Method::GET, "/app", 100, slow);
    let began = Instant::now();
    let html = home.page("/").await;
    // Half of what GitHub takes, which leaves room for a busy machine.
    assert!(began.elapsed() < Duration::from_secs(15));
    let menu = menu(&html);
    assert!(menu.contains("this list may be old") && menu.contains("?repo=9"));
    assert_eq!(home.get("/?repo=9").await.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_questions_to_github_do_not_wait_for_each_other(pool: PgPool) {
    let home = Home::installed(pool).await;
    let slow = Trouble::Slow(Duration::from_secs(30));
    let asked = || {
        let world = home.fake.world();
        let asked = world.asked.iter();
        asked.filter(|path| path.contains("requests")).count()
    };
    let before = asked();
    let repos = "/installation/repositories";
    home.fake.world().go_wrong(Method::GET, repos, 100, slow);
    home.event("acme").await;
    home.page("/").await;
    let is_asked = wait_until(async || asked() > before);
    let waited = tokio::time::timeout(Duration::from_secs(20), is_asked).await;
    assert!(waited.is_ok(), "it waits for the repositories");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_search_for_pull_requests_does_not_wait_for_who_asked_for_the_app(pool: PgPool) {
    let home = Home::start(pool, None, |_| {}).await;
    home.page("/").await;
    {
        let slow = Trouble::Slow(Duration::from_secs(30));
        let mut world = home.fake.world();
        world.installed_at = Some("2026-01-01T00:00:00Z".to_owned());
        world.go_wrong(Method::GET, "/app/installation-requests", 100, slow);
    }
    home.target(FROM_GITHUB).await;
    let found = wait_until(async || {
        home.page("/").await;
        let found = "SELECT EXISTS (SELECT FROM sweeps WHERE repo = 'acme/web')";
        let found = sqlx::query_scalar(found).fetch_one(&home.pool);
        found.await.unwrap()
    });
    let waited = tokio::time::timeout(Duration::from_secs(20), found).await;
    assert!(waited.is_ok(), "nobody looks for pull requests");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_unanswered_question_never_empties_the_list(pool: PgPool) {
    let home = Home::installed(pool).await;
    home.page("/").await;
    let slow = Trouble::Slow(Duration::from_secs(30));
    home.fake.world().go_wrong(Method::GET, "/app", 100, slow);
    // Someone comes back from GitHub, which then does not answer in time.
    home.target(FROM_GITHUB).await;
    let html = home.page("/").await;
    assert!(menu(&html).contains("?repo=9") && !html.contains("may be old"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_github_that_is_down_is_not_taken_for_a_missing_app(pool: PgPool) {
    let home = Home::start(pool, None, |_| {}).await;
    let down = Trouble::Refuse(503, vec![], "down");
    home.fake.world().go_wrong(Method::GET, "/app", 1_000, down);
    let html = home.page("/").await;
    assert!(html.contains("GitHub does not answer right now.") && html.contains("Try again"));
    assert!(!html.contains("GITHUB_CLIENT_ID") && !html.contains(CONNECT));
    assert!(html.contains("http-equiv=\"refresh\""));
    // There is nothing to lead to yet.
    assert_eq!(home.target(OPEN).await, "/");

    home.fake.world().recover();
    let html = home.page("/").await;
    assert!(html.contains("No repository is connected yet"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_deleted_app_names_the_settings_to_change(pool: PgPool) {
    let home = Home::start(pool, None, |_| {}).await;
    for status in [401, 404] {
        home.event("acme").await;
        let gone = Trouble::Refuse(status, vec![], "no such App");
        home.fake.world().recover();
        home.fake.world().go_wrong(Method::GET, "/app", 1_000, gone);
        for page in ["/", "/settings/github"] {
            let html = home.page(page).await;
            assert!(
                html.contains("GitHub does not know this GitHub App any more"),
                "{html}"
            );
            for setting in [
                "GITHUB_CLIENT_ID",
                "GITHUB_PRIVATE_KEY_PATH",
                "GITHUB_WEBHOOK_SECRET",
            ] {
                assert!(html.contains(setting), "{setting}");
            }
        }
    }
    // It is noticed when it works again.
    home.fake.world().recover();
    home.fake.world().installed_at = Some("2026-01-01T00:00:00Z".to_owned());
    tokio::time::sleep(FAILURE_KEPT).await;
    home.page("/").await;
    wait_until(async || home.page("/").await.contains("hm-menu")).await;
}

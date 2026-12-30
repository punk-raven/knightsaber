//! Who gets a review without asking, and who may ask for one.

use axum::http::StatusCode;
use knightsaber_server::{AllowedAccounts, Mode};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tower::ServiceExt;

use crate::fake::{Fake, Trouble, file};
use crate::faults::{Site, hours_ago, swept, wait_until};
use crate::knowledge::number;
use crate::support::{WEBHOOK_SECRET, opened, serve_with, signed, webhook};

pub const ASK: &str = "Looks harmless.\r\n/review\r\n";

pub fn comment(id: i64, number: i64, login: &str, body: &str) -> Value {
    json!({
        "action": "created", "installation": {"id": 5},
        "repository": {"id": 9, "full_name": "acme/web"},
        "issue": {"number": number, "pull_request": {"url": "https://api.github.com/x"}},
        "comment": {"id": id, "body": body, "user": {"login": login, "type": "User"}},
    })
}

/// The same comment as GitHub lists it.
pub fn listed(id: i64, number: i64, login: &str, created_at: &str) -> Value {
    json!({
        "id": id, "body": ASK, "user": {"login": login, "type": "User"},
        "html_url": format!("https://github.com/acme/web/pull/{number}#issuecomment-{id}"),
        "issue_url": format!("https://api.github.com/repos/acme/web/issues/{number}"),
        "created_at": created_at,
    })
}

pub async fn comment_on(site: &Site, event: &Value) -> StatusCode {
    let request = signed("issue_comment", event.to_string().into(), &WEBHOOK_SECRET);
    let response = site.router.clone().oneshot(request).await.unwrap();
    response.status()
}

/// Opens a pull request of someone GitHub does not call a member.
pub fn open_by(fake: &Fake, number: i64, head: &str, author: &str) {
    let mut world = fake.world();
    world.open(number, head, vec![file("a.py", &format!("code_{head}()"))]);
    let pull = world.pulls.get_mut(&number).unwrap();
    pull.author = author.into();
    pull.association = "CONTRIBUTOR".into();
    for (login, permission) in [
        ("boss", "admin"),
        ("dev", "write"),
        ("private-member", "read"),
        ("stranger", "none"),
    ] {
        world.people.insert(login.into(), permission.into());
    }
}

/// Opens the pull requests 1 to 8 with commits like `head-1`. The highest number is the oldest, so
/// the order cannot come from the numbers.
pub fn open_eight(fake: &Fake, updated_at: &str) {
    let mut world = fake.world();
    for number in 1..=8 {
        let head = format!("head-{number}");
        world.open(number, &head, vec![file("a.py", "fine()")]);
        let pull = world.pulls.get_mut(&number).unwrap();
        pull.created_at = hours_ago(number);
        pull.updated_at = updated_at.into();
    }
}

/// The pull requests with a review in this status.
pub async fn with_status(pool: &PgPool, status: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT number FROM reviews WHERE status::text = $1 ORDER BY number")
        .bind(status)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn all_requests_are_answered(pool: &PgPool, count: i64) {
    let answered = "SELECT count(*) FROM review_requests WHERE answered_at IS NOT NULL";
    wait_until(async || number(pool, answered).await == count).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_strangers_pull_request_costs_nothing_until_a_writer_asks(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    open_by(&site.fake, 7, "aaa", "stranger");
    assert_eq!(site.review("aaa").await, "waiting");
    assert_eq!(site.last_check(), "Waiting for /review");
    for (id, login) in [(1, "stranger"), (2, "private-member"), (3, "nobody")] {
        assert_eq!(
            comment_on(&site, &comment(id, 7, login, ASK)).await,
            StatusCode::ACCEPTED
        );
    }
    all_requests_are_answered(&site.pool, 3).await;
    // Opening it again is no way around the question.
    let mut reopened = opened("aaa");
    reopened["action"] = json!("reopened");
    site.event(&reopened).await;
    assert_eq!(site.outcome("aaa").await, "waiting");
    assert!(
        site.fake.world().prompts.is_empty(),
        "a stranger spent money"
    );

    comment_on(&site, &comment(4, 7, "dev", ASK)).await;
    site.until("the review is posted", async || {
        site.status("aaa").await.as_deref() == Some("posted")
    })
    .await;
    site.no_check_is_left_spinning().await;
    assert_eq!(site.last_check(), "Reviewed");
    assert_eq!(site.fake.world().prompts.len(), 1);

    // The answer covers one commit, and one comment is one answer.
    open_by(&site.fake, 7, "bbb", "stranger");
    site.push("bbb").await;
    comment_on(&site, &comment(4, 7, "dev", ASK)).await;
    assert_eq!(site.outcome("bbb").await, "waiting");
    assert_eq!(site.fake.world().prompts.len(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn asking_for_a_review_that_is_already_there_gets_an_answer(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    open_by(&site.fake, 7, "aaa", "dev");
    assert_eq!(site.review("aaa").await, "posted");
    let paid = site.fake.world().prompts.len();
    let before = site.fake.world().summaries.len();
    comment_on(&site, &comment(1, 7, "stranger", ASK)).await;
    comment_on(&site, &comment(2, 7, "dev", ASK)).await;
    all_requests_are_answered(&site.pool, 2).await;
    let world = site.fake.world();
    assert_eq!(world.prompts.len(), paid);
    assert_eq!(
        world.summaries.len(),
        before + 1,
        "one answer, to the writer"
    );
    let answer = &world.summaries.last().unwrap().1;
    assert!(answer.contains("already reviewed"), "{answer}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn writers_are_trusted_even_when_github_calls_them_contributors(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    open_by(&site.fake, 7, "aaa", "dev");
    assert_eq!(site.review("aaa").await, "saved");

    // While GitHub cannot say who it is, nothing is decided.
    open_by(&site.fake, 7, "bbb", "dev");
    let outage = Trouble::Refuse(502, vec![], "Bad Gateway");
    let verb = axum::http::Method::GET;
    site.fake
        .world()
        .go_wrong(verb, "/collaborators/", 3, outage);
    assert_eq!(site.review("bbb").await, "saved");

    open_by(&site.fake, 7, "ccc", "private-member");
    assert_eq!(site.review("ccc").await, "waiting");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn bots_are_reviewed_only_when_the_setting_says_so(pool: PgPool) {
    for (review_bots, head, expected) in [(false, "aaa", "waiting"), (true, "bbb", "saved")] {
        let site = Site::start_with(pool.clone(), Mode::Silent, |app| {
            app.review_bots = review_bots;
        })
        .await;
        open_by(&site.fake, 7, head, "dependabot[bot]");
        assert_eq!(site.review(head).await, expected);
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn comments_that_ask_for_nothing_are_not_stored(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    let mut edited = comment(1, 7, "dev", ASK);
    edited["action"] = json!("edited");
    let mut on_an_issue = comment(1, 7, "dev", ASK);
    on_an_issue["issue"] = json!({"number": 7});
    let mut elsewhere = comment(1, 7, "dev", ASK);
    elsewhere["repository"]["full_name"] = json!("other/web");
    let mut by_nobody = comment(1, 7, "dev", ASK);
    by_nobody["comment"]["user"] = json!(null);
    for ignored in [
        comment(1, 7, "dev", "please /review this"),
        edited,
        on_an_issue,
        elsewhere,
        by_nobody,
    ] {
        assert_eq!(
            comment_on(&site, &ignored).await,
            StatusCode::NO_CONTENT,
            "{ignored}"
        );
    }
    let stored = number(&site.pool, "SELECT count(*) FROM review_requests").await;
    assert_eq!(stored, 0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_request_outlasts_an_outage_of_github(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    open_by(&site.fake, 7, "aaa", "stranger");
    let verb = axum::http::Method::GET;
    let outage = Trouble::Refuse(502, vec![], "Bad Gateway");
    site.fake.world().go_wrong(verb, "/permission", 3, outage);
    comment_on(&site, &comment(1, 7, "boss", ASK)).await;
    site.until("the request is answered", async || {
        sqlx::query("UPDATE review_requests SET available_at = now()")
            .execute(&site.pool)
            .await
            .unwrap();
        site.status("aaa").await.is_some()
    })
    .await;
    assert_eq!(site.outcome("aaa").await, "saved");
}

/// Without the event for comments, and after the server was down.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_search_applies_the_same_rule_and_finds_requests(pool: PgPool) {
    let fake = Fake::start().await;
    sqlx::query("INSERT INTO sweeps VALUES (9, 5, now() - interval '3 hours', true)")
        .execute(&pool)
        .await
        .unwrap();
    fake.world().installed_at = Some(hours_ago(48));
    for (number, author) in [
        (1, "stranger"),
        (2, "stranger"),
        (3, "dev"),
        (4, "stranger"),
    ] {
        open_by(&fake, number, &format!("head-{number}"), author);
        let mut world = fake.world();
        let pull = world.pulls.get_mut(&number).unwrap();
        pull.created_at = hours_ago(20);
        pull.updated_at = hours_ago(1);
    }
    fake.world().comments = vec![
        listed(12, 4, "stranger", &hours_ago(1)),
        listed(11, 2, "boss", &hours_ago(1)),
        listed(10, 1, "boss", &hours_ago(5)),
    ];
    let (_, _again) = serve_with(pool.clone(), Mode::Silent, &fake.url, |_| {}).await;
    let ended = async || -> Vec<(i64, String)> {
        sqlx::query_as("SELECT number, status::text FROM reviews ORDER BY number")
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    let expected = [(1, "waiting"), (2, "saved"), (3, "saved"), (4, "waiting")];
    let expected = expected.map(|(number, status)| (number, status.to_owned()));
    wait_until(async || ended().await == expected).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn other_accounts_cause_no_work_at_all(pool: PgPool) {
    let fake = Fake::start().await;
    fake.world().installed_at = Some(hours_ago(1));
    fake.world().open(7, "aaa", vec![file("a.py", "fine()")]);
    let (router, _stop) = serve_with(pool.clone(), Mode::Live, &fake.url, |app| {
        app.accounts = AllowedAccounts::parse("somebody-else").unwrap();
    })
    .await;
    // One question about the App's events, one about its installations.
    wait_until(async || fake.world().requests == 2).await;
    for _ in 0..3 {
        let request = webhook(&opened("aaa"), &WEBHOOK_SECRET);
        let status = router.clone().oneshot(request).await.unwrap().status();
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let stored = "SELECT (SELECT count(*) FROM reviews) + (SELECT count(*) FROM sweeps)";
    let stored = number(&pool, stored).await;
    assert_eq!((stored, fake.world().requests), (0, 2));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_first_start_reviews_only_the_newest_open_pull_requests(pool: PgPool) {
    let fake = Fake::start().await;
    fake.world().installed_at = Some(hours_ago(48));
    open_eight(&fake, &hours_ago(1));
    let start = async || {
        serve_with(pool.clone(), Mode::Silent, &fake.url, |app| {
            app.first_start_reviews = 2;
        })
        .await
    };
    let first = start().await;
    wait_until(async || with_status(&pool, "saved").await == [1, 2]).await;
    wait_until(async || swept(&pool).await).await;
    assert_eq!(with_status(&pool, "waiting").await, [3, 4, 5, 6, 7, 8]);
    drop(first);

    // A comment on one that was left alone does not start it. A new commit does.
    {
        let mut world = fake.world();
        let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
        for number in [3, 4] {
            world.pulls.get_mut(&number).unwrap().updated_at = now.clone();
        }
        world.pulls.get_mut(&4).unwrap().head = "head-4b".into();
    }
    let _second = start().await;
    wait_until(async || with_status(&pool, "saved").await == [1, 2, 4]).await;
    assert_eq!(with_status(&pool, "waiting").await, [3, 5, 6, 7, 8]);
    assert_eq!(with_status(&pool, "superseded").await, [4]);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_account_taken_off_the_list_gets_no_review_that_still_waits(pool: PgPool) {
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref)
         VALUES (5, 9, 'former/web', 7, 'aaa', 'main')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let site = Site::start(pool, Mode::Live).await;
    assert_eq!(site.outcome("aaa").await, "failed");
    let error: String = sqlx::query_scalar("SELECT error FROM reviews")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(
        error,
        "former is not an allowed account. Allow it in Settings under GitHub"
    );
}

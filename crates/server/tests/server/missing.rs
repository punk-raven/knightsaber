//! What happens to the rules and proofs of repositories that GitHub no longer lists.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use knightsaber_server::{MIGRATIONS, Mode};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;

use crate::admin::{form, page_at, sign_in, text};
use crate::fake::{Fake, Trouble, World, file};
use crate::faults::{hours_ago, swept, wait_until};
use crate::support::{serve, serve_with};

/// Rows of repositories 8 and 9 in every table that belongs to a repository.
const KNOWN: &str = r#"
    INSERT INTO rules (repo_id, installation_id, fingerprint, claim, decision, decided_by, checked_in)
    SELECT repo, 5, 'a', '{"path": "AGENTS.md", "lines": [1, 1], "source": ["Be kind."],
                           "text": "Be kind.", "quote": "Be kind.", "question": "Be kind?",
                           "topic": "other", "kind": "review",
                           "scope": {"folder": "", "file_globs": [], "globs": []}}', 'in_use', 'admin', 1
    FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO rule_blocks SELECT repo, 5, 'a' FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO rule_files SELECT repo, 5, 'AGENTS.md', '' FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO rule_readings (installation_id, repo_id, repo, status, limit_usd, finished_at)
    SELECT 5, repo, 'acme/web', 'done', 1, now() FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO model_calls (reading_id, claim, step, gateway, model, input_tokens, output_tokens,
                             turns, offset_ms, duration_ms, cost_usd, estimated_usd)
    SELECT id, 1, 'extract_rules', 'gemini', 'x', 1, 1, 1, 0, 1, 1, 0 FROM rule_readings;
    INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token, status,
                        created_at, finished_at)
    SELECT 5, repo, 'acme/web', 7, 'dev', repo::text, 'done', now() - interval '1 day', now()
    FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO proof_files SELECT id, 'after.gif', 'x' FROM proofs;
    INSERT INTO proof_comments SELECT repo, 7, 1 FROM unnest(ARRAY[8, 9]) AS repo"#;
/// What an admin set up for repository 8, for 9, for both and for all of them.
const OWN: &str = r#"
    INSERT INTO repo_prompts (repo_id, installation_id, step, models, is_on)
    SELECT repo, 5, 'summarize', '[["open_router", "x"], null]', false FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO rule_guides (repo_id, installation_id, source_id, source, path, followed, commit_sha,
                             content, patterns, is_private, added_by)
    SELECT repo, 5, 70, 'other/guides', 'go.md', 'heads/main', 'aaa', 'Be brief.', '{}', false, 'admin'
    FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO secret_searches
    SELECT repo, 5, 7, ARRAY['aaa'], '[]', '{}' FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO answers (comment_id, installation_id, repo_id, repo, number, commenter, status,
                         finished_at)
    SELECT repo, 5, repo, 'acme/web', 7, 'dev', 'posted', now() FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO model_calls (answer_id, claim, step, gateway, model, input_tokens, output_tokens,
                             turns, offset_ms, duration_ms, cost_usd, estimated_usd)
    SELECT id, 1, 'answer_comment', 'gemini', 'x', 1, 1, 1, 0, 1, 1, 0 FROM answers;
    INSERT INTO finding_decisions (repo_id, number, fingerprint, kind, decided_by, finding)
    SELECT repo, 7, 'a', 'wrong', 'dev', '{}' FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO lessons (repo_id, installation_id, repo, text)
    SELECT repo, 5, 'acme/web', 'Be kind.' FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO lesson_sources SELECT id, 7 FROM lessons;
    INSERT INTO merged_comments (repo_id, installation_id, repo, number, is_done)
    SELECT repo, 5, 'acme/web', 7, true FROM unnest(ARRAY[8, 9]) AS repo;
    INSERT INTO unwritten_rules (repo_id, installation_id, repo, rule, commit_sha)
    SELECT repo, 5, 'acme/web', '{"text": "Be kind.", "area": "access", "globs": [],
                                  "keeps": "kind", "following": 9, "unclear": 0, "examples": [],
                                  "exceptions": []}', 'aaa'
    FROM unnest(ARRAY[8, 9]) AS repo;
    CREATE TEMP TABLE places AS SELECT * FROM (VALUES
        ('Api', '[{"id": 8, "name": "acme/api"}]'::jsonb),
        ('Web', '[{"id": 9, "name": "acme/web"}]'),
        ('Both', '[{"id": 8, "name": "acme/api"}, {"id": 9, "name": "acme/web"}]'),
        ('Everywhere', '[]')) AS place (name, repos);
    INSERT INTO own_knowledge (repos, kind, title, text) SELECT repos, 'rule', name, 'Be kind.'
    FROM places;
    INSERT INTO own_proofs (repos, name, what_to_try, expected)
    SELECT repos, name, 'Search.', 'It is found.' FROM places;
    INSERT INTO custom_prompts (repos, name, text, models)
    SELECT repos, name, 'Look.', '[["open_router", "x"], null]' FROM places;
    DROP TABLE places;
    INSERT INTO own_proof_results (own_proof_id, repo_id, result)
    SELECT id, repo, '{"repo": "acme/web", "number": 7, "verdict": "proven", "reason": "Seen."}'
    FROM own_proofs, unnest(ARRAY[8, 9]) AS repo WHERE name = 'Both'"#;
const TABLES: i64 = 19;

async fn number(pool: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(pool).await.unwrap()
}

async fn run(pool: &PgPool, change: &'static str) {
    sqlx::raw_sql(change).execute(pool).await.unwrap();
}

/// How many of the rows from [`KNOWN`] are left.
async fn kept(pool: &PgPool, repo: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM rules WHERE repo_id = $1 AND decision = 'in_use')
              + (SELECT count(*) FROM secret_searches WHERE repo_id = $1)
              + (SELECT count(*) FROM rule_blocks WHERE repo_id = $1)
              + (SELECT count(*) FROM rule_files WHERE repo_id = $1)
              + (SELECT count(*) FROM rule_guides WHERE repo_id = $1)
              + (SELECT count(*) FROM rule_readings WHERE repo_id = $1)
              + (SELECT count(*) FROM model_calls JOIN rule_readings AS r ON r.id = reading_id
                 WHERE repo_id = $1)
              + (SELECT count(*) FROM proofs WHERE repo_id = $1)
              + (SELECT count(*) FROM proof_files JOIN proofs AS p ON p.id = proof_id
                 WHERE repo_id = $1)
              + (SELECT count(*) FROM proof_comments WHERE repo_id = $1)
              + (SELECT count(*) FROM repo_prompts WHERE repo_id = $1)
              + (SELECT count(*) FROM own_proof_results WHERE repo_id = $1)
              + (SELECT count(*) FROM answers WHERE repo_id = $1)
              + (SELECT count(*) FROM model_calls JOIN answers AS a ON a.id = answer_id
                 WHERE repo_id = $1)
              + (SELECT count(*) FROM finding_decisions WHERE repo_id = $1)
              + (SELECT count(*) FROM merged_comments WHERE repo_id = $1)
              + (SELECT count(*) FROM lessons WHERE repo_id = $1)
              + (SELECT count(*) FROM unwritten_rules WHERE repo_id = $1)
              + (SELECT count(*) FROM lesson_sources JOIN lessons AS l ON l.id = lesson_id
                 WHERE repo_id = $1)",
    )
    .bind(repo)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A server that has seen both repositories, and is off again.
async fn known(pool: &PgPool) -> Fake {
    let fake = Fake::start().await;
    {
        let mut world = fake.world();
        world.installed_at = Some(hours_ago(48));
        world.repos = vec![(8, "acme/api"), (9, "acme/web")];
    }
    run(pool, KNOWN).await;
    run(pool, OWN).await;
    look(pool, &fake).await;
    assert_eq!(number(pool, "SELECT count(*) FROM sweeps").await, 2);
    fake
}

/// Starts the server for one search, and stops it.
async fn look(pool: &PgPool, fake: &Fake) {
    let _server = start(pool, fake).await;
}

/// Starts the server and waits until its first search has ended.
async fn start(pool: &PgPool, fake: &Fake) -> DropGuard {
    let before = fake.world().requests;
    let (_, stop) = serve(pool.clone(), Mode::Silent, &fake.url).await;
    // The last question depends on what GitHub lists, so the search has ended when it asks no more
    // and the database has nothing left to do. What is gone is deleted after the last question.
    let mut last = before;
    let mut quiet = 0;
    while quiet < 20 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let now = fake.world().requests;
        let is_quiet = now == last && now > before && number(pool, AT_WORK).await == 0;
        quiet = if is_quiet { quiet + 1 } else { 0 };
        last = now;
    }
    stop
}

/// Lets time pass for what was missed. The looks in between have missed it too.
async fn missed_for(pool: &PgPool, first: &str, last: &str) {
    sqlx::query(
        "UPDATE missing_repos
         SET first_missed = now() - $1::interval, last_missed = now() - $2::interval",
    )
    .bind(first)
    .bind(last)
    .execute(pool)
    .await
    .unwrap();
}

/// Other connections to the database of this test that are in the middle of something.
const AT_WORK: &str = "SELECT count(*) FROM pg_stat_activity
    WHERE datname = current_database() AND pid <> pg_backend_pid() AND state <> 'idle'";
const MARKS: &str = "SELECT count(*) FROM missing_repos";

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn one_wrong_answer_deletes_nothing(pool: PgPool) {
    let fake = known(&pool).await;
    let nothing_listed: fn(&mut World) = |world| world.repos.clear();
    let no_account: fn(&mut World) = |world| world.installed_at = None;
    for goes_wrong in [nothing_listed, no_account] {
        goes_wrong(&mut fake.world());
        look(&pool, &fake).await;
        for repo in [8, 9] {
            assert_eq!(kept(&pool, repo).await, TABLES, "repository {repo}");
        }
        assert_eq!(number(&pool, MARKS).await, 2);

        {
            let mut world = fake.world();
            world.installed_at = Some(hours_ago(48));
            world.repos = vec![(8, "acme/api"), (9, "acme/web")];
        }
        look(&pool, &fake).await;
        assert_eq!(number(&pool, MARKS).await, 0);
        assert_eq!(kept(&pool, 9).await, TABLES);
        let searched = "SELECT count(*) FROM sweeps WHERE searched";
        assert_eq!(number(&pool, searched).await, 2, "it starts from scratch");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_repository_is_deleted_after_seven_days_without_it(pool: PgPool) {
    let fake = known(&pool).await;
    fake.world().repos.remove(1);
    look(&pool, &fake).await;
    missed_for(&pool, "6 days 23 hours", "1 hour").await;
    look(&pool, &fake).await;
    assert_eq!(kept(&pool, 9).await, TABLES);

    missed_for(&pool, "7 days", "1 hour").await;
    look(&pool, &fake).await;
    assert_eq!((kept(&pool, 9).await, kept(&pool, 8).await), (0, TABLES));
    assert_eq!(number(&pool, MARKS).await, 0);
    assert_eq!(number(&pool, "SELECT count(*) FROM sweeps").await, 1);

    // What was only for it is off instead of for everyone. The rest only loses this repository.
    let setup = async || -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' ', kind, name, is_on, is_for(repos, 8), is_for(repos, 9)) FROM (
                 SELECT 'knowledge' AS kind, title AS name, is_on, repos FROM own_knowledge
                 UNION ALL SELECT 'proof', name, is_on, repos FROM own_proofs
                 UNION ALL SELECT 'prompt', name, is_on, repos FROM custom_prompts) AS all_of_it
             ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let mut expected = Vec::new();
    for kind in ["knowledge", "prompt", "proof"] {
        for place in ["Api t t f", "Both t t f", "Everywhere t t t", "Web f f t"] {
            expected.push(format!("{kind} {place}"));
        }
    }
    assert_eq!(setup().await, expected);
    let gone = "SELECT count(*) FROM own_knowledge WHERE repos @> '[{\"gone\": true}]'";
    assert_eq!(number(&pool, gone).await, 1);

    // It says why, and cannot be switched on before it is for another one.
    let (router, _stop) = serve(pool.clone(), Mode::Silent, &fake.url).await;
    let cookie = sign_in(&router).await;
    for (tab, table, name) in [
        ("prompts/custom", "custom_prompts", "name"),
        ("proofs/own", "own_proofs", "name"),
        ("knowledge/own", "own_knowledge", "title"),
    ] {
        let id = format!("SELECT id FROM {table} WHERE {name} = 'Web'");
        let id = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(id));
        let page = format!("/agent-setup/{tab}/{}", id.fetch_one(&pool).await.unwrap());
        let shown = router.clone().oneshot(page_at(&page, &cookie)).await;
        let shown = text(shown.unwrap()).await;
        let why = "Its repository is gone, so this was switched off.";
        assert!(shown.contains(why), "{page}: {shown}");
        let on = form(
            &format!("{page}/switch"),
            &cookie,
            "same-origin",
            "switch=on",
        );
        router.clone().oneshot(on).await.unwrap();
    }
    assert_eq!(setup().await, expected);

    // When it is back, what is for it counts again as soon as someone switches it on.
    fake.world().repos.push((9, "acme/web"));
    look(&pool, &fake).await;
    assert_eq!(number(&pool, gone).await, 0);
    assert_eq!(setup().await, expected);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_repository_far_down_a_long_list_is_not_missing(pool: PgPool) {
    let fake = known(&pool).await;
    {
        let mut world = fake.world();
        let web = world.repos.pop().unwrap();
        // Archived ones are not searched, which keeps this fast.
        for id in 10_000..13_000 {
            world.repos.push((id, "acme/old"));
            world.archived.push(id);
        }
        world.repos.push(web);
    }
    look(&pool, &fake).await;
    assert_eq!(number(&pool, MARKS).await, 0);
    missed_for(&pool, "7 days", "1 hour").await;
    look(&pool, &fake).await;
    assert_eq!(kept(&pool, 9).await, TABLES);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_account_is_deleted_after_seven_days_without_it(pool: PgPool) {
    let fake = known(&pool).await;
    fake.world().installed_at = None;
    look(&pool, &fake).await;
    missed_for(&pool, "7 days", "1 hour").await;
    // An event shows that the App is there after all.
    run(
        &pool,
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              finished_at)
         VALUES (5, 9, 'acme/web', 7, 'aaa', 'main', 'saved', now())",
    )
    .await;
    look(&pool, &fake).await;
    assert_eq!((kept(&pool, 9).await, kept(&pool, 8).await), (TABLES, 0));

    run(
        &pool,
        "UPDATE reviews SET created_at = now() - interval '2 hours'",
    )
    .await;
    look(&pool, &fake).await;
    assert_eq!(kept(&pool, 9).await, 0);
    assert_eq!(number(&pool, "SELECT count(*) FROM sweeps").await, 0);
    let reviews = "SELECT count(*) FROM reviews";
    assert_eq!(number(&pool, reviews).await, 1, "reviews go by their age");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn time_without_a_look_does_not_count(pool: PgPool) {
    let fake = known(&pool).await;
    fake.world().repos.clear();
    look(&pool, &fake).await;
    missed_for(&pool, "8 days", "8 days").await;
    look(&pool, &fake).await;
    assert_eq!(kept(&pool, 9).await, TABLES);
    let anew = "SELECT count(*) FROM missing_repos WHERE first_missed > now() - interval '1 hour'";
    assert_eq!(number(&pool, anew).await, 2);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn rules_survive_a_new_installation_of_the_app(pool: PgPool) {
    let fake = known(&pool).await;
    // The App was installed as number 4 before.
    for table in [
        "rules",
        "rule_blocks",
        "rule_files",
        "rule_readings",
        "repo_prompts",
        "proofs",
        "sweeps",
    ] {
        let query = format!("UPDATE {table} SET installation_id = 4 WHERE repo_id IS NOT NULL");
        sqlx::query(sqlx::AssertSqlSafe(query))
            .execute(&pool)
            .await
            .unwrap();
    }
    look(&pool, &fake).await;
    assert_eq!(
        (kept(&pool, 9).await, number(&pool, MARKS).await),
        (TABLES, 0)
    );
    let usable = "SELECT count(*) FROM rules WHERE installation_id = 5 AND decision = 'in_use'";
    assert_eq!(number(&pool, usable).await, 2);
    let own = "SELECT count(*) FROM repo_prompts WHERE installation_id = 5";
    assert_eq!(number(&pool, own).await, 2);
}

/// Away for days, with more open pull requests than a first start reviews, and with old requests.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_repository_that_comes_back_is_not_flooded(pool: PgPool) {
    let fake = known(&pool).await;
    for number in 1..=8 {
        let mut world = fake.world();
        world.open(
            number,
            &format!("head-{number}"),
            vec![file("a.py", "fine()")],
        );
        let pull = world.pulls.get_mut(&number).unwrap();
        pull.created_at = hours_ago(number);
        pull.updated_at = hours_ago(0);
    }
    fake.world().repos = vec![(9, "acme/web")];
    let few = async || {
        let start = serve_with(pool.clone(), Mode::Silent, &fake.url, |app| {
            app.first_start_reviews = 2;
        });
        start.await.1
    };
    let with = async |status: &str| -> Vec<i64> {
        sqlx::query_scalar("SELECT number FROM reviews WHERE status::text = $1 ORDER BY number")
            .bind(status)
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    // The oldest one was reviewed before.
    run(
        &pool,
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              created_at, finished_at)
         VALUES (5, 9, 'acme/web', 8, 'head-8', 'main', 'posted', now() - interval '4 days',
                 now() - interval '4 days');
         UPDATE sweeps SET swept_until = now() - interval '3 days';
         INSERT INTO missing_repos VALUES (9, now() - interval '3 days', now())",
    )
    .await;
    fake.world().comments = [("/prove", 100), ("/review", 101)]
        .map(|(body, id)| {
            json!({
                "id": id, "body": body, "user": {"login": "boss", "type": "User"},
                "issue_url": "https://api.github.com/repos/acme/web/issues/5",
                "html_url": "https://github.com/acme/web/pull/5",
                "created_at": hours_ago(48), "updated_at": hours_ago(48),
            })
        })
        .into();
    let _server = few().await;
    wait_until(async || with("saved").await == [1, 2]).await;
    wait_until(async || swept(&pool).await).await;
    assert_eq!(with("waiting").await, [3, 4, 5, 6, 7]);
    assert_eq!(with("posted").await, [8]);
    let asked = "SELECT (SELECT count(*) FROM review_requests)
                      + (SELECT count(*) FROM proofs WHERE comment_id IS NOT NULL)";
    assert_eq!(
        number(&pool, asked).await,
        0,
        "an old comment counted again"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn no_work_goes_on_for_a_missing_repository(pool: PgPool) {
    let fake = known(&pool).await;
    {
        let mut world = fake.world();
        world.repos.remove(1);
        let gone = Trouble::Refuse(404, vec![], "Not Found");
        world.go_wrong(Method::GET, "/repos/acme/web", usize::MAX, gone);
    }
    look(&pool, &fake).await;
    run(
        &pool,
        "INSERT INTO rule_readings (installation_id, repo_id, repo, limit_usd)
         VALUES (5, 9, 'acme/web', 1);
         INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref)
         VALUES (5, 9, 'acme/web', 7, 'aaa', 'main');
         INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token,
                             head_sha, status, run_id, run_open)
         VALUES (5, 9, 'acme/web', 8, 'dev', 'new', '', 'queued', NULL, false),
                (5, 9, 'acme/web', 9, 'dev', 'going', 'bbb', 'running', 1, true)",
    )
    .await;
    let (router, _stop) = serve(pool.clone(), Mode::Live, &fake.url).await;
    let busy = "SELECT (SELECT count(*) FROM rule_readings WHERE finished_at IS NULL)
                     + (SELECT count(*) FROM reviews WHERE finished_at IS NULL)
                     + (SELECT count(*) FROM proofs WHERE finished_at IS NULL)";
    wait_until(async || number(&pool, busy).await == 0).await;
    let attempts = "SELECT (SELECT max(attempts)::bigint FROM rule_readings)
                         + (SELECT max(attempts)::bigint FROM reviews)";
    assert_eq!(number(&pool, attempts).await, 2, "it was tried again");

    // Nobody can start a reading either.
    let cookie = sign_in(&router).await;
    let request = form(
        "/agent-setup/knowledge/read",
        &cookie,
        "same-origin",
        "repo=9",
    );
    let status = router.clone().oneshot(request).await.unwrap().status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(number(&pool, busy).await, 0);
    for (repo, expected) in [(8, StatusCode::OK), (9, StatusCode::NOT_FOUND)] {
        let page = page_at(&format!("/agent-setup/knowledge?repo={repo}"), &cookie);
        let page = router.clone().oneshot(page).await.unwrap();
        assert_eq!(page.status(), expected, "{repo}");
    }
}

#[sqlx::test(migrations = false)]
async fn an_upgrade_keeps_what_is_known(pool: PgPool) {
    MIGRATIONS.run_to(8, &pool).await.unwrap();
    run(&pool, KNOWN).await;
    run(
        &pool,
        "INSERT INTO sweeps SELECT repo, 5, now() - interval '1 hour', true, 'acme/web'
         FROM unnest(ARRAY[8, 9]) AS repo",
    )
    .await;
    MIGRATIONS.run(&pool).await.unwrap();
    run(&pool, OWN).await;
    let fake = Fake::start().await;
    look(&pool, &fake).await;
    assert_eq!(
        (kept(&pool, 8).await, kept(&pool, 9).await),
        (TABLES, TABLES)
    );
    assert_eq!(number(&pool, MARKS).await, 2);
}

//! What a team wants to be tried with every proof.

use super::*;

/// Adds an own proof for `acme/web`, and returns its number.
async fn add(pool: &PgPool, name: &str, patterns: &[&str]) -> i64 {
    sqlx::query_scalar(
        r#"INSERT INTO own_proofs
             (repos, name, patterns, what_to_try, expected)
         VALUES ('[{"id": 9, "name": "acme/web"}]', $1, $2, 'Search for north.', 'Northwind is listed.')
         RETURNING id"#,
    )
    .bind(name)
    .bind(patterns)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// What the page says about the last time.
async fn last(pool: &PgPool, id: i64) -> (Option<Value>, Option<i64>) {
    let last = "SELECT result, proof_id FROM own_proof_results
                WHERE own_proof_id = $1 AND repo_id = 9";
    let last = sqlx::query_as(last).bind(id).fetch_optional(pool).await;
    last.unwrap().unwrap_or_default()
}

/// The tests of the team that the models were sent.
fn asked_for(hub: &Hub) -> Vec<&String> {
    let prompts = hub.prompts.iter();
    prompts
        .filter(|prompt| prompt.contains("Tests of the team:"))
        .collect()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn own_proofs_run_along_and_keep_their_last_result(pool: PgPool) {
    let search = add(&pool, "Search <b>finds</b> a customer", &["*.mjs"]).await;
    // It is for two repositories, and only this one tries it here.
    let both = r#"UPDATE own_proofs SET repos = repos || '[{"id": 10, "name": "acme/api"}]'"#;
    sqlx::query(both).execute(&pool).await.unwrap();
    let elsewhere = add(&pool, "Not about this change", &["docs/**"]).await;
    let off = add(&pool, "Switched off", &[]).await;
    let foreign = add(&pool, "Of another repository", &[]).await;
    sqlx::query("UPDATE own_proofs SET is_on = false WHERE id = $1")
        .bind(off)
        .execute(&pool)
        .await
        .unwrap();
    let elsewhere_only = r#"UPDATE own_proofs SET repos = '[{"id": 10, "name": "acme/api"}]'
                           WHERE id = $1"#;
    sqlx::query(elsewhere_only)
        .bind(foreign)
        .execute(&pool)
        .await
        .unwrap();
    let site = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    site.ask(1).await;
    let result = site.result().await;
    let own = &result["items"][2];
    assert_eq!(
        (&own["item"]["id"], &own["verdict"]),
        (&json!("o1"), &json!("proven")),
        "{result}"
    );
    {
        let hub = site.hub();
        let [prompt] = asked_for(&hub)[..] else {
            panic!("{:?}", hub.prompts)
        };
        assert!(prompt.contains("Search for north.") && prompt.contains("Northwind is listed."));
        for other in [
            "Not about this change",
            "Switched off",
            "Of another repository",
        ] {
            assert!(!prompt.contains(other), "{other}");
        }
        // What the pull request says about itself is not next to the words of the team.
        assert!(!prompt.contains("The list shows the total."), "{prompt}");
        // They run together with the rest.
        assert_eq!(hub.runs.len(), 1);
    }
    let comment = site.last_comment();
    assert!(comment.contains("**Proofs of the team**"), "{comment}");
    assert!(!comment.contains("<b>finds"), "{comment}");

    let (kept, proof) = last(&pool, search).await;
    let kept = kept.unwrap();
    assert_eq!(
        (&kept["verdict"], &kept["number"]),
        (&json!("proven"), &json!(7))
    );
    assert_eq!(proof, Some(1));
    let results = "SELECT array_agg(repo_id) FROM own_proof_results";
    let results: Vec<i64> = sqlx::query_scalar(results).fetch_one(&pool).await.unwrap();
    assert_eq!(results, [9]);
    for untouched in [elsewhere, off, foreign] {
        assert_eq!(last(&pool, untouched).await, (None, None));
    }
    let cookie = sign_in(&site.router).await;
    let page = site
        .send(get(&format!("/agent-setup/proofs/own/{search}"), &cookie))
        .await;
    let page = text(page).await;
    assert!(
        page.contains("Last result") && page.contains("/proofs/1/files/o1-new.webm"),
        "{page}"
    );
    assert!(!page.contains("<b>finds"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_own_proof_that_fails_is_shown_and_blocks_nothing(pool: PgPool) {
    let search = add(&pool, "Search", &[]).await;
    let gone = runner(|id| match id {
        "o1" => (Page::Shows("Northwind"), Page::Shows("Nothing found")),
        other => good(other),
    });
    let site = Site::start(pool.clone(), Mode::Live, Hub::new(gone)).await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
    assert_eq!(result["items"][2]["verdict"], "regression", "{result}");
    assert_eq!(
        last(&pool, search).await.0.unwrap()["verdict"],
        "regression"
    );
    let comment = site.last_comment();
    assert!(comment.contains("never blocks a merge"), "{comment}");
    let hub = site.hub();
    let is_harmless = |write: &String| write.ends_with("/dispatches") || write.contains("comments");
    // The review of the same push has tests of its own.
    let is_review = |write: &String| write.ends_with("/check-runs");
    assert!(
        hub.writes
            .iter()
            .all(|write| is_harmless(write) || is_review(write))
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn those_without_room_are_named_and_come_first_the_next_time(pool: PgPool) {
    let mut ids = Vec::new();
    for number in 1..=7 {
        ids.push(add(&pool, &format!("Test {number}"), &[]).await);
    }
    let site = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"].as_array().unwrap().len(), 7, "{result}");
    let comment = site.last_comment();
    let named = "Test 6, Test 7 · _Not tried_. At most 5 run together.";
    assert!(comment.contains(named), "{comment}");
    assert!(last(&pool, ids[4]).await.0.is_some());
    // Nothing is known about them yet, so nothing is claimed.
    assert_eq!(last(&pool, ids[5]).await, (None, None));

    site.ask(2).await;
    site.until("the second proof ends", async || {
        site.count("done").await == 2
    })
    .await;
    let hub = site.hub();
    let second = asked_for(&hub)[1];
    assert!(
        second.contains("1. Test 6") && second.contains("2. Test 7"),
        "{second}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_proof_goes_on_when_the_own_ones_cannot_be_planned(pool: PgPool) {
    let search = add(&pool, "Search", &[]).await;
    let mut hub = Hub::new(runner(good));
    hub.plans_own = false;
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"].as_array().unwrap().len(), 2, "{result}");
    assert_eq!(result["items"][0]["verdict"], "proven");
    let comment = site.last_comment();
    assert!(
        comment.contains("- ") && comment.contains("Search · _Not"),
        "{comment}"
    );
    let (kept, proof) = last(&pool, search).await;
    assert_eq!(
        (&kept.unwrap()["verdict"], proof),
        (&json!("not_checked"), Some(1))
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_own_proof_that_was_changed_meanwhile_keeps_no_old_result(pool: PgPool) {
    let search = add(&pool, "Search", &[]).await;
    let mut hub = Hub::new(runner(good));
    hub.new_run = ("in_progress", DEFAULT);
    let site = Site::start(pool.clone(), Mode::Live, hub).await;
    site.ask(1).await;
    site.until("the run has started", async || !site.hub().runs.is_empty())
        .await;
    let changed = "UPDATE own_proofs SET expected = 'Other.', worded_at = now()";
    sqlx::query(changed).execute(&pool).await.unwrap();
    {
        let mut hub = site.hub();
        let run = &mut hub.runs[0];
        (run.status, run.conclusion) = ("completed", Some("success"));
    }
    site.result().await;
    assert_eq!(last(&pool, search).await, (None, None));
}

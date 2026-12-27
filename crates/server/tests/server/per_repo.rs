//! Prompts, knowledge and proofs that are for all repositories, for some or for one.

use axum::http::StatusCode;
use axum::http::header::LOCATION;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, page_at, sign_in, text};
use crate::agent_setup::{number, open, seen};
use crate::fake::{file, findings};
use crate::faults::Site;
use crate::prompts::{edit_find, site_with_prompt};
use crate::providers::between;

const FIND: &str = "/agent-setup/prompts/steps/find";
const MODELS: &str = "model=open_router+acme%2Fcoder&backup=none";
const VERSIONS: &str = "SELECT count(*) FROM repo_prompts";

async fn add_version(site: &Site, repo: i64, text: &str) {
    sqlx::query(
        "INSERT INTO repo_prompts (repo_id, installation_id, step, text, base, models, is_on)
         VALUES ($1, 5, 'find', $2, 'old', '[[\"mesh_api\", \"custom\"], null]', true)",
    )
    .bind(repo)
    .bind(text)
    .execute(&site.pool)
    .await
    .unwrap();
}

/// Reviews a change and returns what the finder was told.
async fn told(site: &Site, head: &str) -> Value {
    let line = format!("wrong({head})");
    {
        let mut world = site.fake.world();
        world.open(7, head, vec![file("a.py", &line)]);
        world.custom_findings = findings(&[("a.py", &line)]);
    }
    site.push(head).await;
    assert_eq!(site.outcome(head).await, "posted");
    let world = site.fake.world();
    let messages: Value = serde_json::from_str(world.custom_prompts.last().unwrap()).unwrap();
    messages[0]["content"].clone()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_version_counts_only_in_its_repository_until_it_is_deleted(pool: PgPool) {
    let site = site_with_prompt(pool).await;
    edit_find(&site, "For everyone.").await;
    add_version(&site, 10, "Only for the api.").await;
    assert_eq!(told(&site, "one").await, "For everyone.");
    add_version(&site, 9, "Only for the web.").await;
    assert_eq!(told(&site, "two").await, "Only for the web.");
    // GitHub never gives the id to another repository, but the name can change.
    let renamed = "UPDATE sweeps SET repo = 'acme/site' WHERE repo_id = 9";
    sqlx::query(renamed).execute(&site.pool).await.unwrap();
    assert_eq!(told(&site, "three").await, "Only for the web.");

    let cookie = sign_in(&site.router).await;
    let common = form(&format!("{FIND}/common?repo=9"), &cookie, "same-origin", "");
    let common = site.router.clone().oneshot(common).await.unwrap();
    assert_eq!(common.status(), StatusCode::SEE_OTHER);
    assert_eq!(told(&site, "four").await, "For everyone.");

    let logged = "SELECT array_agg(own ORDER BY review_id) FROM (
                      SELECT DISTINCT review_id, is_repo_prompt AS own FROM model_calls
                      WHERE step = 'find') AS calls";
    let logged: Vec<bool> = sqlx::query_scalar(logged)
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(logged, [false, true, true, false]);
    for (review, says) in [(1_i64, "Common"), (2, "Only for this repository")] {
        let call = sqlx::query_scalar::<_, i64>(
            "SELECT min(id) FROM model_calls WHERE review_id = $1 AND step = 'find'",
        );
        let call = call.bind(review).fetch_one(&site.pool).await.unwrap();
        let page = page_at(&format!("/logs/review/{review}?step={call}"), &cookie);
        let page = text(site.router.clone().oneshot(page).await.unwrap()).await;
        assert!(page.contains(says), "{page}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_version_is_made_changed_switched_and_deleted(pool: PgPool) {
    let panel = open(pool).await;
    panel.add_open_router().await;
    let here = format!("{FIND}?repo=9");
    let common = panel.page(&here).await;
    assert!(common.contains("The version for all repositories. Changes here count for each"));
    let make = format!("{FIND}/version?repo=9");
    assert!(common.contains(&format!(r#"href="{make}""#)), "{common}");
    let form = panel.page(&make).await;
    assert_eq!(number(&panel, VERSIONS).await, 0, "looking makes none");

    let body = format!(
        "seen={}&version=repo&{MODELS}&text=Only+web.&switch=on",
        seen(&form)
    );
    let saved = panel.send(&here, &body).await;
    assert_eq!(saved, format!("{here}&done=saved#detail"));
    let own = panel.page(&here).await;
    assert!(own.contains("Only web.") && own.contains("Only for acme/web."));
    assert!(own.contains("Use Default Template") && !own.contains("Reset to default"));
    // Neither the common one nor another repository has it.
    for other in [FIND.to_owned(), format!("{FIND}?repo=10")] {
        let page = panel.page(&other).await;
        assert!(!page.contains("Only web."), "{other}");
    }
    let everywhere = panel.page(FIND).await;
    assert!(everywhere.contains("1 own version"));
    assert!(everywhere.contains(&format!(r#"href="{here}">acme/web</a>"#)));

    // An old form changes nothing, neither here nor for all repositories.
    let late = panel
        .refused(&here, &body.replace("Only+web", "Late+web"))
        .await;
    assert!(late.contains("Late web.") && late.contains("Only web."));
    assert_eq!(number(&panel, "SELECT count(*) FROM step_prompts").await, 0);

    // Other steps can be switched for one repository alone.
    let summary = "/agent-setup/prompts/steps/summarize";
    let form = panel.page(&format!("{summary}/version?repo=9")).await;
    let text = "text=Be+brief.";
    let new = format!("seen={}&version=repo&{MODELS}&{text}", seen(&form));
    panel.send(&format!("{summary}?repo=9"), &new).await;
    panel
        .send(&format!("{summary}/switch?repo=9"), "switch=off")
        .await;
    let off = "SELECT count(*) FROM repo_prompts WHERE NOT is_on AND step = 'summarize'";
    assert_eq!(number(&panel, off).await, 1);
    let ask = format!("{FIND}/common?repo=9");
    let plain = "This repository then uses the version for all repositories.";
    let question = panel.page(&ask).await;
    assert!(question.contains("Use Default Template for Find?") && question.contains(plain));
    let body = format!("seen={}&{MODELS}&text=For+everyone.", seen(&everywhere));
    panel.send(FIND, &body).await;
    let edited = "This repository then uses the version for all repositories, which was edited.";
    assert!(panel.page(&ask).await.contains(edited));
    assert!(panel.page(FIND).await.contains("Reset to default"));
    let again = panel.send(&ask, "").await;
    assert_eq!(again, format!("{here}&done=common_again#detail"));
    let common = panel.page(&here).await;
    assert!(common.contains("For everyone.") && !common.contains("Only web."));
    assert_eq!(number(&panel, VERSIONS).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn versions_need_an_admin_and_a_repository_that_is_known(pool: PgPool) {
    let panel = open(pool).await;
    panel.add_open_router().await;
    let form_page = panel.page(&format!("{FIND}/version?repo=9")).await;
    let body = format!("seen={}&version=repo&{MODELS}&text=Mine.", seen(&form_page));
    panel.send(&format!("{FIND}?repo=9"), &body).await;
    let state = async || {
        let all = "SELECT count(*) FROM repo_prompts WHERE text = 'Mine.' AND is_on";
        (
            number(&panel, all).await,
            number(&panel, VERSIONS).await,
            number(&panel, "SELECT count(*) FROM step_prompts").await,
        )
    };
    for (action, body) in [
        ("?repo=9", body.replace("Mine", "Forged")),
        ("/switch?repo=9", "switch=off".to_owned()),
        ("/common?repo=9", String::new()),
        ("/default?repo=9", "seen=x&choice=take".to_owned()),
    ] {
        let url = format!("{FIND}{action}");
        let forged = form(&url, &panel.cookie, "cross-site", &body);
        let forged = panel.router.clone().oneshot(forged).await.unwrap();
        assert_eq!(forged.status(), StatusCode::FORBIDDEN, "{url}");
        let stranger = form(&url, "", "same-origin", &body);
        let stranger = panel.router.clone().oneshot(stranger).await.unwrap();
        assert_eq!(stranger.headers()[LOCATION], "/sign-in", "{url}");
    }
    // A version without a repository must not become the common one.
    for repo in ["?repo=77", ""] {
        let request = form(
            &format!("{FIND}{repo}"),
            &panel.cookie,
            "same-origin",
            &body,
        );
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{repo}");
    }
    assert_eq!(state().await, (1, 1, 0));
    for page in [
        FIND,
        "/agent-setup/prompts",
        "/agent-setup/proofs",
        "/agent-setup/proofs/results",
        "/agent-setup/knowledge",
        "/agent-setup/knowledge/new",
    ] {
        let request = page_at(&format!("{page}?repo=77"), &panel.cookie);
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{page}");
        // The select sends nothing for all repositories.
        panel.page(&format!("{page}?repo=")).await;
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn entries_show_where_they_count(pool: PgPool) {
    let panel = open(pool).await;
    panel.add_open_router().await;
    let prompt = crate::providers::encoded(&knightsaber_engine::custom_text("Look for forms."));
    for (tab, fields) in [
        ("prompts", format!("{MODELS}&text={prompt}")),
        ("knowledge", "kind=rule&text=Be+kind.".to_owned()),
        ("proofs", "what_to_try=Search.&expected=Found.".to_owned()),
    ] {
        let list = format!("/agent-setup/{tab}");
        let new = format!("{list}/new");
        for (name, repos) in [
            ("Everywhere", ""),
            ("Web", "&repos=acme%2Fweb"),
            ("Both", "&repos=acme%2Fweb&repos=acme%2Fapi"),
        ] {
            let body = format!("name={name}&{fields}{repos}");
            panel.send(&new, &body).await;
        }
        let marks = async |page: &str| {
            let page = panel.page(page).await;
            ["Everywhere", "Web", "Both"].map(|name| {
                let (_, row) = page.split_once(&format!(">{name}<"))?;
                let (row, _) = row.split_once("</small>")?;
                Some(between(row, r#"tc-mark">"#, "<").to_owned())
            })
        };
        let all = marks(&list).await;
        let shown = ["All repositories", "acme/web", "2 repositories"];
        assert_eq!(all, shown.map(|mark| Some(mark.to_owned())), "{tab}");
        let web = marks(&format!("{list}?repo=9")).await;
        let shown = ["Common", "Only here", "2 repositories"];
        assert_eq!(web, shown.map(|mark| Some(mark.to_owned())), "{tab}");
        assert_eq!(marks(&format!("{list}?repo=10")).await[1], None, "{tab}");

        // A new one is for the repository that is shown.
        let preset = panel.page(&format!("{new}?repo=10")).await;
        assert!(preset.contains(r#"name="repos" value="acme/api""#), "{tab}");
        let body = format!("name=Api&{fields}&repos=acme%2Fapi");
        let added = panel.send(&format!("{new}?repo=10"), &body).await;
        assert!(added.contains("?repo=10&done="), "{added}");
        // One for another repository is not in this list, so the page shows all of them.
        let body = format!("name=Other&{fields}&repos=acme%2Fweb");
        let added = panel.send(&format!("{new}?repo=10"), &body).await;
        assert!(!added.contains("repo=10"), "{added}");

        let unknown = format!("name=X&{fields}&repos=acme%2Fother");
        let refused = panel.refused(&new, &unknown).await;
        assert!(refused.contains("not installed on acme/other"), "{tab}");
    }

    // The repositories go by their number, so a new name changes nothing.
    sqlx::query("UPDATE sweeps SET repo = 'acme/site' WHERE repo_id = 9")
        .execute(&panel.pool)
        .await
        .unwrap();
    let page = panel.page("/agent-setup/knowledge/own/2?repo=9").await;
    assert!(page.contains(r#"name="repos" value="acme/site""#), "{page}");
    assert!(page.contains("Only here"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_view_of_all_leads_to_the_rules_that_need_an_answer(pool: PgPool) {
    let panel = open(pool).await;
    panel.add_open_router().await;
    let claim = json!({
        "path": "AGENTS.md", "lines": [1, 1], "source": ["Be kind."], "text": "Be kind.",
        "quote": "Be kind.", "question": "Be kind?", "topic": "other", "kind": "review",
        "scope": {"folder": "", "file_globs": [], "globs": []},
    });
    let evidence = json!({"follow": [], "against": [], "note": "", "is_outdated": false, "outcome": "no_code",
                          "tally": {"follow": 0, "against": 0, "files": 1, "found": 0,
                                    "looked_at": 0, "unclear": 0}});
    sqlx::query(
        "INSERT INTO rules (repo_id, installation_id, fingerprint, claim, evidence, checked_in)
         SELECT 9, 5, n::text, $1, $2, 1 FROM generate_series(1, 2) AS n",
    )
    .bind(claim)
    .bind(evidence)
    .execute(&panel.pool)
    .await
    .unwrap();
    let all = panel.page("/agent-setup/knowledge?show=ask").await;
    assert!(all.contains("2 rules need an answer"), "{all}");
    assert!(all.contains(r#"href="/agent-setup/knowledge?repo=9&amp;show=ask"#));
    assert!(all.contains("Choose a repository to see the rules from its files."));
    // With only one repository there is nothing to choose.
    sqlx::query("DELETE FROM sweeps WHERE repo_id = 10")
        .execute(&panel.pool)
        .await
        .unwrap();
    let only = panel.page("/agent-setup/knowledge").await;
    assert!(only.contains("Be kind.") && !only.contains("Choose a repository"));
}

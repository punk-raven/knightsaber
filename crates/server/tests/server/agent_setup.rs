//! What an admin adds on the pages Prompts, Proofs and Knowledge, as a browser without scripts sends it.

use axum::http::StatusCode;
use axum::http::header::LOCATION;
use sqlx::{AssertSqlSafe, PgPool};
use tower::ServiceExt;

use crate::admin::{form, page_at};
use crate::providers::{Panel, between, encoded};

const KNOWLEDGE: &str = "/agent-setup/knowledge";
const PROOFS: &str = "/agent-setup/proofs";
const RULE: &str = "kind=rule&name=Refunds&text=Refunds+need+two+people.&repos=acme%2Fweb";
const PROOF: &str =
    "name=Search&repos=acme%2Fweb&what_to_try=Search+for+north.&expected=Northwind+is+listed.";

/// Starts with two repositories that knightsaber is installed on.
pub async fn open(pool: PgPool) -> Panel {
    let panel = Panel::open(pool).await;
    sqlx::query(
        "INSERT INTO sweeps (repo_id, installation_id, repo, swept_until)
         VALUES (9, 5, 'acme/web', now()), (10, 5, 'acme/api', now())
         ON CONFLICT DO NOTHING",
    )
    .execute(&panel.pool)
    .await
    .unwrap();
    panel
}

pub async fn number(panel: &Panel, query: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(query.to_owned()))
        .fetch_one(&panel.pool)
        .await
        .unwrap()
}

pub fn seen(page: &str) -> String {
    between(page, r#"name="seen" value=""#, "\"").to_owned()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn old_addresses_lead_to_the_new_pages(pool: PgPool) {
    let panel = open(pool).await;
    let proof: i64 = sqlx::query_scalar(
        "INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, preview_token,
                             head_sha, status, finished_at)
         VALUES (5, 9, 'acme/web', 7, 'dev', 't', 'aaa', 'done', now()) RETURNING id",
    )
    .fetch_one(&panel.pool)
    .await
    .unwrap();
    for (old, new) in [
        ("/prompts", "/agent-setup/prompts".to_owned()),
        (
            "/prompts/steps/find",
            "/agent-setup/prompts/steps/find".to_owned(),
        ),
        ("/prompts/new", "/agent-setup/prompts/new".to_owned()),
        ("/knowledge?repo=9", format!("{KNOWLEDGE}?repo=9")),
        ("/proofs", format!("{PROOFS}/results")),
        (
            &format!("/proofs/{proof}?item=c1&side=new&t=4"),
            format!("{PROOFS}/results/{proof}/full?item=c1&side=new&t=4"),
        ),
    ] {
        let request = page_at(old, &panel.cookie);
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::PERMANENT_REDIRECT, "{old}");
        assert_eq!(answer.headers()[LOCATION], new, "{old}");
        panel.page(&new).await;
        // Nobody learns anything without signing in.
        let stranger = panel.router.clone().oneshot(page_at(old, "")).await;
        let place = stranger.unwrap().headers()[LOCATION].clone();
        assert!(place.to_str().unwrap().starts_with("/sign-in"), "{old}");
    }
    assert_eq!(panel.leads("/agent-setup").await, "/agent-setup/prompts");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn own_entries_need_an_admin_on_the_page_itself(pool: PgPool) {
    let panel = open(pool).await;
    panel.send(&format!("{KNOWLEDGE}/new"), RULE).await;
    panel.send(&format!("{PROOFS}/new"), PROOF).await;
    let state = async || -> Vec<String> {
        let all = "SELECT to_jsonb(k)::text FROM own_knowledge k
                   UNION ALL SELECT to_jsonb(p)::text FROM own_proofs p ORDER BY 1";
        sqlx::query_scalar(all)
            .fetch_all(&panel.pool)
            .await
            .unwrap()
    };
    let before = state().await;
    assert_eq!(before.len(), 2);
    for (place, body) in [(KNOWLEDGE, RULE), (PROOFS, PROOF)] {
        for (action, body) in [
            ("new", body.replace("name=", "name=Another+")),
            ("own/1", format!("seen=x&{body}")),
            ("own/1/switch", "switch=off".to_owned()),
            ("own/1/delete", String::new()),
        ] {
            let url = format!("{place}/{action}");
            let forged = form(&url, &panel.cookie, "cross-site", &body);
            let forged = panel.router.clone().oneshot(forged).await.unwrap();
            assert_eq!(forged.status(), StatusCode::FORBIDDEN, "{url}");
            let stranger = form(&url, "", "same-origin", &body);
            let stranger = panel.router.clone().oneshot(stranger).await.unwrap();
            assert_eq!(stranger.headers()[LOCATION], "/sign-in", "{url}");
        }
    }
    assert_eq!(state().await, before);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn own_knowledge_is_added_changed_switched_and_deleted(pool: PgPool) {
    let panel = open(pool).await;
    let new = format!("{KNOWLEDGE}/new");
    let long = "x".repeat(501);
    for (body, reason) in [
        ("kind=rule&name=&text=x".to_owned(), "Enter a name."),
        (
            "kind=rule&name=A&text=+".into(),
            "Write what reviews should know.",
        ),
        (
            format!("kind=rule&name=A&text={long}"),
            "501 characters. At most 500",
        ),
        (
            format!("kind=rule&name={}&text=x", "n".repeat(61)),
            "at most 60 characters",
        ),
        (
            "kind=rule&name=A&text=x&repos=acme%2Fother".into(),
            "not installed on acme/other",
        ),
        (
            "kind=rule&name=A&text=x&folders=%5B".into(),
            "is not a folder or file pattern",
        ),
        (
            format!("kind=rule&name=A&text=x&reason={}", "r".repeat(301)),
            "The reason has 301 characters. At most 300",
        ),
        (
            format!("kind=rule&name=A&text=x&good_example={}", "g".repeat(401)),
            "The good example has 401 characters. At most 400",
        ),
    ] {
        let refused = panel.refused(&new, &body).await;
        assert!(refused.contains(reason), "{reason}");
    }
    let hostile = "</textarea><script>alert(1)</script>";
    let body = format!(
        "kind=background&name=Old+%3Ci%3E&text={}&repos=&folders=src%2F**&folders=",
        encoded(hostile)
    );
    let added = panel.send(&new, &body).await;
    assert_eq!(
        added,
        format!("{KNOWLEDGE}/own/1?done=knowledge_added#detail")
    );
    // It is in the list of every repository.
    for repo in [9, 10] {
        let list = panel
            .page(&format!("{KNOWLEDGE}?repo={repo}&show=own"))
            .await;
        assert!(
            list.contains("Old &lt;i&gt;")
                && list.contains(r#"<span class="tc-mark">Common</span>"#)
        );
        assert!(!list.contains("<script>alert"));
    }
    let taken = panel
        .refused(&new, &body.replace("name=Old", "name=OLD"))
        .await;
    assert!(taken.contains("Another entry has this name already."));

    let page = format!("{KNOWLEDGE}/own/1");
    let state = seen(&panel.page(&page).await);
    let edit = format!("seen={state}&kind=rule&name=Old&text=New+words&repos=acme%2Fweb");
    let saved = panel.send(&page, &edit).await;
    assert_eq!(saved, format!("{page}?done=saved#detail"));
    let api = panel.page(&format!("{KNOWLEDGE}?repo=10")).await;
    assert!(!api.contains("New words"), "{api}");
    let late = edit.replace("New+words", "Late+words");
    let refused = panel.refused(&page, &late).await;
    assert!(refused.contains("Someone else changed this entry"));
    assert!(refused.contains("Late words") && refused.contains("New words"));

    let back = format!("{KNOWLEDGE}?repo=9");
    let switch = format!("{page}/switch");
    let off = format!("switch=off&back={}", encoded(&back));
    assert_eq!(
        panel.send(&switch, &off).await,
        format!("{back}&done=saved")
    );
    assert_eq!(
        number(&panel, "SELECT count(*) FROM own_knowledge WHERE is_on").await,
        0
    );
    // A form cannot lead to another site.
    let away = "switch=on&back=https%3A%2F%2Fevil.test%2Fagent-setup%2F";
    assert_eq!(
        panel.send(&switch, away).await,
        "/agent-setup/prompts?done=saved"
    );

    let question = panel.page(&format!("{page}/delete")).await;
    assert!(question.contains("Delete Old?"));
    assert_eq!(
        number(&panel, "SELECT count(*) FROM own_knowledge").await,
        1
    );
    panel.send(&format!("{page}/delete"), "").await;
    assert_eq!(
        number(&panel, "SELECT count(*) FROM own_knowledge").await,
        0
    );
    let refused = panel.refused(&page, &late).await;
    assert!(refused.contains("Someone else deleted this entry") && refused.contains("Late words"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_reason_and_examples_of_an_own_rule_are_kept_shown_and_never_lost_to_someone_else(
    pool: PgPool,
) {
    let panel = open(pool).await;
    let new = format!("{KNOWLEDGE}/new");
    let hostile = encoded("</textarea><script>alert(1)</script>");
    let body = format!("{RULE}&reason=Fraud.&bad_example={hostile}&good_example=+");
    panel.send(&new, &body).await;
    let stored = "SELECT count(*) FROM own_knowledge
                  WHERE reason = 'Fraud.' AND bad_example LIKE '</textarea>%'
                    AND good_example IS NULL";
    assert_eq!(number(&panel, stored).await, 1);
    let page = format!("{KNOWLEDGE}/own/1");
    let html = panel.page(&page).await;
    assert!(html.contains("Fraud.</textarea>"), "{html}");
    assert!(!html.contains("<script>alert"), "{html}");

    // Only the reason changes, and somebody with an older form is told.
    let edit = format!("seen={}&{RULE}&reason=", seen(&html));
    panel.send(&page, &format!("{edit}Theft.")).await;
    let refused = panel.refused(&page, &format!("{edit}Late.")).await;
    assert!(refused.contains("Someone else changed this entry"));
    assert!(refused.contains("Late.") && refused.contains("Reason: Theft."));
    let emptied = "SELECT count(*) FROM own_knowledge
                   WHERE reason = 'Theft.' AND bad_example IS NULL";
    assert_eq!(number(&panel, emptied).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_twenty_entries_can_be_on_for_one_repository(pool: PgPool) {
    let panel = open(pool).await;
    let add = async |name: &str, repo: &str| {
        let body = format!("kind=rule&name={name}&text=x&repos={repo}");
        panel.send(&format!("{KNOWLEDGE}/new"), &body).await
    };
    for name in 0..15 {
        add(&format!("Web{name}"), "acme%2Fweb").await;
    }
    for name in 0..5 {
        let added = add(&format!("All{name}"), "").await;
        assert!(added.contains("done=knowledge_added#"), "{added}");
    }
    // What is for all repositories counts in each of them.
    for (name, repo) in [("Web", "acme%2Fweb"), ("All", "")] {
        let added = add(name, repo).await;
        assert!(added.contains("done=knowledge_added_off#"), "{added}");
    }
    let api = add("Api", "acme%2Fapi").await;
    assert!(api.contains("done=knowledge_added#"), "{api}");
    let on = "SELECT count(*) FROM own_knowledge
              WHERE is_on AND is_for(repos, 9)";
    assert_eq!(number(&panel, on).await, 20);
    let off = "SELECT min(id) FROM own_knowledge WHERE NOT is_on";
    let off = number(&panel, off).await;
    let back = format!(
        "switch=on&back={}",
        encoded(&format!("{KNOWLEDGE}/own/{off}"))
    );
    let refused = panel
        .send(&format!("{KNOWLEDGE}/own/{off}/switch"), &back)
        .await;
    let refused = panel.page(&refused).await;
    assert!(
        refused.contains("At most 20 entries can be on for a repository."),
        "{refused}"
    );
    // Two forms at once cannot get past the limit either.
    sqlx::query("UPDATE own_knowledge SET is_on = false WHERE title IN ('Web0', 'Web1')")
        .execute(&panel.pool)
        .await
        .unwrap();
    let names = ["At1", "At2", "At3", "At4", "At5", "At6"];
    let [a, b, c, d, e, f] = names.map(|name| add(name, "acme%2Fweb"));
    tokio::join!(a, b, c, d, e, f);
    assert_eq!(number(&panel, on).await, 20);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn own_proofs_are_added_changed_switched_and_deleted(pool: PgPool) {
    let panel = open(pool).await;
    let new = format!("{PROOFS}/new");
    let long = "x".repeat(1_001);
    let without = |field: &str| {
        let fields = PROOF.split('&').filter(|own| !own.starts_with(field));
        fields.collect::<Vec<_>>().join("&")
    };
    for (body, reason) in [
        (without("name"), "Enter a name."),
        (without("what_to_try"), "Write what to try."),
        (without("expected"), "Write what must happen."),
        (
            format!("{}&expected={long}", without("expected")),
            "1001 characters. At most 1000",
        ),
        (PROOF.replace("web", "other"), "not installed on acme/other"),
    ] {
        let refused = panel.refused(&new, &body).await;
        assert!(refused.contains(reason), "{reason}: {refused}");
    }
    let added = panel.send(&new, PROOF).await;
    let page = format!("{PROOFS}/own/1");
    assert_eq!(added, format!("{page}?done=proof_added#detail"));
    let shown = panel.page(&page).await;
    assert!(shown.contains("Search for north.") && shown.contains("Not tried yet"));
    let taken = panel
        .refused(&new, &PROOF.replace("Search&", "SEARCH&"))
        .await;
    assert!(taken.contains("Another proof has this name already."));

    // A result says nothing about another test, but the name and the files can change.
    let tried = r#"INSERT INTO own_proof_results (own_proof_id, repo_id, result) VALUES (1, 9,
        '{"repo": "acme/web", "number": 7, "verdict": "proven", "reason": "Seen.", "item": "o1"}')"#;
    sqlx::query(tried).execute(&panel.pool).await.unwrap();
    let results = "SELECT count(*) FROM own_proof_results";
    let edit = format!("seen={}&{PROOF}", seen(&shown)).replace("=Search&", "=Find&");
    panel.send(&page, &edit).await;
    assert_eq!(number(&panel, results).await, 1);
    let late = panel.refused(&page, &edit).await;
    assert!(late.contains("Someone else changed this proof"));
    let edit = format!("seen={}&{PROOF}", seen(&late)).replace("Northwind", "Contoso");
    panel.send(&page, &edit).await;
    assert_eq!(number(&panel, results).await, 0);

    let off = panel.send(&format!("{page}/switch"), "switch=off").await;
    assert!(off.ends_with("done=saved"));
    assert_eq!(
        number(&panel, "SELECT count(*) FROM own_proofs WHERE is_on").await,
        0
    );
    assert!(
        panel
            .page(&format!("{page}/delete"))
            .await
            .contains("Delete Search?")
    );
    panel.send(&format!("{page}/delete"), "").await;
    assert_eq!(number(&panel, "SELECT count(*) FROM own_proofs").await, 0);

    for name in 0..20 {
        panel
            .send(&new, &PROOF.replace("=Search&", &format!("=Search{name}&")))
            .await;
    }
    let refused = panel.refused(&new, PROOF).await;
    assert!(
        refused.contains("There are 20 proofs for this repository already."),
        "{refused}"
    );
}

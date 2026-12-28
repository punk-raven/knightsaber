//! Rule files of other repositories, from the address that an admin enters to a finding that names
//! them.

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, text};
use crate::fake::{Elsewhere, World, findings};
use crate::knowledge::{Panel, SERVICE, judged, look_for, number, rule};

const ADDRESS: &str = "https://github.com/other/guides/blob/main/docs/python.md";
const NAME: &str = "other/guides:docs/python.md";
const GUIDE: &str =
    "# Python\n\n## Calls\n\n- Close what you open.\n\n## Names\n\n- Say the unit.\n";
const CLOSE: &str = "Rule: Close what you open.";
const UNIT: &str = "Rule: Say the unit.";

/// Commits have to look like real ones.
fn commit(digit: char) -> String {
    digit.to_string().repeat(40)
}

/// Puts a version of a guide on the main branch.
fn publish(repo: &mut Elsewhere, digit: char, path: &'static str, text: &str) {
    repo.refs.insert("heads/main", commit(digit));
    repo.files.insert((commit(digit), path), text.to_owned());
}

fn guides(visibility: &'static str) -> Elsewhere {
    let mut repo = Elsewhere {
        id: 70,
        name: "other/guides",
        visibility,
        is_installed: false,
        refs: [("tags/v1", commit('1'))].into(),
        files: [].into(),
    };
    publish(&mut repo, '1', "docs/python.md", GUIDE);
    repo
}

/// A repository with its own rules, and a public guide elsewhere.
async fn start(pool: PgPool, change: impl FnOnce(&mut World)) -> Panel {
    Panel::start_with(pool, |world| {
        world.elsewhere = vec![guides("public")];
        world.rules = json!([
            rule("Handlers call a service."),
            rule("Close what you open."),
            rule("Say the unit."),
        ]);
        world.searches = json!([look_for(1, &[r"service\.", r"^db\."], false)]);
        world.judgement = json!([judged(1, &["follows", "follows", "breaks"])]);
        change(world);
    })
    .await
}

/// Sends a form about guides, and returns the status and the page with it.
async fn send(panel: &Panel, action: &str, body: &[(&str, &str)]) -> (StatusCode, String) {
    let body = serde_urlencoded::to_string(body).unwrap();
    let url = format!("/agent-setup/knowledge/guides/{action}?repo=9");
    let request = form(&url, &panel.cookie, "same-origin", &body);
    let response = panel.site.router.clone().oneshot(request).await.unwrap();
    (response.status(), text(response).await)
}

async fn add(panel: &Panel, address: &str) -> (StatusCode, String) {
    send(panel, "new", &[("repo", "9"), ("address", address)]).await
}

async fn guide_page(panel: &Panel) -> String {
    let id = guide_id(panel).await;
    let url = format!("/agent-setup/knowledge/guides/{id}?repo=9");
    let (status, html) = panel.get(&url).await;
    assert_eq!(status, StatusCode::OK);
    html
}

async fn guide_id(panel: &Panel) -> i64 {
    number(&panel.site.pool, "SELECT max(id) FROM rule_guides").await
}

async fn press(panel: &Panel, button: &str, body: &[(&str, &str)]) -> (StatusCode, String) {
    let id = guide_id(panel).await;
    let body = [&[("repo", "9")], body].concat();
    send(panel, &format!("{id}/{button}"), &body).await
}

/// How often GitHub was asked about the repository of the guide.
fn asked(panel: &Panel) -> usize {
    let world = panel.world();
    let asked = world.asked.iter();
    asked.filter(|path| path.contains("/guides")).count()
}

async fn count(panel: &Panel) -> i64 {
    number(&panel.site.pool, "SELECT count(*) FROM rule_guides").await
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_guide_is_added_read_measured_confirmed_and_named_in_a_finding(pool: PgPool) {
    let panel = start(pool, |_| {}).await;
    let form = panel.get("/agent-setup/knowledge/guides/new?repo=9").await;
    assert!(form.1.contains("Address on GitHub"), "{}", form.1);
    let body = [("repo", "9"), ("address", ADDRESS), ("folders", "src/**")];
    assert_eq!(send(&panel, "new", &body).await.0, StatusCode::SEE_OTHER);
    assert!(panel.world().rule_prompts.is_empty(), "nothing is paid yet");
    let html = guide_page(&panel).await;
    let link = format!(
        "https://github.com/other/guides/blob/{}/docs/python.md",
        commit('1')
    );
    for part in [
        &*link,
        NAME,
        "1111111, from branch main",
        "src/**",
        "not read to its end yet",
    ] {
        assert!(html.contains(part), "{part} is missing in {html}");
    }
    assert!(
        panel
            .page()
            .await
            .contains("Rule files of other repositories")
    );

    let before = asked(&panel);
    assert_eq!(panel.read().await, "done");
    let html = panel.rule(CLOSE).await;
    assert!(html.contains("2 of 3 places follow it."), "{html}");
    assert!(html.contains(&format!("{link}#L5")), "{html}");
    assert!(html.contains(&format!("{NAME}:5")), "{html}");
    assert!(
        guide_page(&panel)
            .await
            .contains("2 rules from it, 0 in use.")
    );

    let unconfirmed = panel.review("before").await;
    assert!(!unconfirmed.contains(CLOSE), "{unconfirmed}");
    panel.answer(CLOSE, "use").await;
    panel.answer(SERVICE, "use").await;
    {
        let mut world = panel.world();
        world.findings = findings(&[("src/c.py", "db.put(after)")]);
        world.rule_breaks = json!([{"finding": 1, "rule": 2}]);
    }
    let prompt = panel.review("after").await;
    // What the team wrote itself comes first, and the model is told that it counts more.
    let own = prompt.find(&format!("1. {SERVICE}"));
    let other = prompt.find(&format!("2. {CLOSE} (for src/**, from a guide)"));
    assert!(own.is_some() && own < other, "{prompt}");
    assert!(prompt.contains("Others wrote the guides."), "{prompt}");
    let comment = panel.world().inline.last().unwrap()["body"].to_string();
    assert!(
        comment.contains(CLOSE) && comment.contains(&format!("{NAME}:5")),
        "{comment}"
    );
    assert_eq!(
        asked(&panel),
        before,
        "only an admin makes the server ask there"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_address_that_cannot_be_used_adds_nothing_and_says_why(pool: PgPool) {
    let panel = start(pool, |world| {
        let repo = &mut world.elsewhere[0];
        let long = "- A rule.\n".repeat(17_000);
        repo.files.insert((commit('1'), "long.md"), long);
        repo.files.insert((commit('1'), "empty.md"), "\n".into());
        repo.files.insert((commit('1'), "binary.md"), "a\0b".into());
    })
    .await;
    let at = |rest: &str| format!("https://github.com/other/guides/blob/{rest}");
    let fork = format!("{}/docs/python.md", commit('9'));
    for (address, reason) in [
        (
            "https://evil.test/other/guides/blob/main/a.md".to_owned(),
            "Enter the address",
        ),
        (
            "http://169.254.169.254/a.md".to_owned(),
            "Enter the address",
        ),
        (at("main/../../a.md"), "Enter the address"),
        (at("main/tool.sh"), "Enter the address"),
        (
            "https://github.com/other/none/blob/main/a.md".to_owned(),
            "cannot read this repository",
        ),
        (
            "https://github.com/acme/web/blob/main/AGENTS.md".to_owned(),
            "in the repository itself",
        ),
        (at("gone/docs/python.md"), "no such branch"),
        (at(&fork), "no such branch"),
        (at("main/docs/gone.md"), "no such file"),
        (at("main/long.md"), "over 160 KB"),
        (at("main/empty.md"), "is empty"),
        (at("main/binary.md"), "not a text"),
    ] {
        let (status, html) = add(&panel, &address).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{address}");
        assert!(html.contains(reason), "{address}: {html}");
    }
    let bad = [("repo", "9"), ("address", ADDRESS), ("folders", "src/[")];
    let (status, html) = send(&panel, "new", &bad).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("not a folder or file pattern") && html.contains(ADDRESS),
        "{html}"
    );
    let unknown = [("repo", "123"), ("address", ADDRESS)];
    assert_eq!(send(&panel, "new", &unknown).await.0, StatusCode::NOT_FOUND);
    assert_eq!(count(&panel).await, 0);

    // A tag and a commit are fine, but each file only once and not too many.
    assert_eq!(
        add(&panel, &at("v1/docs/python.md")).await.0,
        StatusCode::SEE_OTHER
    );
    assert!(guide_page(&panel).await.contains("from tag v1"));
    let fixed = at(&format!("{}/docs/python.md", commit('1')));
    assert!(
        add(&panel, &fixed)
            .await
            .1
            .contains("uses that file already")
    );
    sqlx::query(
        "INSERT INTO rule_guides (repo_id, installation_id, source_id, source, path, followed,
                                  commit_sha, content, patterns, is_private, added_by)
         SELECT 9, 5, 71, 'a/b', number || '.md', 'heads/main', 'a', 'Be kind.', '{}', false, 'me'
         FROM generate_series(1, 4) AS number",
    )
    .execute(&panel.site.pool)
    .await
    .unwrap();
    panel.world().elsewhere[0]
        .files
        .insert((commit('1'), "new.md"), GUIDE.into());
    assert!(
        add(&panel, &at("main/new.md"))
            .await
            .1
            .contains("at most 5")
    );
    assert_eq!(count(&panel).await, 5);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_moved_branch_changes_nothing_until_an_admin_takes_the_newer_version(pool: PgPool) {
    let panel = start(pool, |_| {}).await;
    add(&panel, ADDRESS).await;
    assert_eq!(panel.read().await, "done");
    panel.answer(CLOSE, "use").await;
    panel.answer(UNIT, "use").await;
    let page = async || guide_page(&panel).await;

    assert_eq!(press(&panel, "look", &[]).await.0, StatusCode::SEE_OTHER);
    assert!(!page().await.contains("There is a newer version"));
    // Another commit that leaves the file alone is no news.
    publish(
        &mut panel.world().elsewhere[0],
        '2',
        "docs/python.md",
        GUIDE,
    );
    press(&panel, "look", &[]).await;
    assert!(!page().await.contains("There is a newer version"));

    let changed = GUIDE.replace("Say the unit.", "Name the unit.");
    publish(
        &mut panel.world().elsewhere[0],
        '3',
        "docs/python.md",
        &changed,
    );
    panel.world().rule_prompts.clear();
    let before = asked(&panel);
    assert_eq!(panel.read().await, "done");
    assert!(panel.review("one").await.contains(UNIT));
    assert_eq!((asked(&panel), panel.times_read("Close what")), (before, 0));

    panel.world().rule_prompts.clear();
    press(&panel, "look", &[]).await;
    let html = page().await;
    assert!(
        html.contains("There is a newer version") && html.contains("3333333"),
        "{html}"
    );
    assert!(html.contains("1111111, from branch main"), "{html}");
    assert!(
        panel.world().rule_prompts.is_empty(),
        "looking costs nothing"
    );

    // Only the version that the page showed can be taken.
    let (status, html) = press(&panel, "take", &[("commit", &commit('2'))]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("changed this meanwhile"), "{html}");

    panel.world().rules = json!([rule("Name the unit.")]);
    let taken = press(&panel, "take", &[("commit", &commit('3'))]).await;
    assert_eq!(taken.0, StatusCode::SEE_OTHER);
    assert_eq!(panel.reading_ends(9).await, "done");
    assert_eq!(panel.state(CLOSE).await, "in_use");
    assert_eq!(panel.state(UNIT).await, "not_used replaced");
    assert_eq!(panel.state("Rule: Name the unit.").await, "open");
    let html = page().await;
    assert!(html.contains("3333333, from branch main"), "{html}");
    assert!(!html.contains("There is a newer version"), "{html}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_private_guide_needs_access_and_a_private_repository(pool: PgPool) {
    let address = "https://github.com/acme/guides/blob/main/docs/python.md";
    let panel = start(pool, |world| {
        let mut own = guides("private");
        (own.id, own.name) = (71, "acme/guides");
        world.elsewhere = vec![guides("private"), own];
    })
    .await;
    // Of another account, or without the App: the same answer as for one that does not exist.
    for refused in [
        ADDRESS,
        address,
        "https://github.com/acme/none/blob/main/a.md",
    ] {
        assert!(
            add(&panel, refused)
                .await
                .1
                .contains("cannot read this repository")
        );
    }
    // Being installed there does not help another account.
    for repo in &mut panel.world().elsewhere {
        repo.is_installed = true;
    }
    assert!(
        add(&panel, ADDRESS)
            .await
            .1
            .contains("cannot read this repository")
    );
    panel.world().are_public = true;
    assert!(
        add(&panel, address)
            .await
            .1
            .contains("Only a private repository can use it")
    );
    assert_eq!(count(&panel).await, 0);

    panel.world().are_public = false;
    assert_eq!(add(&panel, address).await.0, StatusCode::SEE_OTHER);
    assert!(
        guide_page(&panel)
            .await
            .contains("Everyone who can read the reviews")
    );
    panel.read().await;
    panel.answer(CLOSE, "use").await;
    panel.answer(SERVICE, "use").await;
    assert!(panel.review("one").await.contains(CLOSE));

    // Reviews would show its rules to everybody from now on.
    panel.world().are_public = true;
    let prompt = panel.review("two").await;
    assert!(
        prompt.contains(SERVICE) && !prompt.contains(CLOSE),
        "{prompt}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_long_guide_is_read_in_parts_and_only_once(pool: PgPool) {
    let topics: String = (0..300)
        .map(|topic| {
            let words = "Some words that explain it. ".repeat(10);
            format!("## Topic {topic}\n\n{words}\n\n- Rule number {topic} holds.\n\n")
        })
        .collect();
    let panel = start(pool, |world| {
        assert!(topics.len() > 87 * 1024);
        publish(&mut world.elsewhere[0], '1', "docs/python.md", &topics);
        world.rules = json!([rule("Rule number 0 holds."), rule("Rule number 299 holds.")]);
        world.searches = json!([]);
        world.judgement = json!([]);
    })
    .await;
    add(&panel, ADDRESS).await;
    assert_eq!(panel.read().await, "done");
    for topic in 0..300 {
        let heading = format!("## Topic {topic}\n");
        assert_eq!(panel.times_read(&heading), 1, "{heading}");
    }
    assert_eq!(panel.state("Rule: Rule number 0 holds.").await, "open");
    assert_eq!(panel.state("Rule: Rule number 299 holds.").await, "open");

    panel.world().rule_prompts.clear();
    assert_eq!(panel.read().await, "done");
    assert_eq!(panel.times_read("## Topic"), 0);

    // Of a newer version, only the part with something new is read.
    let changed = topics.replace("Rule number 299 holds.", "Rule number 299 is gone.");
    publish(
        &mut panel.world().elsewhere[0],
        '2',
        "docs/python.md",
        &changed,
    );
    press(&panel, "look", &[]).await;
    press(&panel, "take", &[("commit", &commit('2'))]).await;
    assert_eq!(panel.reading_ends(9).await, "done");
    assert_eq!(panel.times_read("Rule number 299 is gone."), 1);
    assert_eq!(panel.times_read("## Topic"), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_guide_that_is_gone_keeps_its_rules_until_it_is_removed(pool: PgPool) {
    let panel = start(pool, |_| {}).await;
    add(&panel, ADDRESS).await;
    panel.read().await;
    panel.answer(CLOSE, "use").await;
    panel.answer(SERVICE, "use").await;

    let gone = std::mem::take(&mut panel.world().elsewhere);
    assert_eq!(panel.read().await, "done");
    assert!(panel.review("one").await.contains(CLOSE));
    assert!(!guide_page(&panel).await.contains("cannot read"));
    let (status, html) = press(&panel, "look", &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("cannot read this repository"), "{html}");
    assert_eq!(panel.state(CLOSE).await, "in_use");

    // Its name can belong to somebody else later.
    panel.world().elsewhere = gone;
    panel.world().elsewhere[0].id = 99;
    let (_, html) = press(&panel, "look", &[]).await;
    assert!(
        html.contains("Another repository has that name now"),
        "{html}"
    );
    panel.world().elsewhere[0].id = 70;

    let id = guide_id(&panel).await;
    let ask = format!("/agent-setup/knowledge/guides/{id}/delete?repo=9");
    assert!(panel.get(&ask).await.1.contains("Remove python.md?"));
    assert_eq!(press(&panel, "delete", &[]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(count(&panel).await, 0);
    let prompt = panel.review("two").await;
    assert!(
        prompt.contains(SERVICE) && !prompt.contains(CLOSE),
        "{prompt}"
    );
    let left = "SELECT count(*) FROM rules WHERE claim ->> 'path' LIKE 'other/%'";
    assert_eq!(number(&panel.site.pool, left).await, 0);

    // Added again, it is asked about again.
    add(&panel, ADDRESS).await;
    assert_eq!(panel.read().await, "done");
    assert_eq!(panel.state(CLOSE).await, "open");
}

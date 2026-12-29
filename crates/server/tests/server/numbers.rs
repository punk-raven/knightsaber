//! What became of the findings of each rule, from the review to the suggestion to stop using it.

use axum::http::StatusCode;
use knightsaber_server::{AnswersMode, MIGRATIONS, Mode, SettingsStore};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, sign_in};
use crate::fake::{Fake, file, findings};
use crate::faults::{Site, wait_until};
use crate::knowledge::{Panel, RULES, SERVICE, number, write};
use crate::providers::encoded;
use crate::support::{WEBHOOK_SECRET, signed, triage};

const KNOWLEDGE: &str = "/agent-setup/knowledge";
const CLEAN_UP: &str = "/agent-setup/knowledge?repo=9&show=clean_up";
const PACKED: &str = "go/shared-slice-or-map";
const OWN: &str = "Two people sign a refund.";
/// One file for each kind of rule: an own one, one from a file and one of a pack.
const FILES: [(&str, &str); 3] = [
    ("src/a.go", "refund(all)"),
    ("src/b.go", "db.get(all)"),
    ("src/c.go", "s.items = all"),
];

/// A server with one review, in which a rule of each kind has one finding.
struct Stage {
    panel: Panel,
    /// The pages of the rules, in the order of [`FILES`].
    pages: [String; 3],
}

impl Stage {
    async fn set(pool: PgPool) -> Self {
        let panel = Panel::start(pool).await;
        let store = SettingsStore::new(panel.site.pool.clone());
        let mut settings = store.load().await.unwrap();
        settings.answers = AnswersMode::Live;
        store.save(&settings).await.unwrap();
        assert_eq!(panel.read().await, "done");
        panel.answer(SERVICE, "use").await;
        let own = format!(
            "seen=&kind=rule&name=Refunds&text={}&repos=&folders=",
            encoded(OWN)
        );
        panel.post("new", &own).await;
        let own = number(&panel.site.pool, "SELECT id FROM own_knowledge").await;
        let pages = [
            format!("{KNOWLEDGE}/own/{own}?repo=9"),
            format!("{KNOWLEDGE}/rules/{}?repo=9", panel.rule_id(SERVICE).await),
            format!("{KNOWLEDGE}/packs/{PACKED}?repo=9"),
        ];
        {
            let mut world = panel.world();
            world.people.insert("dana".into(), "write".into());
            world.findings = findings(&FILES[..2]);
            world.guide_findings = findings(&FILES[2..]);
            // The own rule comes first, then the one from the file, then those of the pack.
            world.rule_breaks = json!([
                {"finding": 1, "rule": 1}, {"finding": 2, "rule": 2},
            ]);
            world.guide_breaks = json!([{"finding": 1, "rule": 3}]);
            world.triage = triage(&["comment"; 3]);
        }
        let stage = Self { panel, pages };
        stage.push("one", &FILES).await;
        stage
    }

    async fn push(&self, head: &str, files: &[(&str, &str)]) {
        let files = files.iter().map(|(name, line)| file(name, line));
        self.panel.world().open(7, head, files.collect());
        self.panel.site.push(head).await;
        assert_eq!(self.panel.site.outcome(head).await, "posted");
    }

    /// Copies the first review into other pull requests, where every finding has this mark.
    async fn repeat(&self, pulls: std::ops::Range<i32>, mark: Option<&str>) {
        sqlx::query(
            "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref,
                                  status, finished_at, findings)
             SELECT installation_id, repo_id, repo, pull, 'aaa', 'main', 'posted', now(),
                    (SELECT jsonb_agg(item || jsonb_build_object('mark', $3::text))
                     FROM jsonb_array_elements(findings) AS item)
             FROM reviews, generate_series($1, $2 - 1) AS pull WHERE head_sha = 'one'",
        )
        .bind(pulls.start)
        .bind(pulls.end)
        .bind(mark)
        .execute(&self.panel.site.pool)
        .await
        .unwrap();
    }

    async fn page(&self, url: &str) -> String {
        let (status, html) = self.panel.get(url).await;
        assert_eq!(status, StatusCode::OK, "{url}");
        html
    }

    /// Checks the three numbers on the page of each rule.
    async fn assert_numbers(&self, expected: [[i64; 3]; 3]) {
        for (page, [fired, fixed, rejected]) in self.pages.iter().zip(expected) {
            let html = self.page(page).await;
            for part in [
                format!("<b>{fired} fired</b>"),
                format!("<b>{fixed} fixed</b>"),
                format!("<b>{rejected} rejected</b>"),
            ] {
                assert!(html.contains(&part), "{part} is missing at {page}: {html}");
            }
        }
    }

    /// Which of the three rules are suggested to be stopped, on the list and on their pages.
    async fn suggested(&self) -> [bool; 3] {
        let list = self.page(CLEAN_UP).await;
        let names = ["Refunds", SERVICE, "Copy a slice or map"];
        let mut suggested = [false; 3];
        for (at, page) in self.pages.iter().enumerate() {
            suggested[at] = self.page(page).await.contains("Keep this rule");
            let is_listed = list
                .split("Mostly rejected</h2>")
                .nth(1)
                .is_some_and(|group| group.contains(names[at]));
            assert_eq!(is_listed, suggested[at], "{page}: {list}");
        }
        suggested
    }

    /// Presses "Keep this rule" on the page of a rule.
    async fn keep(&self, page: &str) {
        let html = self.page(page).await;
        let button = html.split("name=\"rule\"").nth(1).unwrap();
        let key = button.split("value=\"").nth(1).unwrap();
        let key = key.split('"').next().unwrap();
        let body = format!("rule={}&back={}", encoded(key), encoded(page));
        let back = self.panel.post("keep", &body).await;
        assert!(back.starts_with(page.split('?').next().unwrap()), "{back}");
        assert!(self.page(&back).await.contains("Kept."));
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn every_kind_of_rule_counts_what_became_of_its_findings(pool: PgPool) {
    let stage = Stage::set(pool).await;
    let site = &stage.panel.site;
    stage.assert_numbers([[1, 0, 0]; 3]).await;
    let list = stage.panel.page().await;
    let short = "1 fired, 0 fixed, 0 rejected";
    assert_eq!(list.matches(short).count(), 2, "own and file: {list}");
    let pack = stage.page(&format!("{KNOWLEDGE}/packs/go")).await;
    assert_eq!(pack.matches(short).count(), 3, "with the list: {pack}");

    // Another push leaves the code alone, so all are listed again, and the finder repeats them.
    let mut files = FILES.to_vec();
    files.push(("src/d.go", "fine()"));
    stage.push("two", &files).await;
    stage.assert_numbers([[1, 0, 0]; 3]).await;

    // Somebody rejects two of them, in the panel and in a reply.
    let (review, claim, findings): (i64, i32, Value) =
        sqlx::query_as("SELECT id, claim, findings FROM reviews WHERE head_sha = 'one'")
            .fetch_one(&site.pool)
            .await
            .unwrap();
    let mut listed = findings.as_array().unwrap().iter();
    let position = listed.position(|own| own["path"] == FILES[0].0).unwrap();
    let url = format!("/marks?review={review}&tab=findings&item=findings-{position}");
    let body =
        format!("review={review}&claim={claim}&list=findings&position={position}&mark=wrong");
    let marked = form(&url, &stage.panel.cookie, "same-origin", &body);
    let marked = site.router.clone().oneshot(marked).await.unwrap();
    assert_eq!(marked.status(), StatusCode::SEE_OTHER);
    let reply = {
        let mut world = site.fake.world();
        let mut comments = world.inline.iter();
        let about = comments.position(|own| own["path"] == FILES[1].0).unwrap();
        let first = i64::try_from(about).unwrap() + 1;
        world.reply(7, first, "dana", "won't fix");
        world.replies.last().unwrap().clone()
    };
    let event = json!({
        "action": "created", "installation": {"id": 5},
        "repository": {"id": 9, "full_name": "acme/web"},
        "pull_request": {"number": 7}, "comment": reply,
    });
    let event = event.to_string().into();
    let event = signed("pull_request_review_comment", event, WEBHOOK_SECRET);
    let heard = site.router.clone().oneshot(event).await.unwrap();
    assert!(heard.status().is_success());
    wait_until(async || {
        sqlx::query("UPDATE answers SET available_at = now() WHERE leased_until IS NULL")
            .execute(&site.pool)
            .await
            .unwrap();
        number(&site.pool, "SELECT count(*) FROM finding_decisions").await == 1
    })
    .await;
    stage
        .assert_numbers([[1, 0, 1], [1, 0, 1], [1, 0, 0]])
        .await;

    // The next push changes all three. What was rejected does not become fixed.
    site.fake.world().findings = json!([]);
    let changed = FILES.map(|(name, _)| (name, "other()"));
    stage.push("three", &changed).await;
    stage
        .assert_numbers([[1, 0, 1], [1, 0, 1], [1, 1, 0]])
        .await;
    assert_eq!(stage.suggested().await, [false; 3]);

    // A new reading and other words around it do not change which rule it is.
    let moved = RULES.replace("# Rules\n\n", "# Rules\n\n- Use tabs.\n");
    write(&mut stage.panel.world(), "main", &[("AGENTS.md", &moved)]);
    assert_eq!(stage.panel.read().await, "done");
    stage
        .assert_numbers([[1, 0, 1], [1, 0, 1], [1, 1, 0]])
        .await;

    // Once the reviews are deleted, there is nothing left to count.
    sqlx::query("DELETE FROM reviews")
        .execute(&site.pool)
        .await
        .unwrap();
    stage.assert_numbers([[0, 0, 0]; 3]).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_mostly_rejected_rule_is_suggested_until_somebody_keeps_or_stops_it(pool: PgPool) {
    let stage = Stage::set(pool).await;
    let pool = &stage.panel.site.pool;
    let filters = async || stage.panel.page().await.contains("Clean up");
    stage.repeat(100..104, Some("wrong")).await;
    assert_eq!(stage.suggested().await, [false; 3], "four are too few");
    assert!(!filters().await);
    stage.repeat(104..105, Some("trivial")).await;
    stage.assert_numbers([[6, 0, 5]; 3]).await;
    assert_eq!(stage.suggested().await, [true; 3]);
    let list = stage.page(CLEAN_UP).await;
    assert!(list.contains("Clean up 3"), "{list}");
    let said = "People rejected 5 findings, 4 as wrong and 1 as not worth a fix, and 0 were fixed.";
    assert!(stage.page(&stage.pages[0]).await.contains(said));
    // Nothing is paused by itself.
    let used = "SELECT (SELECT count(*) FROM own_knowledge WHERE is_on)
                     + (SELECT count(*) FROM rules WHERE decision = 'in_use')";
    assert_eq!(number(pool, used).await, 2);

    // Two that were fixed are too many for "mostly".
    sqlx::query(
        "INSERT INTO finding_decisions (repo_id, number, fingerprint, kind, decided_by, finding)
         SELECT 9, 100 + own, item ->> 'fingerprint', 'fixed', 'dana', item
         FROM reviews, jsonb_array_elements(findings) AS item, generate_series(10, 11) AS own
         WHERE head_sha = 'one'",
    )
    .execute(pool)
    .await
    .unwrap();
    stage.repeat(110..112, None).await;
    stage.assert_numbers([[8, 2, 5]; 3]).await;
    assert_eq!(stage.suggested().await, [false; 3]);
    sqlx::query("DELETE FROM reviews WHERE number IN (110, 111)")
        .execute(pool)
        .await
        .unwrap();

    for page in &stage.pages {
        stage.keep(page).await;
    }
    assert_eq!(stage.suggested().await, [false; 3]);
    stage.assert_numbers([[6, 0, 5]; 3]).await;
    stage.repeat(120..124, Some("wrong")).await;
    assert_eq!(stage.suggested().await, [false; 3], "only four more");
    stage.repeat(124..125, Some("wrong")).await;
    assert_eq!(stage.suggested().await, [true; 3]);

    // All three can be stopped with what their pages have.
    let own = number(pool, "SELECT id FROM own_knowledge").await;
    stage
        .panel
        .post(&format!("own/{own}/switch"), "switch=off")
        .await;
    stage.panel.answer(SERVICE, "drop").await;
    stage
        .panel
        .post(&format!("packs/{PACKED}/switch"), "switch=off")
        .await;
    assert_eq!(stage.suggested().await, [false; 3]);
    stage.assert_numbers([[11, 0, 10]; 3]).await;

    // Whoever switches one on again has decided to keep it.
    stage
        .panel
        .post(&format!("own/{own}/switch"), "switch=on")
        .await;
    stage
        .panel
        .post(&format!("packs/{PACKED}/switch"), "switch=on")
        .await;
    assert_eq!(stage.suggested().await, [false; 3]);

    // Other words make another rule.
    let html = stage.page(&stage.pages[0]).await;
    let seen = html.split("name=\"seen\" value=\"").nth(1).unwrap();
    let seen = seen.split('"').next().unwrap();
    let text = encoded("Three people sign a refund.");
    let body = format!("seen={seen}&kind=rule&name=Refunds&text={text}&repos=&folders=");
    stage.panel.post(&format!("own/{own}"), &body).await;
    stage
        .assert_numbers([[0, 0, 0], [11, 0, 10], [11, 0, 10]])
        .await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn all_repositories_together_say_where_a_rule_from_a_file_is_mostly_rejected(pool: PgPool) {
    let stage = Stage::set(pool).await;
    sqlx::query(
        "INSERT INTO sweeps (repo_id, installation_id, swept_until, repo)
         VALUES (10, 5, now(), 'acme/shop')",
    )
    .execute(&stage.panel.site.pool)
    .await
    .unwrap();
    stage.repeat(100..105, Some("wrong")).await;
    let list = stage.page(&format!("{KNOWLEDGE}?show=clean_up")).await;
    for part in ["1 rule is mostly rejected", "acme/web", "Clean up 3"] {
        assert!(list.contains(part), "{part} is missing in {list}");
    }
    let other = stage
        .page(&format!("{KNOWLEDGE}?repo=10&show=clean_up"))
        .await;
    assert!(other.contains("Clean up 2"), "{other}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn one_rule_of_a_pack_can_be_off_while_the_others_go_on(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let request = async |head: &str| {
        panel.guides();
        let line = format!("s.items = {head}");
        panel.world().open(7, head, vec![file("src/c.go", &line)]);
        panel.site.push(head).await;
        assert_eq!(panel.site.outcome(head).await, "posted");
        panel.guides()
    };
    let (text, other) = ("Copy a slice or map before", "Close files, response bodies");
    let page = format!("{KNOWLEDGE}/packs/{PACKED}");
    let (_, html) = panel.get(&page).await;
    assert!(html.contains("Stop using"));
    panel.post("packs/go/switch", "switch=off").await;
    let (_, html) = panel.get(&page).await;
    assert!(html.contains("Its rule pack is off") && !html.contains("Stop using"));

    panel.post("packs/go/switch", "switch=on").await;
    let before = request("aaa").await;
    assert!(before.contains(text) && before.contains(other), "{before}");
    let action = format!("packs/{PACKED}/switch");
    let back = panel
        .post(&action, &format!("switch=off&back={page}"))
        .await;
    assert!(back.starts_with(&page), "{back}");
    let off = request("bbb").await;
    assert!(!off.contains(text) && off.contains(other), "{off}");
    assert!(panel.get(&page).await.1.contains("Use again"));
    let (_, pack) = panel.get(&format!("{KNOWLEDGE}/packs/go")).await;
    assert!(pack.contains("You switched this rule off."), "{pack}");
    assert!(pack.contains("Rule pack · 15 rules, 1 off"), "{pack}");
    panel.post(&action, "switch=on").await;
    assert_eq!(request("ccc").await.replace("ccc", "aaa"), before);

    let send = async |action: &str, body: &str, site: &str| {
        let url = format!("{KNOWLEDGE}/{action}");
        let request = form(&url, &panel.cookie, site, body);
        let response = panel.site.router.clone().oneshot(request).await.unwrap();
        response.status()
    };
    for (action, body) in [
        ("packs/go/made-up/switch", "switch=off"),
        ("keep", "rule=made-up"),
    ] {
        let status = send(action, body, "same-origin").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
        let status = send(action, body, "cross-site").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action}");
    }
}

/// Nobody can tell which rule an old finding is about, so it is not counted.
#[sqlx::test(migrations = false)]
async fn a_server_with_old_findings_is_upgraded_and_counts_only_new_ones(pool: PgPool) {
    MIGRATIONS.run_to(24, &pool).await.unwrap();
    sqlx::query(
        "INSERT INTO own_knowledge (repos, kind, title, text, patterns)
         VALUES ('[]', 'rule', 'Refunds', $1, '{}')",
    )
    .bind(OWN)
    .execute(&pool)
    .await
    .unwrap();
    let old = json!([{
        "fingerprint": "f1", "kind": "bug", "uncertain": false, "path": "a.go", "start_line": 1,
        "end_line": 1, "severity": "must_fix", "category": "functional_correctness",
        "title": "Old finding", "explanation": "It fails.", "mark": "wrong",
        "rule": {"text": OWN, "source": "Refunds", "is_own": true},
        "example": "", "carried": false, "calls": {}, "advisories": [],
    }]);
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              finished_at, findings)
         SELECT 5, 9, 'acme/web', pull, 'old', 'main', 'posted', now(), $1
         FROM generate_series(100, 119) AS pull",
    )
    .bind(&old)
    .execute(&pool)
    .await
    .unwrap();
    MIGRATIONS.run(&pool).await.unwrap();

    let fake = Fake::start().await;
    {
        let mut world = fake.world();
        world.findings = findings(&FILES[..1]);
        world.rule_breaks = json!([{"finding": 1, "rule": 1}]);
        world.open(7, "new", vec![file(FILES[0].0, FILES[0].1)]);
    }
    let site = Site::start_around(fake, pool, Mode::Live, |_| {}).await;
    let cookie = sign_in(&site.router).await;
    let panel = Panel { site, cookie };
    let page = async || panel.get(&format!("{KNOWLEDGE}/own/1")).await.1;
    let html = page().await;
    assert!(html.contains("<b>0 fired</b>"), "{html}");
    assert!(!html.contains("Mostly rejected"), "{html}");
    panel.site.push("new").await;
    assert_eq!(panel.site.outcome("new").await, "posted");
    let html = page().await;
    assert!(html.contains("<b>1 fired</b>"), "{html}");
    assert!(html.contains("<b>0 rejected</b>"), "{html}");
}

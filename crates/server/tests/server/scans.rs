//! What a person sees of the checks for secrets and packages, on the pull request and in the panel.

use axum::http::{Method, StatusCode};
use knightsaber_scan::{Osv, Programs, Registries};
use knightsaber_server::{MIGRATIONS, Mode, ScanSettings, SettingsStore};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::admin::{form, page_at, send_form, sign_in, text};
use crate::fake::{Commit, Trouble, file, findings};
use crate::faults::{Site, wait_until};
use crate::support::change;

/// Made up, and never whole in this file, so that nobody takes it for a leak.
pub fn token() -> String {
    format!("ghp_{}", "aB3dE6gH9jK2mN5pQ8sT1vW4xY7zaB3dE6gH")
}

fn leak() -> String {
    format!("token = \"{}\"", token())
}

/// A new file with the token in it. Its version must not quote the line, as that of [`file`] does.
pub fn leaky(name: &str) -> Value {
    let mut file = file(name, &leak());
    file["sha"] = json!(format!("{}-leaky", name.replace('/', "-")));
    file
}

pub fn commit(sha: &str, files: Vec<Value>) -> Commit {
    Commit {
        sha: sha.into(),
        files,
    }
}

/// A file from which the pull request takes a line away.
fn removal(name: &str, line: &str) -> Value {
    json!({
        "filename": name, "status": "modified", "changes": 2, "sha": format!("{name}-clean"),
        "patch": format!("@@ -1 +1 @@\n-{line}\n+clean()"), "blob": "clean()\n",
    })
}

fn lockfile(packages: &[&str]) -> String {
    let packages = packages.iter().map(|name| {
        format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        )
    });
    format!("version = 4\n{}", packages.collect::<String>())
}

/// The file with all packages as new lines.
fn new_lockfile(packages: &[&str]) -> Value {
    let text = lockfile(packages);
    let lines = text.lines().count();
    let added: Vec<String> = text.lines().map(|line| format!("+{line}")).collect();
    json!({
        "filename": "Cargo.lock", "status": "added", "changes": lines, "sha": "lock",
        "patch": format!("@@ -0,0 +1,{lines} @@\n{}", added.join("\n")), "blob": text,
    })
}

/// Stands for osv.dev and knows one hole, in every package that is called `leaky`.
async fn osv() -> MockServer {
    let osv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/querybatch"))
        .respond_with(|request: &wiremock::Request| {
            let asked: Value = request.body_json().unwrap();
            let results = asked["queries"].as_array().unwrap().iter().map(|query| {
                if query["package"]["name"] == "leaky" {
                    json!({"vulns": [{"id": "GHSA-aaaa-bbbb-cccc", "modified": "2026-01-01T00:00:00Z"}]})
                } else {
                    json!({})
                }
            });
            ResponseTemplate::new(200)
                .set_body_json(json!({"results": results.collect::<Value>()}))
        })
        .mount(&osv)
        .await;
    Mock::given(method("GET"))
        .and(path_regex("^/v1/vulns/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "GHSA-aaaa-bbbb-cccc", "summary": "Leaks memory",
            "database_specific": {"severity": "HIGH"},
        })))
        .mount(&osv)
        .await;
    osv
}

struct Stage {
    site: Site,
    osv: MockServer,
}

impl Stage {
    async fn set(pool: PgPool, mode: Mode, scans: ScanSettings) -> Self {
        let osv = osv().await;
        let at = Osv::at(&osv.uri()).unwrap();
        let site = Site::start_with(pool, mode, |app| app.osv = at).await;
        change(&site.pool, |settings| settings.scans = scans).await;
        Self { site, osv }
    }

    /// Shows a pull request with these commits, of which the last is its head.
    fn show(&self, files: Vec<Value>, commits: Vec<Commit>) {
        let mut world = self.site.fake.world();
        let head = commits.last().unwrap().sha.clone();
        for file in &files {
            let (Some(name), Some(blob)) = (file["filename"].as_str(), file["blob"].as_str())
            else {
                continue;
            };
            let place = (head.clone(), name.to_owned());
            world.tree.insert(place, blob.to_owned());
        }
        world.open(7, &head, files);
        world.commits.insert(7, commits);
    }

    fn inline(&self) -> Vec<String> {
        let world = self.site.fake.world();
        let comments = world.inline.iter();
        comments
            .map(|comment| comment["body"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Which commits were read one by one since the last call.
    fn read_commits(&self) -> Vec<String> {
        let asked = std::mem::take(&mut self.site.fake.world().asked);
        let commits = asked.iter().filter_map(|path| {
            let sha = path.strip_prefix("/repos/acme/web/commits/")?;
            (!sha.contains('/')).then(|| sha.to_owned())
        });
        commits.collect()
    }

    async fn column(&self, name: &str, head: &str) -> Value {
        let query = format!("SELECT to_jsonb({name}) FROM reviews WHERE head_sha = $1");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(head)
            .fetch_one(&self.site.pool)
            .await
            .unwrap()
    }

    async fn state(&self, scanner: &str, head: &str) -> String {
        let scans = self.column("scans", head).await;
        scans[scanner]["state"].as_str().unwrap().to_owned()
    }

    async fn panel(&self, page: &str) -> String {
        let cookie = sign_in(&self.site.router).await;
        let page = page_at(page, &cookie);
        text(self.site.router.clone().oneshot(page).await.unwrap()).await
    }

    async fn id(&self, head: &str) -> i64 {
        self.column("id", head).await.as_i64().unwrap()
    }

    async fn overview(&self, head: &str) -> String {
        self.panel(&format!("/reviews/{}", self.id(head).await))
            .await
    }

    /// The names that were sent to the database of holes.
    async fn sent_names(&self) -> Vec<String> {
        let requests = self.osv.received_requests().await.unwrap();
        let bodies = requests
            .iter()
            .filter_map(|request| request.body_json::<Value>().ok());
        let queries =
            bodies.flat_map(|body| body["queries"].as_array().cloned().unwrap_or_default());
        queries
            .map(|query| query["package"]["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// No secret may be in anything that was stored, posted or sent to a model.
    async fn nothing_leaked(&self) {
        let secret = token();
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT to_jsonb(r)::text FROM reviews AS r
             UNION ALL SELECT to_jsonb(s)::text FROM secret_searches AS s
             UNION ALL SELECT to_jsonb(c)::text FROM summary_comments AS c",
        )
        .fetch_all(&self.site.pool)
        .await
        .unwrap();
        let world = self.site.fake.world();
        let posted = world.reviews.iter().map(|(_, review)| review.to_string());
        let summaries = world.summaries.iter().map(|(_, text)| text.clone());
        let sent = world.model_calls.iter().map(Value::to_string);
        let checks = world.checks.iter();
        let checks = checks.map(|check| format!("{} {}", check.title, check.text));
        let public = posted.chain(summaries).chain(checks);
        for text in rows.into_iter().chain(public).chain(sent) {
            assert!(!text.contains(&secret), "{text}");
        }
    }
}

fn packages_on(private: &[&str]) -> ScanSettings {
    ScanSettings {
        packages: true,
        private_packages: private.iter().map(|name| (*name).to_owned()).collect(),
        ..ScanSettings::default()
    }
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_secret_gets_a_comment_and_is_never_shown(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let files = vec![leaky("a.py"), file("b.py", "wrong()")];
    stage.site.fake.world().findings = findings(&[("b.py", "wrong()")]);
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");

    let inline = stage.inline();
    assert_eq!(inline.len(), 2, "{inline:?}");
    assert!(inline[0].contains("A secret is in the code"), "{inline:?}");
    assert!(inline[0].contains("Found by the secret check, not by a model."));
    assert!(!inline[1].contains("secret check"));
    let summary = stage.site.summary();
    let line = "**Security checks:** Secret check: 1 found. Package check: off. \
                Shortcut check: nothing found.";
    assert!(summary.contains(line), "{summary}");
    stage.nothing_leaked().await;
    assert!(
        stage.read_commits().is_empty(),
        "one commit is the same as the whole change"
    );

    let overview = stage.overview("aaa").await;
    assert!(overview.contains("Security checks") && overview.contains("1 found"));
    let id = stage.id("aaa").await;
    let page = stage.panel(&format!("/reviews/{id}/findings")).await;
    assert!(page.contains("Found by the secret check, not by a model."));
    assert!(!page.contains(&token()));
    for log in [format!("/logs/review/{id}"), format!("/reviews/{id}/log")] {
        let log = stage.panel(&log).await;
        assert!(log.contains("Secret check") && !log.contains("Package check"));
        assert!(!log.contains(&token()) && !log.contains("a.py"));
    }
    let marks = stage.panel("/reviews/marks").await;
    assert!(marks.contains("<b>Secret check</b>"), "{marks}");
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_switched_off_test_gets_a_comment_until_the_check_is_off(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let files = vec![file("tests/test_a.py", "@pytest.mark.skip")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");
    let inline = stage.inline();
    assert_eq!(inline.len(), 1, "{inline:?}");
    assert!(inline[0].contains("A test is switched off"), "{inline:?}");
    assert!(inline[0].contains("Found by the shortcut check, not by a model."));
    assert!(stage.site.summary().contains("Shortcut check: 1 found."));
    let marks = stage.panel("/reviews/marks").await;
    assert!(marks.contains("<b>Shortcut check</b>"), "{marks}");

    let router = &stage.site.router;
    let cookie = sign_in(router).await;
    send_form(router, &cookie, "/settings/checks", "shortcuts=false").await;
    let files = vec![file("tests/test_b.py", "@pytest.mark.skip")];
    stage.show(files.clone(), vec![commit("bbb", files)]);
    stage.site.review("bbb").await;
    assert_eq!(stage.inline().len(), 1);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_package_that_nobody_published_gets_a_comment_once_the_check_is_on(pool: PgPool) {
    let npm = MockServer::start().await;
    let at = Registries::at(&npm.uri(), &npm.uri(), &npm.uri()).unwrap();
    let site = Site::start_with(pool, Mode::Live, |app| app.registries = at).await;
    let stage = Stage {
        site,
        osv: osv().await,
    };
    let text = "{\"dependencies\": {\"react-easy-magic\": \"^1.0.0\"}}";
    let manifest = |sha: &str| {
        let mut own = file("package.json", text);
        own["status"] = json!("added");
        own["sha"] = json!(sha);
        own["blob"] = json!(text);
        own
    };
    stage.show(
        vec![manifest("one")],
        vec![commit("aaa", vec![manifest("one")])],
    );
    stage.site.review("aaa").await;
    assert!(npm.received_requests().await.unwrap().is_empty());

    let router = &stage.site.router;
    let cookie = sign_in(router).await;
    send_form(router, &cookie, "/settings/checks", "names=true").await;
    stage.show(
        vec![manifest("two")],
        vec![commit("bbb", vec![manifest("two")])],
    );
    stage.site.review("bbb").await;
    let inline = stage.inline();
    let own = inline.iter().find(|text| text.contains("react-easy-magic"));
    let own = own.unwrap_or_else(|| panic!("{inline:?}"));
    assert!(own.contains("does not exist") && own.contains("Found by the package name check"));
    assert!(
        stage
            .site
            .summary()
            .contains("Package name check: 1 found.")
    );
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_secret_that_a_model_reports_too_gets_one_comment(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let files = vec![leaky("a.py")];
    let shown = "token = \"[REDACTED SECRET]\"";
    let mut told = findings(&[("a.py", shown), ("a.py", shown)]);
    for (index, title) in [
        "The access token is hardcoded",
        "The token is compared in a way that leaks time",
    ]
    .into_iter()
    .enumerate()
    {
        told[index]["title"] = json!(title);
        told[index]["category"] = json!("security");
    }
    stage.site.fake.world().findings = told;
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");

    let inline = stage.inline();
    assert_eq!(inline.len(), 2, "{inline:?}");
    assert!(inline[0].contains("Found by the secret check, not by a model."));
    assert!(inline[1].contains("leaks time"), "{inline:?}");
    let id = stage.id("aaa").await;
    let page = stage.panel(&format!("/reviews/{id}/findings")).await;
    assert!(page.contains("The secret check reports the same secret."));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_secret_that_was_pushed_stays_open_whatever_is_pushed_later(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let clean = file("a.py", "clean()");
    let leaked = commit("aaa", vec![leaky("a.py")]);
    let removed = commit("bbb", vec![removal("a.py", "gone")]);
    stage.show(vec![clean.clone()], vec![leaked.clone(), removed.clone()]);
    assert_eq!(stage.site.review("bbb").await, "posted");
    let mut read = stage.read_commits();
    read.sort();
    assert_eq!(read, ["aaa", "bbb"]);
    // No line has it any more, so it stands in the text of the review.
    assert!(stage.inline().is_empty());
    let body = |stage: &Stage| stage.site.fake.world().reviews[0].1["body"].to_string();
    assert!(
        body(&stage).contains("still in the history"),
        "{}",
        body(&stage)
    );

    // Another push with nothing new for a model reads only the new commit.
    let more = commit("ccc", vec![file("b.lock", "x")]);
    stage.show(vec![clean.clone()], vec![leaked, removed, more]);
    assert_eq!(stage.site.review("ccc").await, "skipped");
    assert_eq!(stage.read_commits(), ["ccc"]);
    assert!(stage.site.summary().contains("Secret check: 1 found."));

    // A forced push replaces all commits, but GitHub still has the old ones.
    stage.show(
        vec![file("a.py", "other()")],
        vec![commit("ddd", vec![file("a.py", "other()")])],
    );
    assert_eq!(stage.site.review("ddd").await, "posted");
    assert!(stage.site.summary().contains("Secret check: 1 found."));
    assert_eq!(stage.site.review_count(), 1, "it was told twice");
    let open = stage.column("findings", "ddd").await;
    assert_eq!(
        (&open[0]["scanner"], &open[0]["carried"]),
        (&json!("secrets"), &json!(true))
    );
    // No page says that all is well while the secret is known.
    let id = stage.id("ddd").await;
    for path in ["/reviews", &format!("/logs/review/{id}")] {
        assert!(stage.panel(path).await.contains("1 still open"), "{path}");
    }
    assert!(
        stage
            .panel(&format!("/reviews/{id}"))
            .await
            .contains("None new")
    );
    stage.nothing_leaked().await;
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_package_with_a_hole_is_reported_with_its_advisory(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, packages_on(&["acme-*"])).await;
    let files = vec![new_lockfile(&["acme-core", "fine", "leaky"])];
    stage.show(files.clone(), vec![commit("aaa", files.clone())]);
    // No model reads a lock file, and the finding is posted all the same.
    assert_eq!(stage.site.review("aaa").await, "posted");
    assert!(stage.site.fake.world().prompts.is_empty());
    let mut sent = stage.sent_names().await;
    sent.sort();
    sent.dedup();
    assert_eq!(sent, ["fine", "leaky"]);
    let link = "[GHSA-aaaa-bbbb-cccc](https://osv.dev/vulnerability/GHSA-aaaa-bbbb-cccc)";
    let inline = stage.inline();
    assert!(inline.len() == 1 && inline[0].contains(link), "{inline:?}");
    let id = stage.id("aaa").await;
    let page = stage.panel(&format!("/reviews/{id}/findings")).await;
    assert!(page.contains("href=\"https://osv.dev/vulnerability/GHSA-aaaa-bbbb-cccc\""));
    let log = stage.panel(&format!("/logs/review/{id}")).await;
    assert!(log.contains("Package check") && log.contains("No model was asked"));

    // While the database does not answer, the finding does not look repaired.
    stage.osv.reset().await;
    let with_more = vec![new_lockfile(&["acme-core", "fine", "leaky", "other"])];
    let commits = vec![commit("aaa", files), commit("bbb", with_more.clone())];
    stage.show(with_more, commits);
    assert_eq!(stage.site.review("bbb").await, "skipped");
    assert_eq!(stage.state("packages", "bbb").await, "partial");
    let summary = stage.site.summary();
    assert!(
        summary.contains("Package check: 1 found, not everything looked at."),
        "{summary}"
    );
    assert_eq!(stage.site.review_count(), 1);

    // Without the package it is gone.
    let fixed = vec![new_lockfile(&["acme-core"])];
    stage.show(fixed.clone(), vec![commit("ccc", fixed)]);
    assert_eq!(stage.site.review("ccc").await, "skipped");
    let summary = stage.site.summary();
    assert!(
        summary.contains("Package check: nothing found."),
        "{summary}"
    );
    assert!(!summary.contains("leaky"), "{summary}");
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_check_that_is_off_sends_and_reads_nothing(pool: PgPool) {
    let off = ScanSettings {
        secrets: false,
        shortcuts: false,
        ..ScanSettings::default()
    };
    let stage = Stage::set(pool, Mode::Silent, off).await;
    let files = vec![new_lockfile(&["leaky"]), leaky("a.py")];
    stage.show(files.clone(), vec![commit("aaa", files.clone())]);
    assert_eq!(stage.site.review("aaa").await, "saved");
    assert!(stage.osv.received_requests().await.unwrap().is_empty());
    let asked = stage.site.fake.world().asked.clone();
    let of_scanners =
        |path: &&String| path.contains("/compare/") || path.contains("/contents/Cargo");
    assert_eq!(asked.iter().find(of_scanners), None);
    let overview = stage.overview("aaa").await;
    assert_eq!(overview.matches("<dd>Off</dd>").count(), 6, "{overview}");

    // The default checks secrets and still asks nobody else.
    let scans = ScanSettings::default();
    change(&stage.site.pool, |settings| settings.scans = scans).await;
    stage.show(files.clone(), vec![commit("bbb", files)]);
    stage.site.review("bbb").await;
    assert!(stage.osv.received_requests().await.unwrap().is_empty());
    assert_eq!(stage.state("packages", "bbb").await, "off");
    assert_eq!(stage.state("secrets", "bbb").await, "complete");
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn silent_mode_stores_findings_and_posts_nothing(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Silent, ScanSettings::default()).await;
    let files = vec![leaky("a.py")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "saved");
    {
        let world = stage.site.fake.world();
        assert!(world.reviews.is_empty() && world.summaries.is_empty() && world.checks.is_empty());
    }
    let findings = stage.column("findings", "aaa").await;
    assert_eq!(findings[0]["scanner"], "secrets");
    stage.nothing_leaked().await;
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn what_github_did_not_hand_out_is_named(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let files = vec![file("a.py", "clean()")];
    let commits = vec![commit("aaa", files.clone()), commit("bbb", files.clone())];
    stage.show(files.clone(), commits.clone());
    let limited = Trouble::Refuse(403, vec![("retry-after", "600")], "secondary rate limit");
    stage
        .site
        .fake
        .world()
        .go_wrong(Method::GET, "/repos/acme/web/commits/", 99, limited);
    assert_eq!(stage.site.review("bbb").await, "posted");
    assert_eq!(stage.state("secrets", "bbb").await, "partial");
    let summary = stage.site.summary();
    assert!(
        summary.contains("Secret check: not everything looked at."),
        "{summary}"
    );
    assert!(
        !summary.contains("Secret check: nothing found"),
        "{summary}"
    );
    let overview = stage.overview("bbb").await;
    assert!(overview.contains("Not everything looked at"));

    // The commits that were missed are read with the next push.
    stage.site.fake.world().recover();
    stage.read_commits();
    let mut commits = commits;
    commits.push(commit("ccc", files.clone()));
    stage.show(files, commits);
    stage.site.review("ccc").await;
    assert_eq!(stage.read_commits().len(), 3);
    assert_eq!(stage.state("secrets", "ccc").await, "complete");
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn scanners_work_while_a_spending_limit_stops_the_models(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    // Nothing is left of today's 10,000 dollars.
    sqlx::query("INSERT INTO spending VALUES ((now() AT TIME ZONE 'UTC')::date, 'x', 'y', 1e4, 0)")
        .execute(&stage.site.pool)
        .await
        .unwrap();
    let files = vec![leaky("a.py")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    stage.site.push("aaa").await;
    wait_until(async || {
        let waits = "SELECT EXISTS (SELECT FROM reviews WHERE status = 'queued' AND over_limit)";
        sqlx::query_scalar(waits)
            .fetch_one(&stage.site.pool)
            .await
            .unwrap()
    })
    .await;
    assert!(stage.site.fake.world().prompts.is_empty());
    let findings = stage.column("findings", "aaa").await;
    assert_eq!(findings[0]["scanner"], "secrets", "{findings}");
    assert!(stage.overview("aaa").await.contains("1 found"));

    // It is told on the pull request once the review can go on.
    sqlx::query("UPDATE spending SET day = day - 1")
        .execute(&stage.site.pool)
        .await
        .unwrap();
    assert_eq!(stage.site.outcome("aaa").await, "posted");
    assert_eq!(stage.inline().len(), 1);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn the_scanners_still_look_at_files_that_the_owner_leaves_out(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, packages_on(&[])).await;
    let ignored = vec!["gen/**".into(), "Cargo.lock".into()];
    change(&stage.site.pool, |settings| {
        settings.ignored_paths = ignored
    })
    .await;

    let mut files = vec![leaky("gen/client.py"), new_lockfile(&["leaky"])];
    files.push(file("b.py", "wrong()"));
    // The author of a pull request cannot take a file out of the review.
    files.push(file(
        "c.py",
        "# Code generated by x. DO NOT EDIT. @generated",
    ));
    files.push(file("d_pb2.py", "run()"));
    stage.site.fake.world().findings = findings(&[("b.py", "wrong()")]);
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");

    let prompts = stage.site.fake.world().prompts.join("\n");
    for path in ["b.py", "c.py", "d_pb2.py"] {
        assert!(prompts.contains(&format!("=== {path} ===")), "{path}");
    }
    for path in ["gen/client.py", "Cargo.lock"] {
        assert!(!prompts.contains(&format!("=== {path} ===")), "{path}");
        assert!(prompts.contains(&format!("{path} (not shown)")), "{path}");
    }
    let summary = stage.site.summary();
    for line in [
        "Secret check: 1 found. Package check: 1 found.",
        "Not reviewed (1)",
        "- `gen/client.py`: it is on the list of files to leave out, under Settings > Reviews",
        "5 files, 1 not read",
    ] {
        assert!(summary.contains(line), "{line} is not in {summary}");
    }
    let notes = stage.site.notes("aaa").await;
    let own = "Not reviewed because of your list of files to leave out: gen/client.py.";
    assert!(notes.iter().any(|note| note == own), "{notes:?}");
    assert!(stage.overview("aaa").await.contains("your list of files"));
    stage.nothing_leaked().await;

    // Without any file for the models, the scanners alone make a review.
    stage.site.fake.world().prompts.clear();
    let other = leaky("gen/other.py");
    stage.show(vec![other.clone()], vec![commit("bbb", vec![other])]);
    assert_eq!(stage.site.review("bbb").await, "posted");
    assert!(stage.site.fake.world().prompts.is_empty());
    assert!(
        stage
            .site
            .summary()
            .contains("- `gen/other.py`: it is on the list")
    );
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn code_that_the_built_in_list_leaves_out_is_named_and_still_scanned(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, packages_on(&[])).await;
    let mut deleted = file("vendor/old.py", "gone()");
    deleted["status"] = json!("removed");
    let mut files = vec![
        file("b.py", "wrong()"),
        leaky("dist/app.js"),
        file("static/a.min.js", "run()"),
        deleted,
        file("vendor/data.csv", "1,2"),
        file("uv.lock", "version = 1"),
    ];
    let named = [
        ("dist/app.js", "it is in a folder for built or foreign code"),
        ("static/a.min.js", "it is minified"),
    ];
    stage.site.fake.world().findings = findings(&[("b.py", "wrong()")]);
    stage.show(files.clone(), vec![commit("aaa", files.clone())]);
    assert_eq!(stage.site.review("aaa").await, "posted");
    let summary = stage.site.summary();
    assert!(summary.contains("Not reviewed, built or foreign code (2)"));
    assert!(summary.contains("Secret check: 1 found."), "{summary}");
    assert!(summary.contains("6 files, 3 not read (lock files, data or deleted)"));
    for (path, reason) in named {
        assert!(summary.contains(&format!("- `{path}`: {reason}")), "{path}");
    }
    let overview = stage.overview("aaa").await;
    for path in ["vendor/old.py", "vendor/data.csv", "uv.lock"] {
        assert!(
            !summary.contains(path) && !overview.contains(path),
            "{path}"
        );
    }
    let notes = stage.site.notes("aaa").await;
    let told = "Not reviewed, although it can be code that runs: dist/app.js (it is in a folder \
                for built or foreign code), static/a.min.js (it is minified).";
    assert!(notes.iter().any(|note| note == told), "{notes:?}");
    assert!(overview.contains("although it can be code that runs"));
    let prompts = stage.site.fake.world().prompts.join("\n");
    assert!(!prompts.contains("=== dist/app.js ==="));

    // Later commits bring many more, and nothing for the models.
    stage.site.fake.world().prompts.clear();
    files.extend((0..60).map(|n| file(&format!("node_modules/{n}/index.js"), "run()")));
    stage.show(files.clone(), vec![commit("bbb", files)]);
    assert_eq!(stage.site.review("bbb").await, "skipped");
    let line = "- `node_modules/`: 60 files in a folder for built or foreign code";
    assert!(
        stage.site.summary().contains(line),
        "{}",
        stage.site.summary()
    );
    assert!(stage.site.fake.world().prompts.is_empty());
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_change_of_foreign_code_alone_says_that_nothing_was_reviewed(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Live, packages_on(&[])).await;
    let files = vec![file("vendor/a.py", "run()")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "skipped");
    assert!(stage.site.fake.world().prompts.is_empty());
    assert!(stage.site.fake.world().summaries.is_empty());
    let check = stage.site.fake.world().checks.last().unwrap().clone();
    assert_eq!(check.title, "Nothing to review");
    assert!(check.text.contains("vendor"), "{}", check.text);
    let told = "although it can be code that runs: vendor/a.py";
    assert!(stage.overview("aaa").await.contains(told));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn files_to_leave_out_are_saved_or_refused_with_a_reason(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Silent, ScanSettings::default()).await;
    let router = &stage.site.router;
    let cookie = sign_in(router).await;
    let send = async |body: &str| {
        let request = form("/settings/ignored-paths", &cookie, "same-origin", body);
        router.clone().oneshot(request).await.unwrap()
    };
    let store = SettingsStore::new(stage.site.pool.clone());
    let saved = send("paths=gen%2F**%0D%0A*.sql%0D%0A").await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let expected = ["gen/**", "*.sql"];
    assert_eq!(store.load().await.unwrap().ignored_paths, expected);
    assert!(
        stage
            .panel("/settings")
            .await
            .contains("gen/**\n*.sql</textarea>")
    );

    let refused = send("paths=fine%0D%0A%5Bx").await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = text(refused).await;
    assert!(page.contains("is not a folder or file pattern"), "{page}");
    assert!(
        page.contains("fine\r\n[x</textarea>"),
        "what was typed is gone"
    );
    assert_eq!(store.load().await.unwrap().ignored_paths, expected);

    let cleared = send("paths=").await;
    assert_eq!(cleared.status(), StatusCode::SEE_OTHER);
    assert!(store.load().await.unwrap().ignored_paths.is_empty());
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn the_settings_are_saved_or_refused_with_a_reason(pool: PgPool) {
    let stage = Stage::set(pool, Mode::Silent, ScanSettings::default()).await;
    let router = &stage.site.router;
    let cookie = sign_in(router).await;
    let send = async |address: &str, body: &str| {
        let request = form(address, &cookie, "same-origin", body);
        router.clone().oneshot(request).await.unwrap()
    };
    let page = stage.panel("/settings").await;
    for (label, pressed) in [("Check for secrets", true), ("Check packages", false)] {
        let at = page.find(&format!("aria-label=\"{label}\"")).unwrap();
        let start = page[..at].rfind('<').unwrap();
        let end = at + page[at..].find('>').unwrap();
        let is_on = page[start..end].contains("aria-checked=\"true\"");
        assert_eq!(is_on, pressed, "{}", &page[start..end]);
    }
    assert!(page.contains("Sends package names and versions to osv.dev."));

    let saved = send("/settings/checks", "packages=true").await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let names = "names=%40acme%2F*%0D%0Agithub.com%2Facme%2F*%0D%0A";
    let saved = send("/settings/private-packages", names).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let store = SettingsStore::new(stage.site.pool.clone());
    let expected = packages_on(&["@acme/*", "github.com/acme/*"]);
    assert_eq!(store.load().await.unwrap().scans, expected);

    let refused = send("/settings/private-packages", "names=fine%0D%0A%5Bx").await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = text(refused).await;
    assert!(page.contains("is not a valid pattern"), "{page}");
    assert!(
        page.contains("fine\r\n[x</textarea>"),
        "what was typed is gone"
    );
    assert_eq!(store.load().await.unwrap().scans, expected);
}

#[sqlx::test(migrations = false)]
async fn a_server_with_data_is_upgraded_and_goes_on(pool: PgPool) {
    MIGRATIONS.run_to(12, &pool).await.unwrap();
    let finding = json!([{
        "fingerprint": "f1", "kind": "bug", "uncertain": false, "path": "a.py", "start_line": 1,
        "end_line": 1, "severity": "must_fix", "category": "security", "title": "Old finding",
        "explanation": "It fails.", "example": "", "carried": false, "calls": {}, "advisories": [],
    }]);
    sqlx::query(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              finished_at, findings, reviewed_files)
         VALUES (5, 9, 'acme/web', 7, 'old', 'main', 'posted', now(), $1, '{\"a.py\": \"1\"}')",
    )
    .bind(&finding)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM settings")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO settings (data) VALUES ($1)")
        .bind(json!({
            "mode": "live", "finder": [["open_router", "a/find"], null],
            "verifier": [["mesh_api", "verify"], null], "summarizer": [["gemini", "sum"], null],
            "limits": [20.0, 5.0],
        }))
        .execute(&pool)
        .await
        .unwrap();
    MIGRATIONS.run(&pool).await.unwrap();

    let settings = SettingsStore::new(pool.clone()).load().await.unwrap();
    assert_eq!(settings.mode, Mode::Live);
    assert_eq!(settings.scans, ScanSettings::default());
    let stage = Stage::set(pool, Mode::Live, ScanSettings::default()).await;
    let overview = stage.overview("old").await;
    assert!(overview.contains("They did not run in this review."));
    assert!(!overview.contains("Nothing found"));
    let files = vec![leaky("b.py")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");
    assert_eq!(stage.inline().len(), 1);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn nothing_is_sent_while_nobody_can_tell_what_is_private(pool: PgPool) {
    // The panel refuses such a pattern, but a later version could read patterns in another way.
    let stage = Stage::set(pool, Mode::Silent, packages_on(&["[acme"])).await;
    let files = vec![new_lockfile(&["leaky"])];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "skipped");
    assert!(stage.osv.received_requests().await.unwrap().is_empty());
    assert_eq!(stage.state("packages", "aaa").await, "failed");
    let overview = stage.overview("aaa").await;
    assert!(overview.contains("Save them again in Settings"));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn what_cannot_be_loaded_is_not_overwritten_and_not_called_nothing(pool: PgPool) {
    sqlx::query("INSERT INTO secret_searches VALUES (9, 5, 7, '{}', '{\"new\": 1}', '{}')")
        .execute(&pool)
        .await
        .unwrap();
    let stage = Stage::set(pool, Mode::Silent, ScanSettings::default()).await;
    let files = vec![file("src/a.py", "x = 1")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    stage.site.review("aaa").await;
    assert_eq!(stage.state("secrets", "aaa").await, "partial");
    let rows: Vec<Value> = sqlx::query_scalar("SELECT findings FROM secret_searches")
        .fetch_all(&stage.site.pool)
        .await
        .unwrap();
    assert_eq!(rows, [json!({"new": 1})]);
}

/// A program that answers with this text.
fn program(folder: &std::path::Path, name: &str, answer: &Value) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = folder.join(name);
    std::fs::write(&path, format!("#!/bin/sh\necho '{answer}'\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn programs_report_beside_the_models_and_can_be_missing(pool: PgPool) {
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("scan-programs");
    std::fs::create_dir_all(&folder).unwrap();
    let found = |path: &str| {
        json!({
            "check_id": "python-eval", "path": path, "start": {"line": 1}, "end": {"line": 1},
            "extra": {"severity": "ERROR", "message": "Do not.", "metadata": {"title": "Runs text"}},
        })
    };
    let opengrep = json!({"results": [found("new/a.py"), found("new/tests/a.py")]});
    let opengrep = program(&folder, "opengrep", &opengrep);
    let site = Site::start_with(pool.clone(), Mode::Live, |app| {
        app.programs = Programs::new(opengrep, folder.join("missing"));
    });
    let stage = Stage {
        site: site.await,
        osv: osv().await,
    };
    let page = stage.panel("/settings").await;
    assert!(page.contains("aria-label=\"Check code patterns\""));
    assert!(!page.contains("aria-label=\"Check setup files\""));
    assert_eq!(page.matches("Not installed").count(), 1, "{page}");

    let router = &stage.site.router;
    let cookie = sign_in(router).await;
    for body in ["patterns=true", "setup=true"] {
        send_form(router, &cookie, "/settings/checks", body).await;
    }
    let page = stage.panel("/settings").await;
    assert!(page.contains("aria-label=\"Check setup files\""), "{page}");

    let files = vec![file("a.py", "eval(x)"), file("tests/a.py", "eval(x)")];
    stage.show(files.clone(), vec![commit("aaa", files)]);
    assert_eq!(stage.site.review("aaa").await, "posted");
    let inline = stage.inline();
    assert_eq!(inline.len(), 1, "{inline:?}");
    assert!(inline[0].contains("Runs text") && inline[0].contains("Rule: python-eval."));
    assert!(inline[0].contains("Found by the code pattern check, not by a model."));
    let summary = stage.site.summary();
    let line = "Code pattern check: 1 found. Setup file check: not installed.";
    assert!(summary.contains(line), "{summary}");
    let dropped = stage.column("dropped", "aaa").await;
    assert_eq!(dropped[0]["path"], "tests/a.py");
    assert_eq!(dropped[0]["scanner"], "patterns");
    let marks = stage.panel("/reviews/marks").await;
    assert!(marks.contains("<b>Code pattern check</b>"), "{marks}");
    assert!(stage.overview("aaa").await.contains("Not installed"));
}

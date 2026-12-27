//! Runs the scanners in the way that a review does, through their one entry point.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::time::Duration;

use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use knightsaber_scan::{
    Changes, FileTexts, FindingKind, History, NoText, NotSearched, Osv, PrivateNames, ScanOptions,
    ScanReport, Side, scan,
};
use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// New versions of files. A pull request that adds them all has no old ones.
struct Texts(Vec<(&'static str, String)>);

impl FileTexts for Texts {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        let text = self.0.iter().find(|(name, _)| *name == path);
        Ok(text
            .filter(|_| side == Side::New)
            .map(|(_, text)| text.clone()))
    }
}

/// Never answers.
struct Stuck;

impl FileTexts for Stuck {
    async fn text(&self, _: &str, _: Side) -> Result<Option<String>, NoText> {
        std::future::pending().await
    }
}

struct Broken;

impl FileTexts for Broken {
    async fn text(&self, _: &str, _: Side) -> Result<Option<String>, NoText> {
        panic!("made to fail")
    }
}

fn token() -> String {
    format!("ghp_{}", "aB3dE6gH9jK2mN5pQ8sT1vW4xY7zaB3dE6gH")
}

fn added(path: &str, line: &str) -> FileDiff {
    let patch = format!("@@ -0,0 +1 @@\n+{line}");
    FileDiff::from_hunks(path.into(), path.into(), FileStatus::Added, &patch).unwrap()
}

/// As GitHub lists a file whose patch is too long.
fn too_large(path: &str) -> FileDiff {
    FileDiff {
        old_path: path.into(),
        path: path.into(),
        status: FileStatus::Added,
        kind: PatchKind::TooLarge,
        hunks: Vec::new(),
    }
}

fn changes(files: Vec<FileDiff>) -> Changes {
    Changes {
        files,
        is_cut_off: false,
        history: History::Known {
            files: Vec::new(),
            not_read: 0,
            merges: 0,
        },
    }
}

fn with_packages(private: &[&str]) -> ScanOptions {
    ScanOptions {
        packages: true,
        private: PrivateNames::new(private.iter().copied()).unwrap(),
        ..ScanOptions::default()
    }
}

/// Knows one hole, which every package has.
async fn osv() -> (MockServer, Osv) {
    let server = MockServer::start().await;
    let batch = |request: &Request| {
        let body: Value = request.body_json().unwrap();
        let hole = json!({"vulns": [{"id": "GHSA-1", "modified": "2026"}]});
        let results = vec![hole; body["queries"].as_array().unwrap().len()];
        ResponseTemplate::new(200).set_body_json(json!({"results": results}))
    };
    Mock::given(method("POST"))
        .respond_with(batch)
        .mount(&server)
        .await;
    let record = json!({"id": "GHSA-1", "database_specific": {"severity": "HIGH"}});
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(record))
        .mount(&server)
        .await;
    let osv = Osv::at(&server.uri()).unwrap();
    (server, osv)
}

const GO_MOD: &str = "module github.com/hidden-corp/shop\n\ngo 1.22\n\nrequire (\n\tgithub.com/Hidden-Corp/ledger v1.0.0\n\tgithub.com/hidden-corp/ledger/v2 v2.0.0\n\tgithub.com/open/lib v1.0.0\n)\n";

fn npm_lock() -> String {
    let package = |name: &str| {
        let file = name.rsplit('/').next().unwrap();
        let address = format!("https://registry.npmjs.org/{name}/-/{file}-1.0.0.tgz");
        (
            format!("node_modules/{name}"),
            json!({"version": "1.0.0", "resolved": address}),
        )
    };
    let packages: serde_json::Map<String, Value> = ["@hidden-corp/ledger", "left-pad"]
        .map(package)
        .into_iter()
        .collect();
    json!({"lockfileVersion": 3, "packages": packages}).to_string()
}

fn sources() -> Texts {
    let cargo = ["hidden_corp_ledger", "serde"].map(|name| {
        format!("[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n")
    });
    Texts(vec![
        ("go.mod", GO_MOD.to_owned()),
        ("package-lock.json", npm_lock()),
        (
            "requirements.txt",
            "Hidden_Corp.Ledger==1.0.0\nflask==1.0.0\n".to_owned(),
        ),
        ("Cargo.lock", cargo.concat()),
    ])
}

fn lock_files(texts: &Texts) -> Vec<FileDiff> {
    texts.0.iter().map(|(path, _)| too_large(path)).collect()
}

#[tokio::test]
async fn private_names_are_in_no_request() {
    let (server, osv) = osv().await;
    let texts = sources();
    let private = with_packages(&["@Hidden-Corp", "github.com/hidden-corp", " hidden-corp-* "]);
    let report = scan(changes(lock_files(&texts)), &texts, &private, &osv).await;

    let requests = server.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    let mut asked = Vec::new();
    for request in &requests {
        let body = String::from_utf8(request.body.clone()).unwrap();
        let sent = format!("{} {:?} {body}", request.url, request.headers).to_lowercase();
        assert!(
            !sent.contains("hidden") && !sent.contains("ledger"),
            "{sent}"
        );
        if request.method == "POST" {
            let body: Value = request.body_json().unwrap();
            let queries = body["queries"].as_array().unwrap().clone();
            asked.extend(queries.into_iter().map(|query| {
                // Nothing else goes along with the name, the ecosystem and the version.
                assert_eq!(query.as_object().unwrap().len(), 2, "{query}");
                assert_eq!(query["package"].as_object().unwrap().len(), 2, "{query}");
                query["package"]["name"].as_str().unwrap().to_owned()
            }));
        }
    }
    asked.sort();
    assert_eq!(asked, ["flask", "github.com/open/lib", "left-pad", "serde"]);
    let packages = report.packages.unwrap();
    assert_eq!((packages.checked, packages.left_out), (4, 5));
}

#[tokio::test]
async fn packages_are_checked_only_when_the_owner_wants_it() {
    let (server, osv) = osv().await;
    let texts = sources();
    let files = lock_files(&texts);
    let report = scan(
        changes(files.clone()),
        &texts,
        &ScanOptions::default(),
        &osv,
    )
    .await;
    assert_eq!(report.packages, None);
    assert!(report.secrets.is_some());
    assert!(server.received_requests().await.unwrap().is_empty());

    let nothing = ScanOptions {
        secrets: false,
        ..ScanOptions::default()
    };
    let report = scan(changes(files), &texts, &nothing, &osv).await;
    assert_eq!(report, ScanReport::default());
}

#[tokio::test]
async fn one_scan_finds_secrets_of_every_commit_and_packages() {
    let (_server, osv) = osv().await;
    let texts = Texts(vec![
        ("package-lock.json", npm_lock()),
        ("data.py", format!("one = 1\nkey = '{}'\n", token())),
    ]);
    let removed = format!("AKIA{}", "QZ7XK3WN5RTM2VPB");
    let changes = Changes {
        history: History::Known {
            files: vec![added("old.py", &format!("key = '{removed}'"))],
            not_read: 2,
            merges: 1,
        },
        is_cut_off: true,
        ..changes(vec![too_large("package-lock.json"), too_large("data.py")])
    };
    let report = scan(changes, &texts, &with_packages(&["@hidden-corp/*"]), &osv).await;

    let found: Vec<_> = report
        .findings()
        .map(|found| (found.kind, found.path.as_str(), found.line))
        .collect();
    assert_eq!(
        found[..2],
        [
            (FindingKind::LeakedSecret, "data.py", Some(2)),
            (FindingKind::LeakedSecret, "old.py", None),
        ]
    );
    assert_eq!(found[2].0, FindingKind::VulnerablePackage);
    assert_eq!(found.len(), 3);
    assert!(!report.is_complete());
    let shown = format!("{report:?} {:?}", report.notes());
    for secret in [&token(), &removed] {
        assert!(!shown.contains(&secret[secret.len() - 8..]), "{shown}");
    }
    let missed = "A secret that a later commit removed can be missing here.";
    assert_eq!(
        report.notes(),
        [
            "There are more changed files than GitHub lists. The others were not scanned.".into(),
            format!("Not searched for secrets on their own: 2 commits. {missed}"),
            format!("Not searched for secrets on their own: 1 merge commit. {missed}"),
            "1 package was not checked, because the names of private packages stay on this server."
                .into(),
        ]
    );
}

#[tokio::test]
async fn a_scan_without_the_commits_says_so() {
    let (_server, osv) = osv().await;
    let changes = Changes {
        history: History::Unknown,
        ..changes(vec![added("a.py", "x = 1")])
    };
    let report = scan(changes, &Stuck, &ScanOptions::default(), &osv).await;
    let secrets = report.secrets.as_ref().unwrap();
    assert_eq!(secrets.not_searched, [NotSearched::History]);
    assert!(!report.is_complete());
    assert_eq!(report.notes().len(), 1);
}

#[tokio::test]
async fn a_scanner_that_fails_takes_nothing_else_along() {
    let (_server, osv) = osv().await;
    // Loading the settings is needed for the packages only.
    let changes = changes(vec![
        added("a.py", &format!("key = '{}'", token())),
        added("go.mod", "module x"),
    ]);
    let report = scan(changes, &Broken, &with_packages(&[]), &osv).await;
    assert_eq!(report.findings().count(), 1);
    assert!(report.secrets.as_ref().unwrap().is_complete());
    assert!(!report.is_complete());
    let failed = "The packages could not be checked for known security holes: the scanner failed.";
    assert_eq!(report.notes(), [failed]);

    let changes = self::changes(vec![too_large("a.py")]);
    let report = scan(changes, &Broken, &ScanOptions::default(), &osv).await;
    let secrets = report.secrets.as_ref().unwrap();
    assert_eq!(secrets.not_searched, [NotSearched::Everything]);
    assert_eq!(report.notes().len(), 1);
}

/// The clock of the test jumps ahead whenever everything waits.
#[tokio::test(start_paused = true)]
async fn files_that_never_arrive_do_not_hold_up_a_review() {
    let osv = Osv::at("http://127.0.0.1:9").unwrap();
    let start = tokio::time::Instant::now();
    let changes = changes(vec![
        too_large("package-lock.json"),
        added("a.py", &format!("key = '{}'", token())),
    ]);
    let report = scan(changes, &Stuck, &with_packages(&[]), &osv).await;
    assert!(start.elapsed() < Duration::from_secs(120));
    assert_eq!(report.findings().count(), 1);
    let secrets = report.secrets.as_ref().unwrap();
    let missing = NotSearched::File("package-lock.json".into());
    assert_eq!(secrets.not_searched, [missing]);
    assert!(!report.packages.as_ref().unwrap().is_complete());
}

#[tokio::test]
async fn a_scan_can_run_beside_a_review() {
    let (_server, osv) = osv().await;
    let task = tokio::spawn(async move {
        let options = ScanOptions::default();
        scan(changes(Vec::new()), &Texts(Vec::new()), &options, &osv).await
    });
    assert!(task.await.unwrap().is_complete());
}

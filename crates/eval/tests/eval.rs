#![expect(clippy::unwrap_used, reason = "a panic is how a test helper fails")]

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use knightsaber_engine::{Crew, ReviewOptions};
use knightsaber_eval::manifest::Manifest;
use knightsaber_eval::prices::StepPrices;
use knightsaber_eval::results::{HitId, RunDir, Settings, Verdict};
use knightsaber_eval::run::{Limits, Progress, Setup, Source, Steps, preview, run};
use knightsaber_eval::score::{Tally, score};
use knightsaber_llm::{Connection, GatewayConfig, GatewayKind, HttpClient, ModelClient, Retention};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, body_string_contains, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

const OLD_SHOP: &str = "def total(price, tax):\n    return price + tax\n";
const BUGGY_SHOP: &str = "def total(price, tax):\n    return price\n";

/// A shop repository: a change that drops the tax, a clean change, and the later fix.
struct Shop {
    folder: PathBuf,
    commits: Vec<String>,
}

impl Shop {
    fn new(name: &str) -> Self {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("repo")).unwrap();
        let mut shop = Self {
            folder,
            commits: Vec::new(),
        };
        shop.git(&["init", "--quiet"]);
        shop.commit("shop.py", OLD_SHOP, "Add a shop");
        shop.commit("shop.py", BUGGY_SHOP, "Forget the tax");
        shop.commit("till.py", "PAID = total(1, 2)\n", "Add a till");
        shop.commit("shop.py", OLD_SHOP, "Fix the total");
        shop
    }

    fn repo(&self) -> PathBuf {
        self.folder.join("repo")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&mut self, path: &str, text: &str, message: &str) {
        std::fs::write(self.repo().join(path), text).unwrap();
        self.git(&["add", path]);
        self.git(&["commit", "--quiet", "-m", message]);
        self.commits.push(self.git(&["rev-parse", "HEAD"]));
    }

    fn manifest(&self, bug_line: u32) -> Manifest {
        let [first, buggy, clean, fix] = &self.commits[..] else {
            panic!("expected four commits");
        };
        let bug = json!({
            "path": "shop.py", "start_line": bug_line, "end_line": bug_line,
            "description": "The total leaves out the tax.", "fix": fix,
            "category": "logic", "confidence": "high",
        });
        let manifest = json!({"cases": [
            {"id": "tax", "base": first, "head": buggy, "hide_message": true, "bugs": [bug]},
            {"id": "till", "base": buggy, "head": clean},
        ]});
        let path = self.folder.join("manifest.json");
        std::fs::write(&path, manifest.to_string()).unwrap();
        Manifest::load(&path).unwrap()
    }

    fn results(&self) -> RunDir {
        let results = RunDir::new(self.folder.join("results"));
        results.start(&settings("reviewer")).unwrap();
        results
    }
}

fn settings(model: &str) -> Settings {
    Settings {
        finder: model.into(),
        verifier: "verifier".into(),
        summarizer: "summarizer".into(),
        batch_chars: 1,
        max_batches: 1,
        max_findings: 1,
        instructions: String::new(),
        shows_callers: false,
        looks_up: false,
        weighs_findings: false,
        as_server: false,
    }
}

fn limits(max_usd: f64) -> Limits {
    Limits {
        parallel: NonZeroUsize::new(2).unwrap(),
        max_cases: usize::MAX,
        max_usd,
        call_usd: 1.0,
    }
}

fn whole(repo: &Path) -> Source<'_> {
    Source {
        repo,
        as_server: false,
    }
}

/// Like the program, which compares bugs and no labels.
fn options() -> ReviewOptions {
    ReviewOptions {
        doubt_must_fix: false,
        ..ReviewOptions::default()
    }
}

async fn answer(server: &MockServer, model: &str, content: Value) {
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"model": model})))
        .respond_with(completion(&content))
        .mount(server)
        .await;
}

fn completion(content: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "cost": 0.25},
    }))
}

/// Reviews every case of the manifest that has no result yet.
async fn attempt(
    shop: &Shop,
    manifest: &Manifest,
    models: &Crew,
    max_usd: f64,
    results: &RunDir,
) -> Progress {
    // The answers carry their own price.
    let setup = Setup {
        steps: Steps::All(models),
        prices: StepPrices::default(),
    };
    run(
        whole(&shop.repo()),
        manifest,
        setup,
        &options(),
        limits(max_usd),
        results,
    )
    .await
    .unwrap()
}

/// Reports the lost tax in every change, so it is not grounded in the clean one.
async fn fake_models() -> (MockServer, Crew) {
    let server = MockServer::start().await;
    let summary = json!({"overview": "Changes a shop.", "walkthrough": [], "focus": []});
    answer(&server, "summarizer", summary).await;
    let triage = json!({
        "decisions": [
            {"finding": 1, "reason": "Loses money.", "same_cause_as": null, "tier": "stop"},
        ],
        "ranking": [1],
    });
    Mock::given(body_string_contains("same_cause_as"))
        .respond_with(completion(&triage))
        .with_priority(1)
        .mount(&server)
        .await;
    let finding = json!({
        "path": "shop.py", "start_line": 2, "end_line": 2, "severity": "must_fix",
        "category": "correctness", "title": "Tax is lost", "explanation": "Too cheap.",
        "evidence": "return price", "replacement": null,
    });
    answer(
        &server,
        "reviewer",
        json!({"findings": [finding], "missing_tests": []}),
    )
    .await;
    let verdict = json!({
        "finding": 1, "proof": "return price", "reason": "The tax is unused.", "ruling": "confirmed", "impact": "high",
    });
    answer(&server, "verifier", json!({"verdicts": [verdict]})).await;
    let client = |model: &str| {
        let gateway = GatewayConfig {
            connection: Connection {
                kind: GatewayKind::OpenRouter,
                base_url: server.uri(),
                api_key: Some("key".into()),
            },
            model: model.into(),
            price: None,
            max_output_tokens: None,
            context: None,
            retention: Retention::Any,
        };
        ModelClient::new(HttpClient::new().unwrap(), vec![gateway])
            .with_retry_delay(Duration::from_millis(1))
    };
    let crew = Crew::new(client("reviewer"), client("verifier"), client("summarizer"));
    (server, crew)
}

#[tokio::test]
async fn check_reports_lines_the_change_does_not_add() {
    let shop = Shop::new("check");
    assert_eq!(shop.manifest(2).check(&shop.repo()).await, [""; 0]);
    let problems = shop.manifest(1).check(&shop.repo()).await;
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].contains("adds none of lines 1-1"),
        "{problems:?}"
    );
}

/// The change makes the total a pair, which breaks the till, and the fix repairs only the till.
#[tokio::test]
async fn a_case_can_name_the_code_outside_that_breaks() {
    let mut shop = Shop::new("outside");
    let till = "from shop import total\n\nPAID = total(1, 2)\n";
    shop.commit("till.py", till, "Import the total");
    shop.commit(
        "shop.py",
        "def total(price, tax):\n    return price, tax\n",
        "Split the total",
    );
    let fixed = "from shop import total\n\nPAID = sum(total(1, 2))\n";
    shop.commit("till.py", fixed, "Fix the till");
    let [.., base, head, fix] = &shop.commits[..] else {
        panic!("expected more commits");
    };
    let load = |outside_path: &str| {
        let outside = json!({
            "path": outside_path, "line": 3, "why": "The till is not shown.",
            "fix_url": "https://example.org/fix",
        });
        let bug = json!({
            "path": "shop.py", "start_line": 2, "end_line": 2, "description": "The till expects a sum.",
            "fix": fix, "category": "logic", "confidence": "high", "outside": outside,
        });
        // The repository lies below the folder of the run.
        let case = json!({
            "id": "pair", "repo": "repo", "url": "https://example.org/change", "date": "2026-12-01",
            "base": base, "head": head, "bugs": [bug],
        });
        let path = shop.folder.join("manifest.json");
        std::fs::write(&path, json!({"cases": [case]}).to_string()).unwrap();
        Manifest::load(&path).unwrap()
    };
    let problems = load("shop.py").check(&shop.folder).await;
    assert!(
        problems[0].contains("the change itself touches shop.py"),
        "{problems:?}"
    );
    let manifest = load("till.py");
    assert_eq!(manifest.check(&shop.folder).await, [""; 0]);

    for shows_callers in [false, true] {
        let options = ReviewOptions {
            shows_callers,
            ..ReviewOptions::default()
        };
        let previews = preview(whole(&shop.folder), &manifest, &options, 1)
            .await
            .unwrap();
        assert_eq!(previews[0].needs_outside, 1);
        assert_eq!(previews[0].outside_shown, usize::from(shows_callers));
    }
}

#[test]
fn a_run_from_before_callers_could_be_shown_can_go_on() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("earlier");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut earlier = serde_json::to_value(settings("reviewer")).unwrap();
    for later in ["shows_callers", "looks_up", "weighs_findings"] {
        earlier.as_object_mut().unwrap().remove(later);
    }
    std::fs::write(folder.join("run.json"), earlier.to_string()).unwrap();
    let results = RunDir::new(folder);
    results.start(&settings("reviewer")).unwrap();
    let with_callers = Settings {
        shows_callers: true,
        ..settings("reviewer")
    };
    assert!(results.start(&with_callers).is_err());
}

#[tokio::test]
async fn preview_counts_every_call() {
    let shop = Shop::new("preview");
    // With lookups, the verifier can be asked twice more.
    for (looks_up, weighs_findings, calls) in
        [(false, false, 4), (true, false, 6), (false, true, 5)]
    {
        let options = ReviewOptions {
            looks_up,
            weighs_findings,
            ..options()
        };
        let previews = preview(whole(&shop.repo()), &shop.manifest(2), &options, usize::MAX)
            .await
            .unwrap();
        let counted: Vec<_> = previews.iter().map(|preview| preview.calls).collect();
        assert_eq!(counted, [calls; 2]);
    }
}

#[tokio::test]
async fn a_run_stops_at_the_limit_resumes_and_is_scored() {
    let shop = Shop::new("run");
    let (server, models) = fake_models().await;
    let (manifest, results) = (shop.manifest(2), shop.results());

    let first = attempt(&shop, &manifest, &models, 4.0, &results).await;
    let second = attempt(&shop, &manifest, &models, 5.0, &results).await;

    // Each case reserves four calls at 1.00. Then the bug costs 1.00, and the clean one has nothing
    // to verify or sort.
    assert_eq!(
        first,
        Progress {
            reviewed: 1,
            not_started: 1,
            charged_usd: 1.0,
            ..Progress::default()
        }
    );
    assert_eq!(
        second,
        Progress {
            reviewed: 1,
            already_reviewed: 1,
            charged_usd: 1.5,
            ..Progress::default()
        }
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 6);
    let bodies: Vec<_> = requests
        .into_iter()
        .map(|request| String::from_utf8(request.body).unwrap())
        .collect();
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("shop.py (elsewhere)")),
        "the till shows the total it calls"
    );
    for body in bodies {
        assert!(!body.contains("Forget the tax") && !body.contains("leaves out the tax"));
    }

    let report = score(&manifest, &results, 0).unwrap();
    assert_eq!((report.bugs.possible, report.bugs.confirmed), (1, 0));
    assert_eq!((report.bug_cases, report.clean_cases), (1, 1));
    let hit = &report.to_judge[0].id;
    results.judge(&manifest, hit, Verdict::Confirmed).unwrap();
    let report = score(&manifest, &results, 0).unwrap();
    assert_eq!(
        report.bugs,
        Tally {
            confirmed: 1,
            ..Tally::default()
        }
    );
    assert!(report.to_judge.is_empty());
}

/// The till takes longer than the tax, so it is still under way when the third case is loaded.
#[tokio::test]
async fn a_case_that_cannot_be_loaded_loses_no_review_that_is_under_way() {
    let shop = Shop::new("lost");
    let (server, models) = fake_models().await;
    Mock::given(body_partial_json(json!({"model": "reviewer"})))
        .and(body_string_contains("till.py"))
        .respond_with(
            completion(&json!({"findings": [], "missing_tests": []}))
                .set_delay(Duration::from_secs(1)),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    let (whole_manifest, results) = (shop.manifest(2), shop.results());
    let mut manifest = shop.manifest(2);
    let mut gone = shop.manifest(2).cases.remove(1);
    gone.id = "gone".into();
    gone.head = "0123456789abcdef0123456789abcdef01234567".into();
    manifest.cases.push(gone);
    let setup = Setup {
        steps: Steps::All(&models),
        prices: StepPrices::default(),
    };
    let ended = run(
        whole(&shop.repo()),
        &manifest,
        setup,
        &options(),
        limits(20.0),
        &results,
    )
    .await;
    assert!(ended.is_err(), "the missing commit is reported");

    let asked = server.received_requests().await.unwrap().len();
    let later = attempt(&shop, &whole_manifest, &models, 20.0, &results).await;
    assert_eq!(
        later,
        Progress {
            already_reviewed: 2,
            charged_usd: 1.5,
            ..Progress::default()
        }
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), asked, "nothing is paid for twice");
}

#[tokio::test]
async fn a_run_that_is_stopped_still_counts_what_was_under_way() {
    let shop = Shop::new("stopped");
    let (server, models) = fake_models().await;
    let slow = completion(&json!({"findings": [], "missing_tests": []}));
    Mock::given(body_partial_json(json!({"model": "reviewer"})))
        .respond_with(slow.set_delay(Duration::from_secs(600)))
        .with_priority(1)
        .mount(&server)
        .await;
    let (manifest, results) = (shop.manifest(2), shop.results());
    let is_saved = |case| results.result(case).unwrap().is_some();
    let asks = async {
        while server.received_requests().await.unwrap().is_empty()
            || !manifest.cases.iter().all(is_saved)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        ended = attempt(&shop, &manifest, &models, 9.0, &results) => panic!("{ended:?}"),
        () = asks => {}
    }
    // Four calls at 1.00 for each case, so there is no room for another review.
    let later = attempt(&shop, &manifest, &models, 9.0, &results).await;
    assert_eq!((later.not_started, later.charged_usd), (2, 8.0));
}

#[tokio::test]
async fn failed_reviews_are_charged_and_tried_again() {
    let shop = Shop::new("failed");
    let (manifest, results) = (shop.manifest(2), shop.results());
    let nowhere = ModelClient::new(HttpClient::new().unwrap(), Vec::new());
    let offline = Crew::from(nowhere);
    let failed = attempt(&shop, &manifest, &offline, 9.0, &results).await;
    assert_eq!((failed.failed, failed.charged_usd), (2, 8.0));
    assert_eq!(score(&manifest, &results, 0).unwrap().failed, 2);

    let (_server, models) = fake_models().await;
    let retried = attempt(&shop, &manifest, &models, 16.0, &results).await;
    assert_eq!((retried.reviewed, retried.charged_usd), (2, 9.5));
}

#[tokio::test]
async fn a_recheck_without_an_earlier_review_costs_nothing() {
    let shop = Shop::new("recheck");
    let (server, models) = fake_models().await;
    let (manifest, results) = (shop.manifest(2), shop.results());
    let found_in = [RunDir::new(shop.folder.join("earlier"))];
    found_in[0].start(&settings("reviewer")).unwrap();
    let recheck = async || {
        let setup = Setup {
            steps: Steps::Recheck {
                crew: &models,
                found_in: &found_in,
            },
            prices: StepPrices::default(),
        };
        let repo = shop.repo();
        let limits = limits(8.0);
        run(whole(&repo), &manifest, setup, &options(), limits, &results)
            .await
            .unwrap()
    };
    for _ in 0..2 {
        let missing = recheck().await;
        assert_eq!((missing.failed, missing.charged_usd), (2, 0.0));
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 0);

    attempt(&shop, &manifest, &models, 8.0, &found_in[0]).await;
    let checked = recheck().await;
    // The bug is checked and sorted, and there is nothing to check in the clean case.
    assert_eq!((checked.reviewed, checked.charged_usd), (2, 0.5));
}

#[tokio::test]
async fn a_case_without_anything_to_review_costs_nothing() {
    let mut shop = Shop::new("nothing");
    shop.commit("Cargo.lock", "version = 4\n", "Lock the versions");
    let (server, models) = fake_models().await;
    let [.., base, head] = &shop.commits[..] else {
        panic!("expected more commits");
    };
    let case = json!({"id": "lock", "base": base, "head": head});
    let path = shop.folder.join("manifest.json");
    std::fs::write(&path, json!({"cases": [case]}).to_string()).unwrap();
    let manifest = Manifest::load(&path).unwrap();
    let ended = attempt(&shop, &manifest, &models, 8.0, &shop.results()).await;
    assert_eq!((ended.failed, ended.charged_usd), (1, 0.0));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[test]
fn a_results_folder_refuses_other_settings_and_unknown_hits() {
    let shop = Shop::new("settings");
    let results = shop.results();
    assert!(results.start(&settings("other")).is_err());
    let hit: HitId = "tax/1/1".parse().unwrap();
    assert!(
        results
            .judge(&shop.manifest(2), &hit, Verdict::Rejected)
            .is_err()
    );
    assert!("tax/1".parse::<HitId>().is_err());
}

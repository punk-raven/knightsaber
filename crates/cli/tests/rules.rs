#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use knightsaber::rules;
use knightsaber_llm::{Connection, GatewayConfig, GatewayKind, HttpClient, ModelClient};
use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn git(repo: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).args([
        "-c",
        "user.name=dev",
        "-c",
        "user.email=dev@acme.test",
        "-c",
        "commit.gpgsign=false",
    ]);
    let output = command.args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn checkout(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&repo);
    for (path, content) in files {
        let path = repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    std::os::unix::fs::symlink("AGENTS.md", repo.join("CLAUDE.md")).unwrap();
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "Start"]);
    // Only what is committed counts.
    fs::write(repo.join("AGENTS.md"), "- Not committed.\n").unwrap();
    repo
}

/// A model that finds two rules, and says that its answers cost this much.
async fn model(cost: f64) -> (MockServer, ModelClient) {
    let server = MockServer::start().await;
    let rule = |quote: &str, kind: &str| {
        json!({
            "file": 1, "quote": quote, "rule": format!("Rule: {quote}"), "question": "Is it so?",
            "topic": "architecture", "applies_to": [], "kind": kind, "enforced_by": null,
        })
    };
    let rules = json!([
        rule("Handlers call a service.", "review"),
        rule("Commit often.", "workflow"),
    ]);
    let searches = json!([{
        "rule": 1, "patterns": [r"service\.", r"\bdb\."], "is_ban": false,
    }]);
    let label = |place: usize, verdict: &str| json!({"place": place, "reason": "It is so.", "line": 1, "verdict": verdict});
    let judgements = json!([{
        "rule": 1, "places": [label(1, "follows"), label(2, "breaks")], "outdated": false,
        "summary": "One old handler.",
    }]);
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let schema = body["response_format"].to_string();
            let doubts = json!([{
                "claim": 1, "reason": "One old handler.", "line": 1, "verdict": "breaks",
            }]);
            let name = if schema.contains("claims") {
                "claims"
            } else {
                "rules"
            };
            let answer = if name == "claims" {
                &doubts
            } else if schema.contains("verdict") {
                &judgements
            } else if schema.contains("is_ban") {
                &searches
            } else {
                &rules
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{
                    "message": {"content": json!({name: answer}).to_string()},
                    "finish_reason": "stop",
                }],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "cost": cost},
            }))
        })
        .mount(&server)
        .await;
    let gateway = GatewayConfig {
        connection: Connection {
            kind: GatewayKind::OpenRouter,
            base_url: server.uri(),
            api_key: Some("key".into()),
        },
        model: "verifier".into(),
        price: None,
        max_output_tokens: None,
    };
    let client = ModelClient::new(HttpClient::new().unwrap(), vec![gateway]);
    (server, client)
}

const FILES: [(&str, &str); 3] = [
    (
        "AGENTS.md",
        "- Handlers call a service.\n- Commit often. \u{1b}[31m\n",
    ),
    ("src/a.py", "service.get()\n"),
    ("src/b.py", "db.get()\n"),
];

#[tokio::test]
async fn the_rules_of_a_checkout_are_printed_with_their_evidence() {
    let repo = checkout("rules", &FILES);
    let (_server, client) = model(0.01).await;
    let text = rules::read(&repo, client, 1.0).await.unwrap();
    println!("{text}");
    for part in [
        "Rule files: 1, at commit ",
        "Docs and code disagree: 1\n\n- Is it so?\n  AGENTS.md:1 says: Handlers call a service.\n",
        "  Code: 1 of 2 places follow it.\n  Breaks it: src/b.py:1\n",
        "Not for reviews: 1\n",
        "cost_usd=0.0400 unpriced_calls=0",
    ] {
        assert!(text.contains(part), "{part:?} is missing");
    }
    assert!(!text.contains('\u{1b}') && !text.contains("Not committed"));
}

#[tokio::test]
async fn the_cost_limit_leaves_a_part_that_says_so() {
    let repo = checkout("rules-limit", &FILES);
    let (server, client) = model(0.9).await;
    let text = rules::read(&repo, client, 1.0).await.unwrap();
    assert!(text.contains("This is only a part: "), "{text}");
    assert!(text.contains("Could not be checked."), "{text}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

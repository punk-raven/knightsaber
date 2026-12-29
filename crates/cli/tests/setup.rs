//! `knightsaber setup-proofs` as a person runs it.

#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::process::Output;

use serde_json::{Value, json};
use tokio::process::Command;
use wiremock::matchers::{header, method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn answer(server: &MockServer, verb: &str, url: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(url))
        .and(header("authorization", "Bearer mine"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

/// GitHub with a repository that has only a `package.json`.
async fn github() -> MockServer {
    let server = MockServer::start().await;
    let login = json!({"data": {"viewer": {"login": "dana"}}});
    answer(&server, "POST", "/graphql", 200, login).await;
    let web = "/repos/acme/web";
    let about = json!({"default_branch": "main", "owner": {"login": "acme"}});
    answer(&server, "GET", web, 200, about).await;
    let commits = json!([{"sha": "c1"}]);
    answer(&server, "GET", &format!("{web}/commits"), 200, commits).await;
    let refs = format!("{web}/git/matching-refs/heads/knightsaber/proofs");
    answer(&server, "GET", &refs, 200, json!([])).await;
    let package = json!({"scripts": {"start": "node server.js"}});
    answer(
        &server,
        "GET",
        &format!("{web}/contents/package.json"),
        200,
        package,
    )
    .await;
    let commit = json!({"tree": {"sha": "t1"}});
    answer(
        &server,
        "GET",
        &format!("{web}/git/commits/c1"),
        200,
        commit,
    )
    .await;
    server
}

async fn run(server: &MockServer) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_knightsaber"));
    command
        .args(["setup-proofs", "acme/web"])
        .env("GITHUB_API_URL", server.uri())
        .env("GITHUB_TOKEN", "mine");
    command.output().await.unwrap()
}

#[tokio::test]
async fn a_repository_gets_a_pull_request_with_all_files() {
    let server = github().await;
    Mock::given(method("POST"))
        .and(path_regex("/git/(trees|commits|refs)$"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"sha": "new"})))
        .mount(&server)
        .await;
    let opened = json!({"number": 3, "html_url": "https://github.test/acme/web/pull/3"});
    answer(&server, "POST", "/repos/acme/web/pulls", 201, opened).await;
    let output = run(&server).await;
    let told = String::from_utf8(output.stdout).unwrap();
    assert!(
        told.starts_with("Opened https://github.test/acme/web/pull/3"),
        "{told}"
    );

    let requests = server.received_requests().await.unwrap();
    let tree = requests
        .iter()
        .find(|request| request.url.path().ends_with("/git/trees"));
    let tree: Value = tree.unwrap().body_json().unwrap();
    let files = tree["tree"].as_array().unwrap();
    assert_eq!(files.len(), 5);
    assert_eq!(files[0]["path"], ".knightsaber/PROOF.md");
    assert!(
        files[0]["content"]
            .as_str()
            .unwrap()
            .contains("\"start\": \"npm run start\"")
    );
}

#[tokio::test]
async fn a_token_without_the_scope_for_workflows_is_explained() {
    let server = github().await;
    let no = json!({"message": "Not Found"});
    answer(&server, "POST", "/repos/acme/web/git/trees", 404, no).await;
    let output = run(&server).await;
    assert!(!output.status.success() && output.stdout.is_empty());
    let told = String::from_utf8(output.stderr).unwrap();
    assert!(told.contains("gh auth refresh -s workflow"), "{told}");
    assert!(!told.contains("mine"), "{told}");
}

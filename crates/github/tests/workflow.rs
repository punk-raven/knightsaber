#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use knightsaber_github::test_util::private_key;
use knightsaber_github::{
    CiState, GitHubApp, InstallationId, RepoClient, RunId, RunStatus, WorkflowClient, WorkflowStart,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const RUNS: &str = "/repos/acme/web/actions/workflows/proof.yml/runs";

async fn workflows(server: &MockServer) -> WorkflowClient {
    // The token that starts code gets nothing but that.
    Mock::given(method("POST"))
        .and(path("/app/installations/5/access_tokens"))
        .and(body_json(json!({
            "repositories": ["web"],
            "permissions": {"actions": "write", "metadata": "read"},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": "scoped"})))
        .expect(1)
        .mount(server)
        .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    let name = "acme/web".parse().unwrap();
    app.workflows(InstallationId(5), name).await.unwrap()
}

async fn repo(server: &MockServer) -> RepoClient {
    Mock::given(method("POST"))
        .and(path("/app/installations/5/access_tokens"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": "scoped"})))
        .mount(server)
        .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    let name = "acme/web".parse().unwrap();
    app.repo(InstallationId(5), name).await.unwrap()
}

async fn get(server: &MockServer, url: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(url))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn run(id: i64, title: &str, status: &str) -> Value {
    json!({
        "id": id, "event": "workflow_dispatch", "path": ".github/workflows/proof.yml",
        "head_branch": "main", "head_sha": "abc", "display_title": title, "status": status,
        "conclusion": null, "html_url": "https://github.com/acme/web/actions/runs/1",
    })
}

#[tokio::test]
async fn starts_a_workflow_with_a_token_for_nothing_else() {
    let server = MockServer::start().await;
    let workflows = workflows(&server).await;
    let inputs = json!({"head": "abc"});
    let dispatch = || {
        Mock::given(method("POST"))
            .and(path(
                "/repos/acme/web/actions/workflows/proof.yml/dispatches",
            ))
            .and(header("authorization", "Bearer scoped"))
            .and(body_json(json!({"ref": "main", "inputs": inputs})))
    };
    let named = ResponseTemplate::new(200).set_body_json(json!({"workflow_run_id": 12}));
    dispatch()
        .respond_with(named)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    dispatch()
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    let start = WorkflowStart {
        file: "proof.yml",
        branch: "main",
        inputs: &inputs,
    };
    assert_eq!(workflows.start(start).await.unwrap(), Some(RunId(12)));
    // An older GitHub does not say which run it is.
    assert_eq!(workflows.start(start).await.unwrap(), None);
}

#[tokio::test]
async fn finds_a_run_by_its_title() {
    let server = MockServer::start().await;
    let workflows = workflows(&server).await;
    let runs = [run(3, "Proof b", "pending"), run(2, "Proof a", "queued")];
    Mock::given(method("GET"))
        .and(path(RUNS))
        .and(query_param("event", "workflow_dispatch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": runs})))
        .mount(&server)
        .await;
    let found = workflows.find_run("proof.yml", "Proof a").await.unwrap();
    let found = found.unwrap();
    assert_eq!((found.id, found.status), (RunId(2), RunStatus::Waiting));
    let none = workflows.find_run("proof.yml", "Proof").await.unwrap();
    assert_eq!(none, None);
}

#[tokio::test]
async fn a_run_that_has_ended_counts_as_stopped() {
    let server = MockServer::start().await;
    let workflows = workflows(&server).await;
    for (how, status) in [("cancel", 409), ("force-cancel", 500)] {
        Mock::given(method("POST"))
            .and(path(format!("/repos/acme/web/actions/runs/2/{how}")))
            .respond_with(ResponseTemplate::new(status).set_body_json(json!({"message": "no"})))
            .mount(&server)
            .await;
    }
    workflows.cancel(RunId(2), false).await.unwrap();
    workflows.cancel(RunId(2), true).await.unwrap_err();
}

#[tokio::test]
async fn downloads_a_result_without_showing_the_token_to_the_storage() {
    let (server, storage) = (MockServer::start().await, MockServer::start().await);
    let workflows = workflows(&server).await;
    let artifact = |id: i64, name: &str, size: usize, expired: bool| json!({"id": id, "name": name, "size_in_bytes": size, "expired": expired});
    let listed = json!({"artifacts": [
        artifact(1, "result", 5, true), artifact(2, "other", 5, false),
        artifact(3, "result", 5, false),
    ]});
    get(&server, "/repos/acme/web/actions/runs/2/artifacts", listed).await;
    let large = json!({"artifacts": [artifact(4, "result", 5_000, false)]});
    get(&server, "/repos/acme/web/actions/runs/3/artifacts", large).await;
    get(
        &server,
        "/repos/acme/web/actions/runs/4/artifacts",
        json!({"artifacts": []}),
    )
    .await;
    let moved = format!("{}/stored", storage.uri());
    Mock::given(method("GET"))
        .and(path("/repos/acme/web/actions/artifacts/3/zip"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", moved))
        .mount(&server)
        .await;
    Mock::given(path("/stored"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes("bytes".repeat(10)))
        .mount(&storage)
        .await;

    let whole = workflows.artifact(RunId(2), "result", 50).await.unwrap();
    assert_eq!(whole, Some("bytes".repeat(10).into_bytes()));
    // The listed size was a lie.
    let cut = workflows.artifact(RunId(2), "result", 20).await.unwrap();
    assert_eq!(cut, Some(Vec::new()));
    let large = workflows.artifact(RunId(3), "result", 50).await.unwrap();
    assert_eq!(large, Some(Vec::new()));
    let none = workflows.artifact(RunId(4), "result", 50).await.unwrap();
    assert_eq!(none, None);
    for request in storage.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("authorization"));
    }
}

#[tokio::test]
async fn code_from_another_repository_is_a_fork() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let own = json!({"id": 9, "default_branch": "main"});
    for (number, head, is_fork) in [
        (1, own.clone(), false),
        (2, json!({"id": 10, "default_branch": "main"}), true),
        (3, Value::Null, true),
    ] {
        let pull = json!({
            "title": "Title", "body": null, "state": "open", "draft": false, "changed_files": 1,
            "head": {"sha": "abc", "ref": "change", "repo": head},
            "base": {"sha": "def", "ref": "main", "repo": own},
        });
        get(&server, &format!("/repos/acme/web/pulls/{number}"), pull).await;
        let change = repo.pull_request(number).await.unwrap();
        assert_eq!(change.is_fork, is_fork, "{number}");
        assert_eq!(change.default_branch, "main");
        assert_eq!(change.base_sha, "def");
    }
}

#[tokio::test]
async fn a_branch_with_odd_signs_in_its_name_can_be_compared() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let comparison = json!({"merge_base_commit": {"sha": "def"}});
    get(
        &server,
        "/repos/acme/web/compare/abc...release%231/100%25",
        comparison,
    )
    .await;
    let shared = repo.merge_base("abc", "release#1/100%").await.unwrap();
    assert_eq!(shared, "def");
}

#[tokio::test]
async fn sums_up_what_other_checks_say() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let check = |name: &str, conclusion: Value| json!({"name": name, "conclusion": conclusion});
    let ours = check("knightsaber", json!("failure"));
    let good = check("ci", json!("success"));
    let cases = [
        (json!([]), 0, CiState::None),
        (json!([ours]), 1, CiState::None),
        (json!([ours, good]), 2, CiState::Passed),
        (
            json!([good, check("e2e", Value::Null)]),
            2,
            CiState::Running,
        ),
        (
            json!([
                good,
                check("e2e", json!("timed_out")),
                check("x", Value::Null)
            ]),
            3,
            CiState::Failed { count: 1 },
        ),
        (json!([check("e2e", json!("skipped"))]), 1, CiState::None),
        (
            json!([good, check("e2e", json!("skipped"))]),
            2,
            CiState::Passed,
        ),
        (
            json!([good, check("e2e", json!("cancelled"))]),
            2,
            CiState::None,
        ),
        // There are more than one answer holds.
        (json!([good]), 200, CiState::None),
    ];
    for (index, (checks, total, state)) in cases.into_iter().enumerate() {
        let url = format!("/repos/acme/web/commits/c{index}/check-runs");
        get(
            &server,
            &url,
            json!({"total_count": total, "check_runs": checks}),
        )
        .await;
        let found = repo.ci_state(&format!("c{index}")).await.unwrap();
        assert_eq!(found, state, "{index}");
    }
}

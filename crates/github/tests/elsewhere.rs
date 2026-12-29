//! Reading a document of a repository that the App is not installed on.

#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::sync::Arc;

use knightsaber_github::test_util::private_key;
use knightsaber_github::{
    DocumentAddress, Elsewhere, GitHubApp, InstallationId, ReadError, RepoName,
};
use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// GitHub with a token for each repository of the installation, named after it.
async fn setup() -> (MockServer, Arc<GitHubApp>) {
    let server = MockServer::start().await;
    for repo in ["web", "guides"] {
        Mock::given(method("POST"))
            .and(body_partial_json(json!({"repositories": [repo]})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": repo})))
            .mount(&server)
            .await;
    }
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    (server, app)
}

async fn answer(server: &MockServer, url: &str, response: ResponseTemplate) {
    let mock = Mock::given(method("GET")).and(path(url));
    mock.respond_with(response).mount(server).await;
}

fn about(name: &str, visibility: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": 3, "full_name": name, "private": visibility != "public", "visibility": visibility,
        "default_branch": "main",
    }))
}

async fn open(app: &Arc<GitHubApp>, repo: &str) -> Result<Option<Elsewhere>, ReadError> {
    let own: RepoName = "acme/web".parse().unwrap();
    app.elsewhere(InstallationId(5), &own, &repo.parse().unwrap())
        .await
}

async fn find(elsewhere: &Elsewhere, rest: &str) -> Option<(String, String, String)> {
    let address = format!("https://github.com/other/guides/blob/{rest}");
    let address = DocumentAddress::read("https://github.com", &address).unwrap();
    let place = elsewhere.find(&address).await.unwrap()?;
    Some((place.followed, place.commit, place.path))
}

#[tokio::test]
async fn a_branch_or_tag_becomes_the_commit_that_it_is_now() {
    let (server, app) = setup().await;
    answer(
        &server,
        "/repos/other/guides",
        about("other/guides", "public"),
    )
    .await;
    let commit = || ResponseTemplate::new(200).set_body_string(SHA);
    for name in [
        "heads/main",
        "heads/feature/new",
        "tags/v1",
        "tags/docs",
        "heads/docs/new",
    ] {
        answer(
            &server,
            &format!("/repos/other/guides/commits/{name}"),
            commit(),
        )
        .await;
    }
    // Only the longer of two names that fit has the document.
    answer(&server, "/repos/other/guides/contents/go.md", commit()).await;
    let guides = open(&app, "other/guides").await.unwrap().unwrap();
    for (rest, followed, path) in [
        ("docs/new/go.md", "heads/docs/new", "go.md"),
        ("docs/new/gone.md", "tags/docs", "new/gone.md"),
        ("main/docs/go.md", "heads/main", "docs/go.md"),
        ("feature/new/go.md", "heads/feature/new", "go.md"),
        ("v1/go.md", "tags/v1", "go.md"),
        ("refs/heads/main/go.md", "heads/main", "go.md"),
        ("refs/tags/v1/go.md", "tags/v1", "go.md"),
    ] {
        let expected = Some((followed.to_owned(), SHA.to_owned(), path.to_owned()));
        assert_eq!(find(&guides, rest).await, expected, "{rest}");
    }
    for missing in [
        "gone/go.md",
        "refs/pull/1/head/go.md",
        "refs/tags/main/a.md",
    ] {
        assert_eq!(find(&guides, missing).await, None, "{missing}");
    }
}

/// GitHub shows the commits of forks as if they were part of the repository.
#[tokio::test]
async fn a_commit_counts_only_when_the_repository_really_has_it() {
    let (server, app) = setup().await;
    answer(
        &server,
        "/repos/other/guides",
        about("other/guides", "public"),
    )
    .await;
    for (first, status) in [("1", "behind"), ("2", "identical"), ("3", "diverged")] {
        let url = format!("/repos/other/guides/compare/main...{}", first.repeat(40));
        let comparison = ResponseTemplate::new(200).set_body_json(json!({"status": status}));
        answer(&server, &url, comparison).await;
    }
    let guides = open(&app, "other/guides").await.unwrap().unwrap();
    for (first, is_found) in [("1", true), ("2", true), ("3", false), ("4", false)] {
        let found = find(&guides, &format!("{}/go.md", first.repeat(40))).await;
        assert_eq!(found.is_some(), is_found, "{first}");
        if let Some((followed, commit, _)) = found {
            assert_eq!((&*followed, commit), ("heads/main", first.repeat(40)));
        }
    }
}

#[tokio::test]
async fn a_private_repository_needs_the_same_installation() {
    let (server, app) = setup().await;
    // Only the token of the repository itself can see these.
    for name in ["acme/guides", "other/guides"] {
        Mock::given(path(format!("/repos/{name}")))
            .and(header("authorization", "Bearer guides"))
            .respond_with(about(name, "private"))
            .mount(&server)
            .await;
    }
    let own = open(&app, "acme/guides").await.unwrap().unwrap();
    assert!(own.about.is_private && own.about.is_closed);
    // An installation is asked for a repository by its name alone, which would be the wrong one.
    assert!(open(&app, "other/guides").await.unwrap().is_none());
    assert!(open(&app, "acme/unknown").await.unwrap().is_none());

    answer(
        &server,
        "/repos/other/company",
        about("other/company", "internal"),
    )
    .await;
    let company = open(&app, "other/company").await.unwrap().unwrap();
    assert!(company.about.is_private && !company.about.is_closed);
}

#[tokio::test]
async fn a_redirect_is_followed_to_a_new_name_but_never_to_another_server() {
    let (server, app) = setup().await;
    let to = |url: String| ResponseTemplate::new(301).insert_header("location", url);
    let renamed = format!("{}/repositories/3", server.uri());
    answer(&server, "/repos/other/old", to(renamed)).await;
    answer(&server, "/repositories/3", about("other/new", "public")).await;
    let found = open(&app, "other/old").await.unwrap().unwrap();
    assert_eq!(found.about.name.to_string(), "other/new");

    let evil = MockServer::start().await;
    answer(&evil, "/", about("other/evil", "public")).await;
    answer(&server, "/repos/other/evil", to(evil.uri())).await;
    assert!(open(&app, "other/evil").await.is_err());
    assert!(evil.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_text_that_is_too_large_is_not_read_to_its_end() {
    let (server, app) = setup().await;
    answer(
        &server,
        "/repos/other/guides",
        about("other/guides", "public"),
    )
    .await;
    let huge = ResponseTemplate::new(200).set_body_string("x".repeat(600 * 1024));
    answer(&server, "/repos/other/guides/contents/big.md", huge).await;
    let guides = open(&app, "other/guides").await.unwrap().unwrap();
    let big = guides.text(SHA, "big.md").await;
    assert!(matches!(big, Err(ReadError::Unusable)), "{big:?}");
    assert_eq!(guides.text(SHA, "gone.md").await.unwrap(), None);
}

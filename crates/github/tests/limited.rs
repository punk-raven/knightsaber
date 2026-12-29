#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::time::{Duration, Instant};

use knightsaber_core::diff::PatchKind;
use knightsaber_github::test_util::private_key;
use knightsaber_github::{GitHubApp, InstallationId, ReadError, ReadLimits, RepoClient};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const HEAD: &str = "headsha";

async fn setup() -> (MockServer, RepoClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": "scoped"})))
        .mount(&server)
        .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    let name = "acme/web".parse().unwrap();
    let repo = app.repo(InstallationId(5), name).await.unwrap();
    (server, repo)
}

async fn answer(server: &MockServer, url: &str, page: Option<&str>, response: ResponseTemplate) {
    let mut mock = Mock::given(method("GET")).and(path(format!("/repos/acme/web{url}")));
    if let Some(page) = page {
        mock = mock.and(query_param("page", page));
    }
    mock.respond_with(response).mount(server).await;
}

fn body(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn with_next(response: ResponseTemplate) -> ResponseTemplate {
    let link =
        "<https://github.test/?page=2>; rel=\"next\", <https://github.test/?page=9>; rel=\"last\"";
    response.insert_header("link", link)
}

fn comparison(merge_base: &str, total: usize, commits: &[(&str, usize)]) -> ResponseTemplate {
    let commits = commits.iter().map(|(sha, parents)| {
        let parents = vec![json!({"sha": "p"}); *parents];
        json!({"sha": sha, "parents": parents})
    });
    body(json!({
        "merge_base_commit": {"sha": merge_base},
        "total_commits": total,
        "commits": commits.collect::<Vec<_>>(),
    }))
}

fn commit(names: &[&str]) -> ResponseTemplate {
    let files = names.iter().map(|name| {
        json!({"filename": name, "status": "modified", "sha": "s", "changes": 2,
               "patch": "@@ -1 +1 @@\n-a\n+b"})
    });
    body(json!({"sha": "x", "files": files.collect::<Vec<_>>()}))
}

fn shas(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

async fn requests(server: &MockServer) -> usize {
    let requests = server.received_requests().await.unwrap();
    let gets = requests.iter().filter(|request| request.method == "GET");
    gets.count()
}

#[tokio::test]
async fn a_file_is_read_at_a_commit_also_when_it_is_large_or_has_an_odd_name() {
    let (server, repo) = setup().await;
    let large = "x".repeat(3 * 1024 * 1024);
    Mock::given(path("/repos/acme/web/contents/a%20b/100%25%23%3F.lock"))
        .and(query_param("ref", "base1"))
        .respond_with(ResponseTemplate::new(200).set_body_string(&large))
        .mount(&server)
        .await;
    let binary = ResponseTemplate::new(200).set_body_bytes([0xff, 0xfe]);
    answer(&server, "/contents/logo.png", None, binary).await;
    let reads = repo.limited(ReadLimits::default());

    let text = reads.text("base1", "a b/100%#?.lock").await.unwrap();
    assert_eq!(text.map(|text| text.len()), Some(large.len()));
    assert_eq!(reads.text("base1", "gone.lock").await.unwrap(), None);
    let binary = reads.text("base1", "logo.png").await;
    assert!(matches!(binary, Err(ReadError::Unusable)), "{binary:?}");

    let before = requests(&server).await;
    for path in ["../../other/contents/x", "a/./b", "/a", "", "a//b"] {
        assert_eq!(reads.text("base1", path).await.unwrap(), None, "{path}");
    }
    assert_eq!(requests(&server).await, before);
}

#[tokio::test]
async fn all_files_of_a_commit_are_listed_or_none() {
    let (server, repo) = setup().await;
    for (commit, is_cut_off) in [("small", false), ("huge", true)] {
        let tree = json!({
            "tree": [{"path": "a", "sha": "1"}, {"path": "a/b.txt", "sha": "2"}],
            "truncated": is_cut_off,
        });
        Mock::given(path(format!("/repos/acme/web/git/trees/{commit}")))
            .and(query_param("recursive", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(tree))
            .mount(&server)
            .await;
    }
    let reads = repo.limited(ReadLimits::default());
    assert_eq!(reads.files("small").await.unwrap(), ["a", "a/b.txt"]);
    let huge = reads.files("huge").await;
    assert!(matches!(huge, Err(ReadError::Unusable)), "{huge:?}");
}

#[tokio::test]
async fn every_limit_ends_the_reading_of_files_with_a_clear_result() {
    let (server, repo) = setup().await;
    let text = ResponseTemplate::new(200).set_body_string("x".repeat(1_000));
    answer(&server, "/contents/a", None, text.clone()).await;
    let slow = text.set_delay(Duration::from_secs(30));
    answer(&server, "/contents/slow", None, slow).await;
    let limits = ReadLimits::default();

    let small = repo.limited(ReadLimits {
        response_bytes: 999,
        ..limits
    });
    assert!(matches!(
        small.text("c", "a").await,
        Err(ReadError::Unusable)
    ));

    for limits in [
        ReadLimits {
            requests: 1,
            ..limits
        },
        ReadLimits {
            total_bytes: 1_999,
            ..limits
        },
    ] {
        let reads = repo.limited(limits);
        assert!(reads.text("c", "a").await.unwrap().is_some(), "{limits:?}");
        let second = reads.text("c", "a").await;
        assert!(matches!(second, Err(ReadError::LimitReached)), "{limits:?}");
    }

    let start = Instant::now();
    let short = repo.limited(ReadLimits {
        time: Duration::from_millis(200),
        ..limits
    });
    let late = short.text("c", "slow").await;
    assert!(matches!(late, Err(ReadError::LimitReached)), "{late:?}");
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn the_commits_of_a_branch_come_with_its_beginning_and_without_merges() {
    let (server, repo) = setup().await;
    let url = "/compare/release%231...headsha";
    let first = with_next(comparison("base1", 5, &[("c1", 1), ("m1", 2)]));
    answer(&server, url, Some("1"), first).await;
    let second = comparison("base1", 5, &[("c2", 1), (HEAD, 1)]);
    answer(&server, url, Some("2"), second).await;

    let reads = repo.limited(ReadLimits::default());
    let branch = reads.branch_commits(7, HEAD, "release#1").await.unwrap();

    assert_eq!(branch.merge_base, "base1");
    assert_eq!(branch.commits, ["c1", "c2", HEAD]);
    assert_eq!((branch.merges, branch.unlisted), (1, 1));
}

#[tokio::test]
async fn a_merged_branch_is_compared_with_where_it_was_merged() {
    let (server, repo) = setup().await;
    let merged = comparison(HEAD, 0, &[]);
    answer(&server, "/compare/main...headsha", None, merged.clone()).await;
    let pull =
        json!({"head": {"sha": HEAD}, "base": {"sha": "old", "ref": "main"}, "changed_files": 1});
    answer(&server, "/pulls/7", None, body(pull)).await;
    let before = comparison("base1", 1, &[(HEAD, 1)]);
    answer(&server, "/compare/old...headsha", None, before).await;
    let reads = repo.limited(ReadLimits::default());
    let branch = reads.branch_commits(7, HEAD, "main").await.unwrap();
    assert_eq!(branch.merge_base, "base1");
    assert_eq!(branch.commits, [HEAD]);

    // No commits at all is no answer.
    let pull =
        json!({"head": {"sha": HEAD}, "base": {"sha": "new", "ref": "main"}, "changed_files": 1});
    answer(&server, "/pulls/8", None, body(pull)).await;
    answer(&server, "/compare/new...headsha", None, merged).await;
    let empty = reads.branch_commits(8, HEAD, "main").await;
    assert!(matches!(empty, Err(ReadError::Unusable)), "{empty:?}");
}

#[tokio::test]
async fn the_changes_of_each_commit_are_read_page_by_page() {
    let (server, repo) = setup().await;
    let first = with_next(commit(&["a.py", "b.py"]));
    answer(&server, "/commits/c1", Some("1"), first).await;
    answer(&server, "/commits/c1", Some("2"), commit(&["c.py"])).await;
    let huge = json!({"files": [
        {"filename": "huge.py", "status": "added", "sha": "s", "changes": 90_000},
    ]});
    answer(&server, "/commits/c2", None, body(huge)).await;

    let reads = repo.limited(ReadLimits::default());
    let patches = reads.commit_patches(&shas(&["c1", "c2"])).await;

    let paths: Vec<&str> = patches.files.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, ["a.py", "b.py", "c.py", "huge.py"]);
    assert_eq!(patches.files[3].kind, PatchKind::TooLarge);
    assert_eq!(patches.read, ["c1", "c2"]);
    assert_eq!(patches.not_read, 0);
    assert!(patches.error.is_none());
}

#[tokio::test]
async fn commits_that_are_not_read_are_counted() {
    let (server, repo) = setup().await;
    for sha in ["c1", "c3", "c4"] {
        answer(&server, &format!("/commits/{sha}"), None, commit(&["a.py"])).await;
    }
    let limits = ReadLimits::default();

    // One that is gone does not stop the others.
    let wanted = shas(&["c1", "gone", "c3", "c4"]);
    let patches = repo.limited(limits).commit_patches(&wanted).await;
    assert_eq!(patches.read, ["c1", "c3", "c4"]);
    assert_eq!(patches.not_read, 1);
    assert!(matches!(patches.error, Some(ReadError::GitHub(_))));

    let wanted = shas(&["c1", "c3", "c4"]);
    let few = repo.limited(ReadLimits {
        commits: 2,
        ..limits
    });
    let patches = few.commit_patches(&wanted).await;
    assert_eq!((patches.read.len(), patches.not_read), (2, 1));

    let one_request = repo.limited(ReadLimits {
        requests: 1,
        ..limits
    });
    let patches = one_request.commit_patches(&wanted).await;
    assert_eq!((patches.read.len(), patches.not_read), (1, 2));
    assert!(matches!(patches.error, Some(ReadError::LimitReached)));

    // The first page of a commit is kept when the second one does not come.
    let first = with_next(commit(&["a.py"]));
    answer(&server, "/commits/long", Some("1"), first).await;
    let patches = repo.limited(limits).commit_patches(&shas(&["long"])).await;
    assert_eq!((patches.files.len(), patches.not_read), (1, 1));
}

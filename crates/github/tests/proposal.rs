//! Opening a pull request with files of our own.

#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use knightsaber_github::{BranchFile, Draft, GitHubError, Proposed, RepoClient};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const REPO: &str = "/repos/acme/web";

struct GitHub(MockServer);

impl GitHub {
    /// A repository with these branches besides the default one.
    async fn with(branches: &[&str]) -> Self {
        let github = Self(MockServer::start().await);
        let login = json!({"data": {"viewer": {"login": "dana"}}});
        github.answer("POST", "/graphql", 200, login).await;
        let about = json!({"default_branch": "trunk", "owner": {"login": "Acme"}});
        github.answer("GET", REPO, 200, about).await;
        let refs = branches.iter();
        let refs = refs.map(|name| json!({"ref": format!("refs/heads/{name}")}));
        let like = format!("{REPO}/git/matching-refs/heads/bot/files");
        github.answer("GET", &like, 200, refs.collect()).await;
        let commits = json!([{"sha": "c1"}]);
        github
            .answer("GET", &format!("{REPO}/commits"), 200, commits)
            .await;
        let commit = json!({"tree": {"sha": "t1"}});
        github
            .answer("GET", &format!("{REPO}/git/commits/c1"), 200, commit)
            .await;
        github
    }

    async fn answer(&self, verb: &str, url: &str, status: u16, body: Value) {
        Mock::given(method(verb))
            .and(path(url))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.0)
            .await;
    }

    async fn repo(&self) -> RepoClient {
        let name = "acme/web".parse().unwrap();
        RepoClient::with_token(self.0.uri(), "t".to_owned().into(), name)
            .await
            .unwrap()
    }

    async fn expect(&self, url: &str, sent: Value, answer: Value) {
        Mock::given(method("POST"))
            .and(path(format!("{REPO}{url}")))
            .and(body_json(sent))
            .respond_with(ResponseTemplate::new(201).set_body_json(answer))
            .expect(1)
            .mount(&self.0)
            .await;
    }

    async fn expect_files(&self) {
        let file = json!({"path": "b", "mode": "100644", "type": "blob", "content": "new"});
        let tree = json!({"base_tree": "t1", "tree": [file]});
        self.expect("/git/trees", tree, json!({"sha": "t2"})).await;
        let commit = json!({"message": "Title", "tree": "t2", "parents": ["c1"]});
        self.expect("/git/commits", commit, json!({"sha": "c2"}))
            .await;
    }

    async fn changes(&self) -> usize {
        let requests = self.0.received_requests().await.unwrap();
        let changes = requests
            .iter()
            .filter(|request| request.method != "GET" && request.url.path() != "/graphql");
        changes.count()
    }
}

fn draft(_: &[BranchFile]) -> Option<Draft> {
    Some(Draft {
        title: "Title".into(),
        body: "Body".into(),
        files: vec![("b".into(), "new".into())],
    })
}

#[tokio::test]
async fn files_come_in_one_commit_on_a_branch_of_their_own() {
    // An earlier pull request is closed, and its branch is still there. The last one is not ours.
    let github = GitHub::with(&["bot/files", "bot/files-of-dana"]).await;
    github
        .answer("GET", &format!("{REPO}/pulls"), 200, json!([]))
        .await;
    Mock::given(path(format!("{REPO}/contents/a")))
        .and(query_param("ref", "c1"))
        .respond_with(ResponseTemplate::new(200).set_body_string("old"))
        .mount(&github.0)
        .await;
    github.expect_files().await;
    let reference = json!({"ref": "refs/heads/bot/files-2", "sha": "c2"});
    github.expect("/git/refs", reference, json!({})).await;
    let pull = json!({"title": "Title", "body": "Body", "head": "bot/files-2", "base": "trunk"});
    let opened = json!({"number": 7, "html_url": "https://github.test/7"});
    github.expect("/pulls", pull, opened).await;

    let repo = github.repo().await;
    let proposed = repo.propose("bot/files", &["a", "b"], |found| {
        assert_eq!(found, [BranchFile::Text("old".into()), BranchFile::Missing]);
        draft(found)
    });
    let Proposed::Opened(pull) = proposed.await.unwrap() else {
        panic!("nothing was opened");
    };
    assert_eq!(
        (pull.number, pull.url.as_str()),
        (7, "https://github.test/7")
    );
}

#[tokio::test]
async fn an_open_pull_request_is_never_touched() {
    let github = GitHub::with(&["bot/files"]).await;
    Mock::given(path(format!("{REPO}/pulls")))
        .and(query_param("head", "Acme:bot/files"))
        .and(query_param("state", "open"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"number": 5, "html_url": "https://github.test/5"}
        ])))
        .mount(&github.0)
        .await;
    let proposed = github.repo().await.propose("bot/files", &[], draft).await;
    assert!(matches!(proposed.unwrap(), Proposed::StillOpen(pull) if pull.number == 5));
    assert_eq!(github.changes().await, 0);
}

#[tokio::test]
async fn nothing_is_written_when_nothing_has_to_change() {
    let github = GitHub::with(&[]).await;
    let proposed = github
        .repo()
        .await
        .propose("bot/files", &[], |_| None)
        .await;
    assert_eq!(proposed.unwrap(), Proposed::NothingToDo);
    assert_eq!(github.changes().await, 0);
}

#[tokio::test]
async fn a_refused_pull_request_leaves_no_branch_behind() {
    let github = GitHub::with(&[]).await;
    github.expect_files().await;
    let reference = json!({"ref": "refs/heads/bot/files", "sha": "c2"});
    github.expect("/git/refs", reference, json!({})).await;
    let no = json!({"message": "Not allowed"});
    github
        .answer("POST", &format!("{REPO}/pulls"), 403, no)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{REPO}/git/refs/heads/bot/files")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&github.0)
        .await;
    let proposed = github.repo().await.propose("bot/files", &[], draft).await;
    let Err(GitHubError::Rejected { message, .. }) = proposed else {
        panic!("{proposed:?}");
    };
    assert_eq!(message, "Not allowed");
}

#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use knightsaber_core::diff::PatchKind;
use knightsaber_github::test_util::private_key;
use knightsaber_github::{
    ArchiveLimits, CommentId, GitHubApp, GitHubError, InstallationId, RepoClient, ReviewComment,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn repo(server: &MockServer) -> RepoClient {
    Mock::given(method("POST"))
        .and(path("/app/installations/5/access_tokens"))
        .and(body_partial_json(json!({
            "repositories": ["web"],
            "permissions": {"contents": "read"},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": "scoped"})))
        .expect(1)
        .mount(server)
        .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    let name = "acme/web".parse().unwrap();
    app.repo(InstallationId(5), name).await.unwrap();
    app.repo(InstallationId(5), "acme/web".parse().unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn posts_one_review_with_valid_line_ranges_using_a_scoped_token() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/web/pulls/7/reviews"))
        .and(header("authorization", "Bearer scoped"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 1})))
        .expect(1)
        .mount(&server)
        .await;
    let comment = |start_line, end_line| ReviewComment {
        path: "a.py".into(),
        start_line,
        end_line,
        body: "text".into(),
    };

    repo.post_review(7, "abc", "body", &[comment(4, 4), comment(6, 9)])
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    let sent: Value = requests.last().unwrap().body_json().unwrap();
    assert_eq!(sent["event"], "COMMENT");
    assert_eq!(
        sent["comments"],
        json!([
            {"path": "a.py", "line": 4, "side": "RIGHT", "body": "text"},
            {"path": "a.py", "line": 9, "side": "RIGHT", "body": "text",
             "start_line": 6, "start_side": "RIGHT"},
        ])
    );
}

async fn answers(server: &MockServer, url: &str, page: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(url))
        .and(query_param("page", page))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn a_list_that_is_cut_off_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/app/installations/5/access_tokens"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"token": "all"})))
        .mount(&server)
        .await;
    // Every page is full, so the list never ends.
    let repos = vec![json!({"id": 1, "full_name": "acme/web"}); 100];
    answer(
        &server,
        "/installation/repositories",
        json!({"repositories": repos}),
    )
    .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();
    let listed = app.installed_repos(InstallationId(5)).await;
    let count = listed.map(|repos| repos.len());
    assert!(count.is_err(), "{count:?} repositories look like all");
}

#[tokio::test]
async fn files_are_only_asked_for_as_far_as_github_lists_them() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let names = (0..100).map(|index| format!("{index}.py"));
    answer(&server, "/repos/acme/web/pulls/7/files", changed(names)).await;
    assert_eq!(repo.changed_files(7).await.unwrap().len(), 3_000);
}

#[tokio::test]
async fn reads_every_page_of_files_and_flags_missing_patches() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let url = "/repos/acme/web/pulls/7/files";
    let small = changed((0..100).map(|index| format!("{index}.py")));
    answers(&server, url, "1", small).await;
    answers(
        &server,
        url,
        "2",
        json!([
            {"filename": "huge.py", "status": "modified", "sha": "s", "changes": 90000},
            {"filename": "logo.png", "status": "added", "sha": "s", "changes": 0},
        ]),
    )
    .await;

    let files = repo.changed_files(7).await.unwrap();

    assert_eq!(files.len(), 102);
    assert_eq!(files[99].diff.changed_lines(), 2);
    assert_eq!(files[100].diff.kind, PatchKind::TooLarge);
    assert_eq!(files[101].diff.kind, PatchKind::Binary);
}

#[tokio::test]
async fn notes_only_its_own_outdated_comments() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let comment = |id: i64, kind: &str, line: Option<u32>, body: &str| json!({"id": id, "user": {"type": kind}, "line": line, "body": body});
    answers(
        &server,
        "/repos/acme/web/pulls/7/comments",
        "1",
        json!([
            comment(1, "Bot", None, "old<mark>"),
            comment(2, "Bot", Some(4), "current<mark>"),
            comment(3, "User", None, "copied<mark>"),
            comment(4, "Bot", None, "another bot"),
        ]),
    )
    .await;
    Mock::given(method("PATCH"))
        .and(path("/repos/acme/web/pulls/comments/1"))
        .and(body_partial_json(json!({"body": "Changed.\n\nold"})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    // A refusal is ignored, so an attempt at another comment would not show otherwise.
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200))
        .with_priority(9)
        .expect(0)
        .mount(&server)
        .await;

    let comments = repo.marked_line_comments(7, "<mark>").await.unwrap();
    repo.note_outdated_comments(&comments, "<mark>", "Changed.")
        .await
        .unwrap();
}

#[tokio::test]
async fn an_outdated_comment_is_noted_despite_odd_neighbors() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    answers(
        &server,
        "/repos/acme/web/pulls/7/comments",
        "1",
        json!([
            {"id": 1, "user": null, "line": null, "body": "by a deleted account<mark>"},
            {"id": 2, "user": {"type": "Bot"}, "line": null, "body": "by another bot<mark>"},
            {"id": 3, "user": {"type": "Bot"}, "line": null, "body": "ours<mark>"},
        ]),
    )
    .await;
    let edit = |id: i64, status: u16, times: u64| {
        Mock::given(method("PATCH"))
            .and(path(format!("/repos/acme/web/pulls/comments/{id}")))
            .respond_with(ResponseTemplate::new(status))
            .expect(times)
    };
    edit(1, 200, 0).mount(&server).await;
    edit(2, 403, 1).mount(&server).await;
    edit(3, 200, 1).mount(&server).await;

    let comments = repo.marked_line_comments(7, "<mark>").await.unwrap();
    repo.note_outdated_comments(&comments, "<mark>", "Changed.")
        .await
        .unwrap();
}

/// Signs in with a token that somebody else made, as a workflow does.
async fn with_token(server: &MockServer, login: &str) -> RepoClient {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer ready"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"viewer": {"login": login}}})),
        )
        .expect(1)
        .mount(server)
        .await;
    let name = "acme/web".parse().unwrap();
    RepoClient::with_token(server.uri(), "ready".into(), name)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_ready_token_only_trusts_what_its_own_account_wrote() {
    let server = MockServer::start().await;
    let repo = with_token(&server, "ours[bot]").await;
    let posted = json!([
        {"id": 1, "user": {"type": "User", "login": "mallory"}, "line": 1, "body": "a<mark>"},
        {"id": 2, "user": {"type": "Bot", "login": "other[bot]"}, "line": 1, "body": "b<mark>"},
        {"id": 3, "user": null, "line": 1, "body": "c<mark>"},
        {"id": 4, "user": {"type": "Bot", "login": "ours[bot]"}, "line": 1, "body": "d"},
        {"id": 5, "user": {"type": "Bot", "login": "ours[bot]"}, "line": 1, "body": "e<mark>"},
    ]);
    for url in ["pulls/7/comments", "issues/7/comments", "pulls/7/reviews"] {
        let url = format!("/repos/acme/web/{url}");
        answers(&server, &url, "1", posted.clone()).await;
    }

    let on_lines = repo.marked_line_comments(7, "<mark>").await.unwrap();
    assert_eq!(on_lines.len(), 1);
    assert_eq!(on_lines[0].id, CommentId(5));
    let summary = repo.marked_comment(7, "<mark>").await.unwrap();
    assert_eq!(summary, Some(CommentId(5)));
    assert_eq!(repo.own_reviews(7).await.unwrap(), ["d", "e<mark>"]);
}

#[tokio::test]
async fn a_refused_ready_token_is_not_tried_again() {
    let server = MockServer::start().await;
    let repo = with_token(&server, "a-person").await;
    Mock::given(method("GET"))
        .and(header("authorization", "Bearer ready"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "No."})))
        .expect(1)
        .mount(&server)
        .await;
    let error = repo.pull_request(7).await.unwrap_err();
    assert!(!format!("{error:?}").contains("ready"), "{error:?}");
}

#[tokio::test]
async fn file_content_is_asked_for_in_one_format() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/web/git/blobs/abc"))
        .respond_with(ResponseTemplate::new(200).set_body_string("text"))
        .mount(&server)
        .await;

    let content = repo.file_content("abc").await.unwrap();

    assert_eq!(content.as_deref(), Some("text"));
    let requests = server.received_requests().await.unwrap();
    let formats: Vec<_> = requests
        .last()
        .unwrap()
        .headers
        .get_all("accept")
        .iter()
        .collect();
    assert_eq!(formats, ["application/vnd.github.raw+json"]);
}

#[tokio::test]
async fn a_rate_limit_without_headers_is_recognized() {
    let server = MockServer::start().await;
    let message = "You have exceeded a secondary rate limit. Please wait a few minutes.";
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"message": message})))
        .mount(&server)
        .await;
    let app = GitHubApp::new(server.uri(), "client", &private_key().unwrap()).unwrap();

    let result = app
        .repo(InstallationId(5), "acme/web".parse().unwrap())
        .await;

    assert!(matches!(result, Err(GitHubError::RateLimited { .. })));
}

#[tokio::test]
async fn only_people_who_can_push_count_as_writers() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let collaborators = "/repos/acme/web/collaborators";
    for (login, permission) in [
        ("boss", "admin"),
        ("dev", "write"),
        ("reader", "read"),
        ("stranger", "none"),
    ] {
        let url = format!("{collaborators}/{login}/permission");
        answer(&server, &url, json!({"permission": permission})).await;
    }
    for (login, may_write) in [
        ("boss", true),
        ("dev", true),
        ("reader", false),
        ("stranger", false),
        ("nobody", false),
    ] {
        assert_eq!(repo.can_write(login).await.unwrap(), may_write, "{login}");
    }
    let before = server.received_requests().await.unwrap().len();
    for odd in ["", "..", "a/b", "dependabot[bot]", "x?y"] {
        assert!(!repo.can_write(odd).await.unwrap(), "{odd}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), before);

    // Being unable to ask must not pass for an answer.
    Mock::given(path(format!("{collaborators}/hidden/permission")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"message": "no"})))
        .mount(&server)
        .await;
    assert!(repo.can_write("hidden").await.is_err());
}

#[tokio::test]
async fn the_default_branch_is_read_without_knowing_its_name() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let get = |url: &str| Mock::given(method("GET")).and(path(url.to_owned()));
    get("/repos/acme/web/commits")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"sha": "c1"}])))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    assert_eq!(repo.default_commit().await.unwrap().as_deref(), Some("c1"));
    get("/repos/acme/web/commits")
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({"message": "Empty."})))
        .mount(&server)
        .await;
    assert_eq!(repo.default_commit().await.unwrap(), None);

    get("/repos/acme/web/contents/docs/a%20b%23")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"path": "docs/a b#/AGENTS.md", "sha": "s1", "type": "file"},
        ])))
        .mount(&server)
        .await;
    let entries = repo.folder("docs/a b#").await.unwrap();
    assert_eq!(entries[0].path, "docs/a b#/AGENTS.md");
    assert_eq!(entries[0].sha, "s1");
    get("/repos/acme/web/contents/gone")
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"message": "Not Found"})))
        .mount(&server)
        .await;
    assert!(repo.folder("gone").await.unwrap().is_empty());
    let file = json!({"path": "now-a-file", "sha": "s2", "type": "file", "content": ""});
    get("/repos/acme/web/contents/now-a-file")
        .respond_with(ResponseTemplate::new(200).set_body_json(file))
        .mount(&server)
        .await;
    assert!(repo.folder("now-a-file").await.unwrap().is_empty());
}

fn pull(head: &str, base: &str, files: usize) -> Value {
    json!({"head": {"sha": head}, "base": {"sha": "base1", "ref": base}, "changed_files": files})
}

async fn answer(server: &MockServer, url: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(url))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn changed(names: impl IntoIterator<Item = String>) -> Value {
    let files = names.into_iter().map(|name| {
        json!({"filename": name, "status": "modified", "sha": "s", "changes": 2,
               "patch": "@@ -1 +1 @@\n-a\n+b"})
    });
    files.collect()
}

#[tokio::test]
async fn the_newest_commit_has_the_files_of_the_pull_request() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    answer(&server, "/repos/acme/web/pulls/7", pull("new", "main", 5)).await;
    let files = "/repos/acme/web/pulls/7/files";
    answers(&server, files, "1", changed(["a.py".into()])).await;

    let changes = repo.changes_at(7, "new", "main").await.unwrap();

    assert_eq!(changes.files[0].diff.path, "a.py");
    assert!(
        changes.is_cut_off,
        "GitHub counted more files than it listed"
    );
}

#[tokio::test]
async fn an_older_commit_or_another_base_is_compared() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    answer(&server, "/repos/acme/web/pulls/7", pull("new", "main", 1)).await;
    let base = "/repos/acme/web/compare/base1...old";
    let few = json!({"files": changed(["old.py".into()])});
    answer(&server, base, few).await;
    let other = "/repos/acme/web/compare/release%231...new";
    let many = json!({"files": changed((0..300).map(|index| format!("{index}.py")))});
    answer(&server, other, many).await;

    let old = repo.changes_at(7, "old", "main").await.unwrap();
    assert_eq!(old.files[0].diff.path, "old.py");
    assert!(!old.is_cut_off);
    let moved = repo.changes_at(7, "new", "release#1").await.unwrap();
    assert!(moved.is_cut_off, "a comparison ends at 300 files");
    let gone = repo.changes_at(7, "gone", "main").await.unwrap_err();
    assert!(gone.is_not_found());
}

#[tokio::test]
async fn lists_the_folders_of_the_default_branch_at_every_depth() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let commits = json!([{"sha": "c0ffee"}]);
    answer(&server, "/repos/acme/web/commits", commits).await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/web/git/trees/c0ffee"))
        .and(query_param("recursive", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sha": "c0ffee",
            "tree": [
                {"path": "README.md", "type": "blob"},
                {"path": "src", "type": "tree"},
                {"path": "src/api", "type": "tree"},
                {"path": "src/api/pay.py", "type": "blob"},
                {"path": "vendored", "type": "commit"},
            ],
            "truncated": false,
        })))
        .mount(&server)
        .await;
    assert_eq!(repo.all_folders().await.unwrap(), ["src", "src/api"]);
}

fn packed(content: &[u8]) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(content).unwrap();
    packed.finish().unwrap()
}

#[tokio::test]
async fn the_list_of_files_is_downloaded_compressed() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let tree = json!({"tree": [{"path": "a.py", "type": "blob", "sha": "s"}]}).to_string();
    let response = ResponseTemplate::new(200)
        .insert_header("content-encoding", "gzip")
        .set_body_raw(packed(tree.as_bytes()), "application/json");
    Mock::given(method("GET"))
        .and(path("/repos/acme/web/git/trees/c0ffee"))
        .and(header("accept-encoding", "gzip"))
        .respond_with(response)
        .mount(&server)
        .await;

    let versions = repo.versions("c0ffee", |_| true).await.unwrap();

    assert!(versions.is_complete);
    assert_eq!(versions.files.len(), 1);
}

#[tokio::test]
async fn an_archive_is_unpacked_only_once() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let mut archive = tar::Builder::new(Vec::new());
    let mut entry = tar::Header::new_gnu();
    entry.set_size(4);
    archive
        .append_data(&mut entry, "acme-web-c0ffee/a.py", &b"text"[..])
        .unwrap();
    // GitHub names no encoding for it, because the file itself is a compressed one.
    let archive = packed(&archive.into_inner().unwrap());
    Mock::given(method("GET"))
        .and(path("/repos/acme/web/tarball/c0ffee"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(archive, "application/x-gzip"))
        .mount(&server)
        .await;
    let limits = ArchiveLimits {
        compressed_bytes: 10_000,
        unpacked_bytes: 100_000,
        file_bytes: 1_000,
        files: 10,
        kept_bytes: 1_000,
    };

    let files = repo.source_files("c0ffee", limits, |_| true).await.unwrap();

    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a.py");
    assert_eq!(files[0].content, "text");
}

fn line_comment(id: i64, replies_to: Option<i64>, login: &str) -> Value {
    let kind = if login.ends_with("[bot]") {
        "Bot"
    } else {
        "User"
    };
    json!({
        "id": id, "in_reply_to_id": replies_to, "body": format!("text {id}"),
        "user": {"login": login, "type": kind}, "created_at": "2026-01-02T00:00:00Z",
        "pull_request_url": "https://api.github.com/repos/acme/web/pulls/7",
    })
}

#[tokio::test]
async fn reads_only_the_conversation_of_a_comment_and_replies_to_its_first_one() {
    let server = MockServer::start().await;
    let repo = repo(&server).await;
    let mut deleted_account = line_comment(5, Some(1), "x");
    deleted_account["user"] = json!(null);
    let listed = json!([
        line_comment(1, None, "app[bot]"),
        line_comment(2, None, "app[bot]"),
        line_comment(3, Some(2), "kim"),
        line_comment(4, Some(1), "dana"),
        deleted_account,
        // Its first comment was deleted.
        line_comment(7, Some(6), "kim"),
    ]);
    answers(&server, "/repos/acme/web/pulls/7/comments", "1", listed).await;
    let thread = repo.review_thread(7, CommentId(4)).await.unwrap();
    let shown: Vec<_> = thread
        .iter()
        .map(|comment| (comment.id.0, comment.author.as_str(), comment.is_bot))
        .collect();
    assert_eq!(
        shown,
        [(1, "app[bot]", true), (4, "dana", false), (5, "", false)]
    );
    for gone in [7, 9] {
        assert_eq!(repo.review_thread(7, CommentId(gone)).await.unwrap(), []);
    }
    let all = repo.code_comments(7).await.unwrap();
    let firsts: Vec<_> = all.iter().map(|own| (own.id.0, own.first.0)).collect();
    assert_eq!(firsts, [(1, 1), (2, 2), (3, 2), (4, 1), (5, 1), (7, 6)]);

    Mock::given(method("POST"))
        .and(path("/repos/acme/web/pulls/7/comments/1/replies"))
        .and(body_partial_json(json!({"body": "Yes."})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 8})))
        .expect(1)
        .mount(&server)
        .await;
    let posted = repo.reply(7, CommentId(1), "Yes.").await.unwrap();
    assert_eq!(posted, CommentId(8));
}

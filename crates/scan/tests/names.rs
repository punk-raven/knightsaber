//! What the check for packages that do not exist reports, asks and keeps to itself.

#![expect(clippy::unwrap_used, reason = "a panic is how a test helper fails")]

use std::collections::HashMap;

use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use knightsaber_scan::{
    FileTexts, NoText, PrivateNames, ProgramReport, Registries, Side, Unseen, check_names,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Default)]
struct Repo {
    old: HashMap<&'static str, String>,
    new: HashMap<&'static str, String>,
}

impl FileTexts for Repo {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        let side = if side == Side::Old {
            &self.old
        } else {
            &self.new
        };
        Ok(side.get(path).cloned())
    }

    async fn files(&self) -> Result<Vec<String>, NoText> {
        Ok(self.new.keys().map(|path| (*path).to_owned()).collect())
    }
}

impl Repo {
    fn with(mut self, path: &'static str, text: &str) -> Self {
        self.new.insert(path, text.into());
        self
    }

    fn before(mut self, path: &'static str, text: &str) -> Self {
        self.old.insert(path, text.into());
        self
    }

    async fn check(&self, server: &MockServer) -> ProgramReport {
        let files = self.new.keys().map(|path| FileDiff {
            old_path: (*path).into(),
            path: (*path).into(),
            status: if self.old.contains_key(path) {
                FileStatus::Modified
            } else {
                FileStatus::Added
            },
            kind: PatchKind::Text,
            hunks: Vec::new(),
        });
        let files: Vec<FileDiff> = files.collect();
        let at = server.uri();
        let registries = Registries::at(&at, &at, &at).unwrap();
        let private = PrivateNames::new(["@acme/*"]).unwrap();
        check_names(&files, self, &private, &registries).await
    }
}

/// Has the pages that are listed, and answers 404 to everything else.
async fn registry(pages: &[&str]) -> MockServer {
    let server = MockServer::start().await;
    for page in pages {
        Mock::given(path(*page))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
    }
    server
}

fn titles(report: &ProgramReport) -> Vec<(&str, Option<u32>)> {
    let own = report.findings.iter();
    let mut own: Vec<_> = own.map(|own| (&*own.title, own.line)).collect();
    own.sort_unstable();
    own
}

#[tokio::test]
async fn an_invented_package_and_an_invented_version_are_told() {
    let server = registry(&["/react", "/react/18.2.0", "/vue"]).await;
    let old = "{\"dependencies\": {\n\"gone-since\": \"1.0.0\"}}";
    let new = "{\"dependencies\": {\n\"gone-since\": \"1.0.0\",\n\"react\": \"18.2.0\",\n\
               \"vue\": \"99.0.0\",\n\"react-easy-magic\": \"^1.0.0\",\n\"@acme/ui\": \"1.0.0\",\n\
               \"@other/ui\": \"^1.0.0\"}}";
    let repo = Repo::default()
        .before("package.json", old)
        .with("package.json", new);
    let report = repo.check(&server).await;
    assert_eq!(
        titles(&report),
        [
            ("The package `react-easy-magic` does not exist", Some(5)),
            ("`@other/ui` is not on npm, or it is private", Some(7)),
            ("`vue` has no such version", Some(4)),
        ]
    );
    assert!(report.is_complete());
    let uncertain = report.findings.iter().filter(|own| own.uncertain);
    assert_eq!(uncertain.count(), 1);
    let asked = server.received_requests().await.unwrap();
    let asked: Vec<&str> = asked.iter().map(|own| own.url.path()).collect();
    assert!(
        !asked
            .iter()
            .any(|own| own.contains("acme") || own.contains("gone")),
        "{asked:?}"
    );
}

#[tokio::test]
async fn a_package_of_the_same_repository_does_not_have_to_be_published() {
    let server = registry(&[]).await;
    let repo = Repo::default()
        .with(
            "web/package.json",
            r#"{"name": "web", "dependencies": {"shop-ui": "1.0.0"}}"#,
        )
        .with("ui/package.json", r#"{"name": "shop-ui"}"#);
    assert_eq!(titles(&repo.check(&server).await), []);
}

#[tokio::test]
async fn a_private_registry_is_never_named_to_the_public_one() {
    let server = registry(&[]).await;
    let repo = Repo::default()
        .with(
            "package.json",
            r#"{"dependencies": {"secret-core": "1.0.0"}}"#,
        )
        .with(".npmrc", "registry=https://npm.acme.test/");
    let report = repo.check(&server).await;
    assert_eq!(titles(&report), []);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_python_package_that_can_come_from_elsewhere_is_not_named() {
    let index = "--extra-index-url https://pip.acme.test\n";
    let project = "[project]\ndependencies = [\"acme-core==1\"]\n";
    let uv = "[[tool.uv.index]]\nurl = \"https://pip.acme.test\"\n";
    let repos = [
        Repo::default().with("requirements.txt", &format!("{index}acme-core==1")),
        // The file itself names no source, but the one that includes it does.
        Repo::default()
            .with("requirements.txt", "acme-core==1")
            .with(
                "deploy/requirements.txt",
                &format!("{index}-r ../requirements.txt"),
            ),
        Repo::default().with("pyproject.toml", &format!("{project}{uv}")),
        Repo::default()
            .with("libs/a/pyproject.toml", project)
            .with("pyproject.toml", uv),
        Repo::default()
            .with("pyproject.toml", project)
            .with("uv.toml", "index-url = \"https://pip.acme.test\""),
        Repo::default()
            .with("pyproject.toml", project)
            .with("requirements.txt", index),
    ];
    for repo in repos {
        let server = registry(&[]).await;
        assert_eq!(titles(&repo.check(&server).await), []);
        assert!(server.received_requests().await.unwrap().is_empty());
    }
    let server = registry(&[]).await;
    let repo = Repo::default()
        .with("requirements.txt", "acme-core==1")
        .with("dev-requirements.txt", "-r requirements.txt\n");
    assert_eq!(titles(&repo.check(&server).await).len(), 1);
}

#[tokio::test]
async fn python_and_rust_are_asked_in_their_own_way() {
    let server = registry(&["/pypi/requests/2.31.0/json", "/simple/flask-login/"]).await;
    let index =
        "{\"name\":\"serde\",\"vers\":\"1.0.200\"}\n{\"name\":\"serde\",\"vers\":\"1.0.219\"}\n";
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string(index))
        .mount(&server)
        .await;
    let repo = Repo::default()
        .with(
            "requirements.txt",
            "requests==2.31.0\nFlask_Login\nflask-magic-login\n",
        )
        .with("a/Cargo.toml", "[dependencies]\nserde = \"1.0.219\"\n")
        .with(
            "b/Cargo.toml",
            "[dependencies]\nserde = \"3\"\nserde_magic = \"1\"\n",
        );
    assert_eq!(
        titles(&repo.check(&server).await),
        [
            ("The package `flask-magic-login` does not exist", Some(3)),
            ("The package `serde_magic` does not exist", Some(3)),
            ("`serde` has no such version", Some(2)),
        ]
    );
}

#[tokio::test]
async fn no_answer_is_a_gap_and_no_finding() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let repo = Repo::default().with("package.json", r#"{"dependencies": {"react": "18.2.0"}}"#);
    let report = repo.check(&server).await;
    assert_eq!(titles(&report), []);
    assert_eq!(report.not_checked, [Unseen::File("package.json".into())]);
}

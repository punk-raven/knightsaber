#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use knightsaber_core::finding::Severity;
use knightsaber_scan::{
    FileTexts, FindingKind, NoText, NotChecked, Osv, PackageReport, PrivateNames, ScanFinding,
    Side, Unchecked, WhyNotChecked, check_packages,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// The files of a repository before and after a pull request.
#[derive(Default)]
struct Repo {
    old: HashMap<String, String>,
    new: HashMap<String, String>,
    broken: Vec<&'static str>,
}

impl Repo {
    fn changing(path: &str, old: &str, new: &str) -> Self {
        Self::default().with(path, old, new)
    }

    /// An empty text stands for a missing file.
    fn with(mut self, path: &str, old: &str, new: &str) -> Self {
        for (side, text) in [(&mut self.old, old), (&mut self.new, new)] {
            if !text.is_empty() {
                side.insert(path.into(), text.into());
            }
        }
        self
    }

    fn files(&self) -> Vec<FileDiff> {
        let mut paths: Vec<&String> = self.old.keys().chain(self.new.keys()).collect();
        paths.sort();
        paths.dedup();
        let files = paths.into_iter().map(|path| FileDiff {
            old_path: path.clone(),
            path: path.clone(),
            status: match (self.old.contains_key(path), self.new.contains_key(path)) {
                (false, _) => FileStatus::Added,
                (_, false) => FileStatus::Deleted,
                _ => FileStatus::Modified,
            },
            kind: PatchKind::TooLarge,
            hunks: Vec::new(),
        });
        files.collect()
    }

    async fn check(&self, osv: &Osv) -> PackageReport {
        self.check_without(osv, &PrivateNames::default()).await
    }

    async fn check_without(&self, osv: &Osv, private: &PrivateNames) -> PackageReport {
        let files = self.files();
        check_packages(&files, self, private, osv).await
    }
}

impl FileTexts for Repo {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        if self.broken.contains(&path) {
            return Err(NoText::Failed);
        }
        let side = match side {
            Side::Old => &self.old,
            Side::New => &self.new,
        };
        Ok(side.get(path).cloned())
    }

    async fn files(&self) -> Result<Vec<String>, NoText> {
        Ok(self.new.keys().cloned().collect())
    }
}

/// Behaves like OSV for a few made-up advisories.
struct FakeOsv {
    server: MockServer,
    osv: Osv,
}

/// The package, its affected versions, and what OSV says about them.
type Known = (&'static str, &'static [&'static str], Value);

impl FakeOsv {
    async fn new(known: Vec<Known>) -> Self {
        let server = MockServer::start().await;
        let answers: Vec<_> = known
            .iter()
            .map(|(name, versions, record)| (*name, *versions, record["id"].clone()))
            .collect();
        let batch = move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let results = body["queries"].as_array().unwrap().iter().map(|query| {
                let affected = answers.iter().filter(|(name, versions, _)| {
                    query["package"]["name"] == *name
                        && versions.iter().any(|version| query["version"] == *version)
                });
                let vulns = affected.map(|(_, _, id)| json!({"id": id, "modified": "2026"}));
                json!({"vulns": vulns.collect::<Vec<_>>()})
            });
            let results: Vec<_> = results.collect();
            ResponseTemplate::new(200).set_body_json(json!({"results": results}))
        };
        Mock::given(method("POST"))
            .and(path("/v1/querybatch"))
            .respond_with(batch)
            .mount(&server)
            .await;
        for (_, _, record) in known {
            Mock::given(method("GET"))
                .and(path(format!(
                    "/v1/vulns/{}",
                    record["id"].as_str().unwrap()
                )))
                .respond_with(ResponseTemplate::new(200).set_body_json(record))
                .mount(&server)
                .await;
        }
        let osv = Osv::at(&server.uri()).unwrap();
        Self { server, osv }
    }

    /// Everything that was sent about packages.
    async fn asked(&self) -> Vec<Value> {
        let requests = self.server.received_requests().await.unwrap();
        let batches = requests.iter().filter(|request| request.method == "POST");
        let queries = batches.flat_map(|request| {
            let body: Value = request.body_json().unwrap();
            body["queries"].as_array().unwrap().clone()
        });
        queries.collect()
    }

    async fn names(&self) -> Vec<String> {
        let asked = self.asked().await;
        let names = asked.iter().map(|query| {
            let name = query["package"]["name"].as_str().unwrap();
            format!("{name} {}", query["version"].as_str().unwrap())
        });
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }
}

fn record(id: &str, ecosystem: &str, name: &str, severity: &str, fixed: Option<&str>) -> Value {
    let mut events = vec![json!({"introduced": "0"})];
    events.extend(fixed.map(|fixed| json!({"fixed": fixed})));
    json!({
        "id": id,
        "summary": format!("A hole in {name}"),
        "affected": [{
            "package": {"ecosystem": ecosystem, "name": name},
            "ranges": [{"type": "SEMVER", "events": events}],
        }],
        "database_specific": {"severity": severity},
    })
}

/// The package that every lock file below contains in version 1.0.0.
async fn osv_with_hole(ecosystem: &str, name: &'static str) -> FakeOsv {
    let record = record(
        "GHSA-aaaa-bbbb-cccc",
        ecosystem,
        name,
        "HIGH",
        Some("1.2.0"),
    );
    FakeOsv::new(vec![(name, &["1.0.0"], record)]).await
}

fn only(report: &PackageReport) -> &ScanFinding {
    assert_eq!(report.findings.len(), 1, "{report:#?}");
    &report.findings[0]
}

const NPM: &str = r#"{
  "name": "shop",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "shop",
      "dependencies": { "left-pad": "^1.0.0", "ui": "npm:real-ui@1" }
    },
    "apps/web": {
      "version": "9.9.9"
    },
    "node_modules/web": {
      "resolved": "apps/web",
      "link": true
    },
    "node_modules/left-pad": {
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/left-pad/-/left-pad-1.0.0.tgz"
    },
    "node_modules/ui": {
      "name": "real-ui",
      "version": "1.1.0",
      "resolved": "https://registry.npmjs.org/real-ui/-/real-ui-1.1.0.tgz"
    },
    "node_modules/ui/node_modules/@acme/deep": {
      "version": "2.0.0",
      "resolved": "https://registry.npmjs.org/@acme/deep/-/deep-2.0.0.tgz",
      "dev": true
    },
    "node_modules/inner": {
      "version": "3.0.0",
      "resolved": "https://npm.acme.test/inner/-/inner-3.0.0.tgz"
    },
    "node_modules/from-git": {
      "version": "4.0.0",
      "resolved": "git+ssh://git@github.com/acme/from-git.git#abc"
    }
  }
}
"#;

const NPM_1: &str = r#"{
  "lockfileVersion": 1,
  "dependencies": {
    "parent": {
      "version": "5.0.0",
      "resolved": "https://registry.npmjs.org/parent/-/parent-5.0.0.tgz",
      "requires": {
        "left-pad": "^1.0.0"
      },
      "dependencies": {
        "left-pad": {
          "version": "1.0.0",
          "resolved": "https://registry.npmjs.org/left-pad/-/left-pad-1.0.0.tgz",
          "dev": true
        }
      }
    },
    "from-git": {
      "version": "git+ssh://git@github.com/acme/from-git.git#abc"
    }
  }
}
"#;

const YARN: &str = r#"# THIS IS AN AUTOGENERATED FILE. DO NOT EDIT THIS FILE DIRECTLY.
# yarn lockfile v1


"@acme/deep@^2.0.0":
  version "2.0.0"
  resolved "https://registry.yarnpkg.com/@acme/deep/-/deep-2.0.0.tgz#abc"

left-pad@^1.0.0, left-pad@~1.0:
  version "1.0.0"
  resolved "https://registry.yarnpkg.com/left-pad/-/left-pad-1.0.0.tgz#abc"
  dependencies:
    other "^1.0.0"

"alias@npm:real-ui@1":
  version "1.1.0"
  resolved "https://registry.yarnpkg.com/real-ui/-/real-ui-1.1.0.tgz#abc"

"inner@^3.0.0":
  version "3.0.0"
  resolved "https://npm.acme.test/inner/-/inner-3.0.0.tgz#abc"

"local@file:../local":
  version "0.0.1"
"#;

const YARN_MODERN: &str = r#"__metadata:
  version: 8

"@acme/deep@npm:^2.0.0":
  version: 2.0.0
  resolution: "@acme/deep@npm:2.0.0"
  languageName: node
  linkType: hard

"left-pad@npm:^1.0.0, left-pad@npm:~1.0":
  version: 1.0.0
  resolution: "left-pad@npm:1.0.0"
  dependencies:
    other: "npm:^1.0.0"

"alias@npm:real-ui@1":
  version: 1.1.0
  resolution: "real-ui@npm:1.1.0"

"shop@workspace:.":
  version: 0.0.0-use.local
  resolution: "shop@workspace:."
  dependencies:
    left-pad: "npm:^1.0.0"
    "@acme/other": "npm:^1.0.0"

"patched@patch:patched@npm%3A1.0.0#./a.patch":
  version: 1.0.0
  resolution: "patched@patch:patched@npm%3A1.0.0#./a.patch::version=1.0.0"
"#;

const PNPM: &str = "lockfileVersion: '9.0'

settings:
  autoInstallPeers: true

importers:

  .:
    dependencies:
      '@acme/deep':
        specifier: ^2.0.0
        version: 2.0.0(react@18.0.0)
      local:
        specifier: link:../local
        version: link:../local
    devDependencies:
      tool:
        specifier: ^6.0.0
        version: 6.0.0

packages:

  '@acme/deep@2.0.0':
    resolution: {integrity: sha512-abc}
    peerDependencies:
      react: '*'

  left-pad@1.0.0:
    resolution: {integrity: sha512-abc}

  tool@6.0.0:
    resolution: {integrity: sha512-abc}

  real-ui@1.1.0:
    resolution: {integrity: sha512-abc}

  from-git@https://codeload.github.com/acme/from-git/tar.gz/abc:
    resolution: {tarball: https://codeload.github.com/acme/from-git/tar.gz/abc}
    version: 4.0.0

  inner@3.0.0:
    resolution: {integrity: sha512-abc, tarball: https://npm.acme.test/inner-3.0.0.tgz}

snapshots:

  '@acme/deep@2.0.0(react@18.0.0)':
    dependencies:
      real-ui: 1.1.0

  tool@6.0.0:
    dependencies:
      left-pad: 1.0.0
";

const PNPM_5: &str = "lockfileVersion: 5.4

specifiers:
  tool: ^6.0.0

devDependencies:
  tool: 6.0.0_react@17.0.0

packages:

  /@acme/deep/2.0.0:
    resolution: {integrity: sha512-abc}
    dev: true

  /left-pad/1.0.0:
    resolution: {integrity: sha512-abc}
    engines: {node: '>=8'}
    dev: true

  /tool/6.0.0_react@17.0.0:
    resolution: {integrity: sha512-abc}
    dependencies:
      left-pad: 1.0.0
    dev: true

  npm.acme.test/inner/3.0.0:
    resolution: {integrity: sha512-abc}
    dev: false
";

const BUN: &str = r#"{
  "lockfileVersion": 1,
  "workspaces": {
    "": {
      "name": "shop",
      "devDependencies": {
        "tool": "^6.0.0",
      },
    },
  },
  "packages": {
    "tool": ["tool@6.0.0", "", { "dependencies": { "left-pad": "^1.0.0" } }, "sha512-abc=="],

    "left-pad": ["left-pad@0.9.0", "", {}, "sha512-abc=="],

    "tool/left-pad": ["left-pad@1.0.0", "", {}, "sha512-abc=="],

    "web": ["web@workspace:apps/web"],

    "inner": ["inner@3.0.0", "https://npm.acme.test/inner/-/inner-3.0.0.tgz", {}, "sha512-abc=="],

    "from-git": ["from-git@github:acme/from-git#abc", {}, "acme-from-git-abc"],
  }
}
"#;

const UV: &str = r#"version = 1
requires-python = ">=3.12"

[[package]]
name = "shop"
version = "0.1.0"
source = { virtual = "." }
dependencies = [
    { name = "tool" },
]

[package.dev-dependencies]
dev = [
    { name = "Left.Pad" },
]

[[package]]
name = "left-pad"
version = "1.0.0"
source = { registry = "https://pypi.org/simple" }

[[package]]
name = "tool"
version = "6.0.0"
source = { registry = "https://pypi.org/simple" }
dependencies = [
    { name = "inner", marker = "sys_platform == 'linux'" },
]

[[package]]
name = "inner"
version = "3.0.0"
source = { registry = "https://pypi.acme.test/simple" }

[[package]]
name = "from-git"
version = "4.0.0"
source = { git = "https://github.com/acme/from-git?rev=abc#abc" }
"#;

const POETRY: &str = r#"[[package]]
name = "Left_Pad"
version = "1.0.0"
description = "Pads"
optional = false
python-versions = ">=3.8"
groups = ["dev"]
files = [
    {file = "left_pad-1.0.0.tar.gz", hash = "sha256:abc"},
]

[[package]]
name = "inner"
version = "3.0.0"
groups = ["main"]

[package.source]
type = "legacy"
url = "https://pypi.acme.test/simple"
reference = "acme"

[metadata]
lock-version = "2.1"
"#;

const PIPFILE: &str = r#"{
    "_meta": {
        "sources": [
            {"name": "pypi", "url": "https://pypi.org/simple", "verify_ssl": true},
            {"name": "acme", "url": "https://pypi.acme.test/simple", "verify_ssl": true}
        ]
    },
    "default": {
        "inner": {
            "index": "acme",
            "version": "==3.0.0"
        },
        "unknown-source": {
            "version": "==3.0.0"
        }
    },
    "develop": {
        "left-pad": {
            "hashes": [
                "sha256:abc"
            ],
            "index": "pypi",
            "version": "==1.0.0"
        }
    }
}
"#;

const REQUIREMENTS: &str = "# made by hand
-r base.txt
--index-url https://pypi.org/simple

left_pad[extra]==1.0.0 ; python_version >= '3.8' \\
    --hash=sha256:abc
    # via tool
tool>=6
wild==1.*
from-git @ git+https://github.com/acme/from-git
-e ./local
./other/folder
";

const CARGO: &str = r#"version = 4

[[package]]
name = "shop"
version = "0.1.0"
dependencies = [
 "left-pad 1.0.0",
]

[[package]]
name = "left-pad"
version = "0.9.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "left-pad"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"

[[package]]
name = "inner"
version = "3.0.0"
source = "registry+https://cargo.acme.test/index"

[[package]]
name = "from-git"
version = "4.0.0"
source = "git+https://github.com/acme/from-git#abc"
"#;

const GO_MOD: &str = "module github.com/acme/shop

go 1.22

require (
	example.org/left-pad v1.0.0 // indirect; pinned for a fix
	example.org/old v1.0.0
	example.org/local v1.0.0
)

require example.org/tool v6.0.0

replace example.org/old v1.0.0 => example.org/fork v1.5.0

replace example.org/local => ../local
";

const GO_SUM: &str = "example.org/left-pad v0.9.0 h1:abc=
example.org/left-pad v0.9.0/go.mod h1:abc=
example.org/left-pad v1.0.0 h1:abc=
example.org/left-pad v1.0.0/go.mod h1:abc=
example.org/tool v7.0.0/go.mod h1:abc=
";

/// How the finding for the package of each file should look.
struct Expected {
    path: &'static str,
    text: &'static str,
    ecosystem: &'static str,
    name: &'static str,
    /// What the line of the finding contains.
    line: &'static str,
    usage: &'static str,
    severity: Severity,
    asked: &'static [&'static str],
    left_out: usize,
}

const BY_ANOTHER_FOR_DEVELOPMENT: &str = "Another package brings it in, and only for development.";

#[tokio::test]
async fn every_lock_file_is_understood() {
    let cases = [
        Expected {
            path: "package-lock.json",
            text: NPM,
            ecosystem: "npm",
            name: "left-pad",
            line: "\"version\": \"1.0.0\"",
            usage: "The project asks for it directly.",
            severity: Severity::MustFix,
            asked: &["@acme/deep 2.0.0", "left-pad 1.0.0", "real-ui 1.1.0"],
            left_out: 3,
        },
        Expected {
            path: "old/package-lock.json",
            text: NPM_1,
            ecosystem: "npm",
            name: "left-pad",
            line: "\"version\": \"1.0.0\"",
            usage: "It is only used for development.",
            severity: Severity::ShouldFix,
            asked: &["left-pad 1.0.0", "parent 5.0.0"],
            left_out: 1,
        },
        Expected {
            path: "yarn.lock",
            text: YARN,
            ecosystem: "npm",
            name: "left-pad",
            line: "version \"1.0.0\"",
            usage: "",
            severity: Severity::MustFix,
            asked: &["@acme/deep 2.0.0", "left-pad 1.0.0", "real-ui 1.1.0"],
            left_out: 2,
        },
        Expected {
            path: "web/yarn.lock",
            text: YARN_MODERN,
            ecosystem: "npm",
            name: "left-pad",
            line: "version: 1.0.0",
            usage: "The project asks for it directly.",
            severity: Severity::MustFix,
            asked: &["@acme/deep 2.0.0", "left-pad 1.0.0", "real-ui 1.1.0"],
            left_out: 2,
        },
        Expected {
            path: "pnpm-lock.yaml",
            text: PNPM,
            ecosystem: "npm",
            name: "left-pad",
            line: "left-pad@1.0.0:",
            usage: BY_ANOTHER_FOR_DEVELOPMENT,
            severity: Severity::ShouldFix,
            asked: &[
                "@acme/deep 2.0.0",
                "left-pad 1.0.0",
                "real-ui 1.1.0",
                "tool 6.0.0",
            ],
            left_out: 2,
        },
        Expected {
            path: "old/pnpm-lock.yaml",
            text: PNPM_5,
            ecosystem: "npm",
            name: "left-pad",
            line: "/left-pad/1.0.0:",
            usage: BY_ANOTHER_FOR_DEVELOPMENT,
            severity: Severity::ShouldFix,
            asked: &["@acme/deep 2.0.0", "left-pad 1.0.0", "tool 6.0.0"],
            left_out: 1,
        },
        Expected {
            path: "bun.lock",
            text: BUN,
            ecosystem: "npm",
            name: "left-pad",
            line: "\"tool/left-pad\"",
            usage: BY_ANOTHER_FOR_DEVELOPMENT,
            severity: Severity::ShouldFix,
            asked: &["left-pad 0.9.0", "left-pad 1.0.0", "tool 6.0.0"],
            left_out: 3,
        },
        Expected {
            path: "uv.lock",
            text: UV,
            ecosystem: "PyPI",
            name: "left-pad",
            line: "version = \"1.0.0\"",
            usage: "The project asks for it directly, and only for development.",
            severity: Severity::ShouldFix,
            asked: &["left-pad 1.0.0", "tool 6.0.0"],
            left_out: 3,
        },
        Expected {
            path: "poetry.lock",
            text: POETRY,
            ecosystem: "PyPI",
            name: "left-pad",
            line: "version = \"1.0.0\"",
            usage: "It is only used for development.",
            severity: Severity::ShouldFix,
            asked: &["left-pad 1.0.0"],
            left_out: 1,
        },
        Expected {
            path: "Pipfile.lock",
            text: PIPFILE,
            ecosystem: "PyPI",
            name: "left-pad",
            line: "\"version\": \"==1.0.0\"",
            usage: "It is only used for development.",
            severity: Severity::ShouldFix,
            asked: &["left-pad 1.0.0"],
            left_out: 2,
        },
        Expected {
            path: "requirements/prod.txt",
            text: REQUIREMENTS,
            ecosystem: "PyPI",
            name: "left-pad",
            line: "left_pad[extra]==1.0.0",
            usage: "",
            severity: Severity::MustFix,
            asked: &["left-pad 1.0.0"],
            left_out: 3,
        },
        Expected {
            path: "Cargo.lock",
            text: CARGO,
            ecosystem: "crates.io",
            name: "left-pad",
            line: "version = \"1.0.0\"",
            usage: "The project asks for it directly.",
            severity: Severity::MustFix,
            asked: &["left-pad 0.9.0", "left-pad 1.0.0"],
            left_out: 3,
        },
        Expected {
            path: "go.mod",
            text: GO_MOD,
            ecosystem: "Go",
            name: "example.org/left-pad",
            line: "example.org/left-pad v1.0.0",
            usage: "Another package brings it in.",
            severity: Severity::MustFix,
            asked: &[
                "example.org/fork v1.5.0",
                "example.org/left-pad v1.0.0",
                "example.org/tool v6.0.0",
            ],
            left_out: 1,
        },
        Expected {
            path: "go.sum",
            text: GO_SUM,
            ecosystem: "Go",
            name: "example.org/left-pad",
            line: "example.org/left-pad v1.0.0 h1",
            usage: "",
            severity: Severity::MustFix,
            asked: &["example.org/left-pad v1.0.0"],
            left_out: 0,
        },
    ];
    for case in cases {
        let path = case.path;
        let fake = FakeOsv::new(vec![(
            case.name,
            &["1.0.0", "v1.0.0"],
            record(
                "GHSA-aaaa-bbbb-cccc",
                case.ecosystem,
                case.name,
                "HIGH",
                Some("1.2.0"),
            ),
        )])
        .await;
        let report = Repo::changing(path, "", case.text)
            .with("requirements/base.txt", "# empty", "# empty")
            .check(&fake.osv)
            .await;
        assert_eq!(fake.names().await, case.asked, "{path}");
        assert_eq!(report.left_out, case.left_out, "{path}");
        assert_eq!(report.checked, case.asked.len(), "{path}");
        assert_eq!(report.not_checked, [], "{path}");

        let found = only(&report);
        let line = found.line.unwrap() as usize;
        let line = case.text.lines().nth(line - 1).unwrap();
        assert!(line.contains(case.line), "{path}: {line}");
        assert_eq!(found.severity, case.severity, "{path}");
        let text = &found.explanation;
        assert!(text.contains(case.usage), "{path}: {text}");
        if case.usage.is_empty() {
            assert!(!text.contains("brings it in"), "{path}: {text}");
        }
        assert!(
            text.contains("Use version 1.2.0 or a later one."),
            "{path}: {text}"
        );
        for query in fake.asked().await {
            let keys: Vec<_> = query.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["package", "version"], "{path}");
            assert_eq!(query["package"].as_object().unwrap().len(), 2, "{path}");
            assert_eq!(query["package"]["ecosystem"], case.ecosystem, "{path}");
        }
    }
}

/// A lock file of npm in which each package stands directly in the project.
fn npm(packages: &[(&str, &str)]) -> String {
    let entries = packages.iter().map(|(name, version)| {
        let base = name.rsplit('/').next().unwrap();
        let address = format!("https://registry.npmjs.org/{name}/-/{base}-{version}.tgz");
        let entry = json!({"version": version, "resolved": address});
        (format!("node_modules/{name}"), entry)
    });
    let mut entries: serde_json::Map<String, Value> = entries.collect();
    entries.insert(String::new(), json!({"name": "shop"}));
    serde_json::to_string_pretty(&json!({"lockfileVersion": 3, "packages": entries})).unwrap()
}

const LOCK: &str = "package-lock.json";

#[tokio::test]
async fn a_finding_explains_the_hole_and_links_to_it() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let repo = Repo::changing(
        LOCK,
        &npm(&[("left-pad", "2.0.0")]),
        &npm(&[("left-pad", "1.0.0")]),
    );
    let report = repo.check(&fake.osv).await;
    let found = only(&report);
    assert_eq!(found.kind, FindingKind::VulnerablePackage);
    assert_eq!(found.title, "`left-pad` 1.0.0 has a known security hole");
    assert_eq!(
        found.explanation,
        "This pull request moves `left-pad` from 2.0.0 to 1.0.0. This version has 1 known security \
         hole: A hole in left-pad (GHSA-aaaa-bbbb-cccc, high). Use version 1.2.0 or a later one. \
         Another package brings it in. If that one has no update, set the version with \
         \"overrides\" or \"resolutions\" in package.json."
    );
    let url = &found.advisories[0].url;
    assert_eq!(url, "https://osv.dev/vulnerability/GHSA-aaaa-bbbb-cccc");
    assert!(report.is_complete() && report.notes().is_empty());
}

#[tokio::test]
async fn old_problems_and_repairs_are_no_findings() {
    let old_hole = record("GHSA-old", "npm", "a", "HIGH", None);
    let new_hole = record("GHSA-new", "npm", "a", "HIGH", Some("4.0.0"));
    let fake = FakeOsv::new(vec![
        ("a", &["1.0.0", "2.0.0", "3.0.0"], old_hole),
        ("a", &["3.0.0"], new_hole),
        ("b", &["1.0.0"], record("GHSA-b", "npm", "b", "HIGH", None)),
    ])
    .await;
    let findings = async |old: &[(&str, &str)], new: &[(&str, &str)]| {
        let report = Repo::changing(LOCK, &npm(old), &npm(new))
            .check(&fake.osv)
            .await;
        assert!(report.is_complete());
        let ids = report
            .findings
            .into_iter()
            .flat_map(|found| found.advisories);
        ids.map(|advisory| advisory.id).collect::<Vec<_>>()
    };
    let none: [&str; 0] = [];
    // Unchanged, still with the same hole, repaired, and removed.
    assert_eq!(
        findings(&[("b", "1.0.0")], &[("b", "1.0.0"), ("c", "1.0.0")]).await,
        none
    );
    assert_eq!(findings(&[("a", "1.0.0")], &[("a", "2.0.0")]).await, none);
    assert_eq!(findings(&[("b", "1.0.0")], &[("b", "2.0.0")]).await, none);
    assert_eq!(findings(&[("b", "1.0.0")], &[("c", "1.0.0")]).await, none);
    // Only the hole that the old version did not have.
    assert_eq!(
        findings(&[("a", "1.0.0")], &[("a", "3.0.0")]).await,
        ["GHSA-new"]
    );
    assert_eq!(findings(&[], &[("b", "1.0.0")]).await, ["GHSA-b"]);
}

#[tokio::test]
async fn another_package_manager_brings_no_new_problems() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let repo = Repo::changing(LOCK, NPM, "").with("pnpm-lock.yaml", "", PNPM);
    let report = repo.check(&fake.osv).await;
    assert_eq!(report.findings, []);
    // A lock file that stays is no excuse for another one.
    let repo = Repo::changing("a/package-lock.json", NPM, &format!("{NPM}\n"));
    let report = repo.with("pnpm-lock.yaml", "", PNPM).check(&fake.osv).await;
    assert_eq!(only(&report).path, "pnpm-lock.yaml");
}

#[tokio::test]
async fn many_holes_and_places_become_one_finding() {
    let alias = |id: &str, alias: &str, severity: &str, fixed| {
        let mut record = record(id, "npm", "a", severity, fixed);
        record["aliases"] = json!([alias]);
        record
    };
    let holes = [
        alias("GHSA-1", "CVE-1", "LOW", Some("1.1.0")),
        alias("PYSEC-1", "CVE-1", "LOW", Some("1.1.0")),
        alias("GHSA-2", "CVE-2", "CRITICAL", Some("1.3.0")),
        alias("GHSA-3", "CVE-3", "MODERATE", Some("1.2.0")),
        alias("GHSA-4", "CVE-4", "MODERATE", Some("1.2.0")),
    ];
    let known = holes.map(|hole| -> Known { ("a", &["1.0.0"], hole) });
    let fake = FakeOsv::new(known.into()).await;
    let new = npm(&[("a", "1.0.0")]);
    let repo =
        Repo::changing("x/package-lock.json", "", &new).with("y/package-lock.json", "", &new);
    let report = repo.check(&fake.osv).await;
    let found = only(&report);
    assert_eq!(found.severity, Severity::MustFix);
    let ids: Vec<&str> = found
        .advisories
        .iter()
        .map(|link| link.id.as_str())
        .collect();
    assert_eq!(ids, ["GHSA-2", "GHSA-3", "GHSA-4", "GHSA-1"]);
    for part in [
        "This version has 4 known security holes: A hole in a (GHSA-2, critical), ",
        " and 1 more.",
        "Use version 1.3.0 or a later one.",
        "It is also in 1 other lock file.",
    ] {
        assert!(found.explanation.contains(part), "{}", found.explanation);
    }
}

#[tokio::test]
async fn malware_is_named_as_such() {
    let mut malware = record("MAL-2026-1", "npm", "a", "", None);
    malware["database_specific"] = json!(null);
    let fake = FakeOsv::new(vec![("a", &["1.0.0"], malware)]).await;
    let repo = Repo::changing(LOCK, "", &npm(&[("a", "1.0.0")]));
    let report = repo.check(&fake.osv).await;
    let found = only(&report);
    assert_eq!(found.kind, FindingKind::MaliciousPackage);
    assert_eq!(
        (found.title.as_str(), found.severity),
        ("Malware: `a` 1.0.0", Severity::MustFix)
    );
    assert!(found.explanation.contains("change every password and key"));
}

#[tokio::test]
async fn withdrawn_advisories_do_not_count() {
    let mut withdrawn = record("GHSA-1", "npm", "a", "HIGH", None);
    withdrawn["withdrawn"] = json!("2026-01-01T00:00:00Z");
    let fake = FakeOsv::new(vec![("a", &["1.0.0"], withdrawn)]).await;
    let report = Repo::changing(LOCK, "", &npm(&[("a", "1.0.0")]))
        .check(&fake.osv)
        .await;
    assert_eq!(report.findings, []);
    assert!(report.is_complete());
}

#[tokio::test]
async fn private_names_never_leave_the_server() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let private = PrivateNames::new(["@acme/*", "github.com/acme/*"]).unwrap();
    let go = "module x\ngo 1.22\nrequire github.com/Acme/secret-project v1.0.0\n";
    let repo = Repo::changing(LOCK, "", NPM).with("go.mod", "", go);
    let report = repo.check_without(&fake.osv, &private).await;
    assert_eq!(fake.names().await, ["left-pad 1.0.0", "real-ui 1.1.0"]);
    assert_eq!(report.left_out, 5);
    let note =
        "5 packages were not checked, because the names of private packages stay on this server.";
    assert_eq!(report.notes(), [note]);

    // Where the lock file does not name a registry, the settings beside it do.
    for (settings, text) in [
        (".npmrc", "registry=https://npm.acme.test/"),
        (
            "pnpm-workspace.yaml",
            "registries:\n  default: https://npm.acme.test/\n",
        ),
    ] {
        let fake = osv_with_hole("npm", "left-pad").await;
        let repo = Repo::changing("pnpm-lock.yaml", "", PNPM).with(settings, text, text);
        let report = repo.check(&fake.osv).await;
        assert_eq!(
            (fake.names().await.len(), report.left_out),
            (0, 6),
            "{settings}"
        );
    }
    let mut repo = Repo::changing("web/yarn.lock", "", YARN_MODERN);
    repo.broken.push("web/.yarnrc.yml");
    let fake = osv_with_hole("npm", "left-pad").await;
    assert_eq!(repo.check(&fake.osv).await.left_out, 5);
    assert_eq!(fake.names().await.len(), 0);

    let other_source = format!("--extra-index-url https://pypi.acme.test/simple\n{REQUIREMENTS}");
    let fake = osv_with_hole("PyPI", "left-pad").await;
    let report = Repo::changing("requirements.txt", "", &other_source)
        .check(&fake.osv)
        .await;
    assert_eq!((fake.names().await.len(), report.left_out), (0, 4));
}

#[tokio::test]
async fn a_scope_stays_private_after_an_empty_line_or_a_comment() {
    let scope = "  '@acme': https://npm.acme.test/\n";
    for settings in [
        format!("registries:\n  default: https://registry.npmjs.org/\n\n{scope}"),
        format!("registries:\n  default: https://registry.npmjs.org/\n  # ours\n{scope}"),
        format!("registries:\n  default: https://registry.npmjs.org/\n# ours\n{scope}"),
        format!("registries: # all of them\n{scope}"),
    ] {
        let fake = osv_with_hole("npm", "left-pad").await;
        let repo = Repo::changing("pnpm-lock.yaml", "", PNPM);
        let repo = repo.with("pnpm-workspace.yaml", &settings, &settings);
        repo.check(&fake.osv).await;
        let names = fake.names().await;
        assert!(!names.is_empty(), "{settings}");
        let is_private = |name: &String| name.starts_with("@acme/");
        assert!(!names.iter().any(is_private), "{settings}: {names:?}");
    }
}

/// Checks `requirements/prod.txt` beside other files, and returns which packages OSV was asked for.
async fn asked_beside(prod: &str, others: &[(&str, &str)]) -> Vec<String> {
    let fake = osv_with_hole("PyPI", "left-pad").await;
    let text = format!("{prod}\nacme-billing==1.2.0\n");
    let mut repo = Repo::changing("requirements/prod.txt", "", &text);
    for (path, text) in others {
        repo = repo.with(path, text, text);
    }
    // An unreadable file is named like this.
    repo.broken.push("requirements/broken.txt");
    let report = repo.check(&fake.osv).await;
    let names = fake.names().await;
    let own = usize::from(names.iter().any(|name| name.starts_with("acme-billing")));
    assert_eq!(own + report.left_out, 1, "{prod}");
    names
}

#[tokio::test]
async fn an_included_file_can_name_a_private_source_for_all_packages() {
    let private = "--extra-index-url https://pypi.acme.test/simple\n";
    for include in [
        "-r base.txt",
        "-rbase.txt",
        "-c base.txt",
        "--requirement base.txt",
        "--requirement=./base.txt",
        "--constraint ../requirements/base.txt",
        "-r base.txt  # the rest",
    ] {
        let names = asked_beside(include, &[("requirements/base.txt", private)]).await;
        assert!(names.is_empty(), "{include}: {names:?}");
    }
    let nested = [
        ("requirements/base.txt", "-r ../common/all.txt\n"),
        ("common/all.txt", "-c limits.txt\n"),
        ("common/limits.txt", "-ihttps://pypi.acme.test/simple\n"),
    ];
    assert_eq!(asked_beside("-r base.txt", &nested).await.len(), 0);
}

#[tokio::test]
async fn a_file_that_includes_this_one_can_name_the_private_source() {
    let private = "--index-url https://pypi.acme.test/simple\n";
    let including = format!("{private}-r requirements/prod.txt\n");
    let beside = format!("{private}-r all.txt\n");
    let other = format!("{private}-r other.txt\n");
    for (files, is_sent) in [
        (vec![("requirements.txt", including.as_str())], false),
        (
            vec![
                ("requirements/dev.txt", beside.as_str()),
                ("requirements/all.txt", "-r prod.txt\n"),
            ],
            false,
        ),
        // It can be anywhere.
        (
            vec![(
                "tools/ci/requirements.txt",
                "--index-url https://pypi.acme.test/simple\n-r ../../requirements/prod.txt\n",
            )],
            false,
        ),
        // It has nothing to do with this one.
        (
            vec![
                ("requirements/dev.txt", other.as_str()),
                ("requirements/other.txt", "left-pad==0.9.0\n"),
            ],
            true,
        ),
        // What it includes could include this one.
        (vec![("requirements.txt", "-r missing.txt\n")], false),
    ] {
        let names = asked_beside("", &files).await;
        let is_asked = names.iter().any(|name| name.starts_with("acme-billing"));
        assert_eq!(is_asked, is_sent, "{files:?}: {names:?}");
    }
}

#[tokio::test]
async fn no_name_is_sent_when_an_included_file_cannot_be_read() {
    for include in [
        "-r missing.txt",
        "-r broken.txt",
        "-r ../../outside.txt",
        "-r /etc/requirements.txt",
        "-r https://acme.test/base.txt",
        "-r ${FOLDER}/base.txt",
        "-r",
    ] {
        let names = asked_beside(include, &[]).await;
        assert!(names.is_empty(), "{include}: {names:?}");
    }
}

/// Too many to read, so any of them could name a private source.
#[tokio::test]
async fn no_name_is_sent_from_a_repository_with_a_great_many_files_for_pip() {
    // The file that includes them and the changed one count too.
    for (count, is_sent) in [(58, true), (59, false)] {
        let paths: Vec<String> = (0..count).map(|at| format!("limits/{at}.txt")).collect();
        let includes: Vec<String> = paths.iter().map(|path| format!("-c {path}")).collect();
        let includes = includes.join("\n");
        let mut others: Vec<_> = paths
            .iter()
            .map(|path| (path.as_str(), "# empty"))
            .collect();
        others.push(("requirements.txt", &includes));
        let names = asked_beside("", &others).await;
        assert_eq!(!names.is_empty(), is_sent, "{count}");
    }
}

#[tokio::test]
async fn harmless_included_files_hold_nothing_back() {
    let files = [
        ("requirements/base.txt", "-r prod.txt\n-r base.txt\n"),
        ("limits.txt", "--index-url https://pypi.org/simple\n"),
    ];
    let names = asked_beside("-r base.txt\n-c ../limits.txt", &files).await;
    assert_eq!(names, ["acme-billing 1.2.0"]);
}

#[tokio::test]
async fn a_lock_file_cannot_hide_what_it_really_loads() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let text = NPM
        .replace("node_modules/left-pad", "node_modules/harmless")
        .replace("\"version\": \"1.0.0\"", "\"version\": \"7.0.0\"");
    let report = Repo::changing(LOCK, "", &text).check(&fake.osv).await;
    assert!(only(&report).title.starts_with("`left-pad` 1.0.0"));
}

/// The dependency has the same last name as the scoped package that needs it.
#[tokio::test]
async fn a_scope_is_no_folder_of_its_own_in_a_lock_file_of_bun() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let lock = json!({
        "workspaces": {"": {
            "dependencies": {"@acme/left-pad": "1"}, "devDependencies": {"left-pad": "1"},
        }},
        "packages": {
            "@acme/left-pad": ["@acme/left-pad@2.0.0", "", {"dependencies": {"left-pad": "1"}}, ""],
            "left-pad": ["left-pad@1.0.0", "", {}, ""],
        },
    });
    let report = Repo::changing("bun.lock", "", &lock.to_string());
    let report = report.check(&fake.osv).await;
    assert_eq!(only(&report).severity, Severity::MustFix);
}

#[tokio::test]
async fn go_sum_counts_only_where_go_mod_is_not_enough() {
    let fake = osv_with_hole("Go", "example.org/left-pad").await;
    let go_mod = |version: &str| format!("module x\n\ngo {version}\n");
    let repo =
        |version: &str| Repo::changing("go.sum", "", GO_SUM).with("go.mod", "", &go_mod(version));
    for lists_all in ["1.22", "1.22.3", "1.23rc1", "1.22 // as in CI"] {
        let checked = repo(lists_all).check(&fake.osv).await.checked;
        assert_eq!(checked, 0, "{lists_all}");
    }
    assert_eq!(repo("1.16").check(&fake.osv).await.checked, 1);
}

async fn check_against(response: ResponseTemplate) -> (PackageReport, usize, Duration) {
    let server = MockServer::start().await;
    Mock::given(path_regex(".*"))
        .respond_with(response)
        .mount(&server)
        .await;
    let osv = Osv::at(&server.uri()).unwrap();
    let start = Instant::now();
    let report = Repo::changing(LOCK, "", &npm(&[("a", "1.0.0"), ("b", "1.0.0")]))
        .check(&osv)
        .await;
    let requests = server.received_requests().await.unwrap().len();
    (report, requests, start.elapsed())
}

#[tokio::test]
async fn no_answer_never_reads_like_a_good_one() {
    let results =
        |results: Value| ResponseTemplate::new(200).set_body_json(json!({"results": results}));
    let endless = json!({"vulns": [], "next_page_token": "again"});
    for (response, wanted_requests) in [
        (ResponseTemplate::new(500), 3),
        (
            ResponseTemplate::new(429).insert_header("retry-after", "0"),
            3,
        ),
        (
            ResponseTemplate::new(429).insert_header("retry-after", "3600"),
            1,
        ),
        (ResponseTemplate::new(400), 1),
        (
            ResponseTemplate::new(302).insert_header("location", "https://evil.test/"),
            1,
        ),
        (ResponseTemplate::new(200).set_body_string("<html>"), 1),
        (results(json!([])), 1),
        (results(json!([{}])), 1),
        (results(json!([endless, endless])), 10),
        (
            ResponseTemplate::new(200).set_body_bytes(vec![b' '; 17 << 20]),
            1,
        ),
        // The list of holes arrives and their descriptions do not.
        (
            results(json!([{"vulns": [{"id": "GHSA-1"}]}, {"vulns": [{"id": "GHSA-1"}]}])),
            2,
        ),
    ] {
        let name = format!("{response:?}");
        let name = &name[..name.floor_char_boundary(300)];
        let (report, requests, time) = check_against(response).await;
        assert_eq!(report.findings, [], "{name}");
        assert_eq!(report.checked, 0, "{name}");
        assert!(!report.is_complete(), "{name}");
        let missing = NotChecked {
            what: Unchecked::Packages(2),
            why: WhyNotChecked::NoAnswer,
        };
        assert_eq!(report.not_checked, [missing], "{name}");
        assert_eq!(requests, wanted_requests, "{name}");
        assert!(time < Duration::from_secs(20), "{name}");
        assert_eq!(
            report.notes(),
            [
                "2 packages could not be checked for known security holes: the OSV database did not answer."
            ]
        );
    }
}

#[tokio::test]
async fn a_server_that_is_not_there_changes_nothing_else() {
    let osv = Osv::at("http://127.0.0.1:9").unwrap();
    let report = Repo::changing(LOCK, "", &npm(&[("a", "1.0.0")]))
        .check(&osv)
        .await;
    assert_eq!((report.checked, report.is_complete()), (0, false));
}

#[tokio::test]
async fn files_that_cannot_be_read_are_named() {
    let fake = osv_with_hole("npm", "left-pad").await;
    let mut repo = Repo::changing(LOCK, "", "{\"packages\": ")
        .with("a/yarn.lock", "not a lock file", YARN)
        .with("b/bun.lockb", "", "\0")
        .with("c/package-lock.json", NPM, NPM);
    repo.broken.push("c/package-lock.json");
    let report = repo.check(&fake.osv).await;
    let mut why: Vec<_> = report
        .not_checked
        .iter()
        .map(|NotChecked { what, why }| match what {
            Unchecked::File(path) => (path.as_str(), *why),
            _ => panic!("{report:?}"),
        })
        .collect();
    why.sort_by_key(|(path, _)| *path);
    assert_eq!(
        why,
        [
            ("a/yarn.lock", WhyNotChecked::Unreadable),
            ("b/bun.lockb", WhyNotChecked::Unreadable),
            ("c/package-lock.json", WhyNotChecked::NoText(NoText::Failed)),
            (LOCK, WhyNotChecked::Unreadable),
        ]
    );
    assert!(!report.is_complete());
    assert!(report.notes()[0].contains("could not be checked"));
}

#[tokio::test]
async fn answers_are_kept_and_large_changes_are_split() {
    let fake = osv_with_hole("npm", "p7").await;
    let names: Vec<String> = (0..2_500).map(|number| format!("p{number}")).collect();
    let packages: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "1.0.0")).collect();
    let repo = Repo::changing(LOCK, "", &npm(&packages));
    for _ in 0..2 {
        let report = repo.check(&fake.osv).await;
        assert_eq!(report.checked, 2_500);
        assert_eq!(only(&report).identity, "npm p7 1.0.0");
    }
    // Three batches and one advisory, and nothing the second time.
    assert_eq!(fake.server.received_requests().await.unwrap().len(), 4);
}

#[tokio::test]
async fn text_from_outside_cannot_form_markdown() {
    let mut hostile = record("GHSA-1", "npm", "a", "HIGH", Some("1.0.1<img src=x>"));
    hostile["summary"] =
        json!("Bad\n\n# x` [y](https://evil.test) @acme/team <img src=x> www.evil.test");
    let bad_id = record("GHSA-1](https://evil.test)", "npm", "b", "HIGH", None);
    let fake = FakeOsv::new(vec![("a", &["1.0.0"], hostile), ("b", &["1.0.0"], bad_id)]).await;
    let text = npm(&[("a", "1.0.0"), ("b", "1.0.0")])
        .replace("shop", "x @acme")
        .replace("\"node_modules/b\"", "\"node_modules/`<b>`\"");
    let report = Repo::changing(LOCK, &npm(&[("a", "0.1.0`@acme`")]), &text)
        .check(&fake.osv)
        .await;
    let found = only(&report);
    let shown = format!("{} {}", found.title, found.explanation);
    for bad in ["<", "[", "](", "://", "@", "www.", "\n", "#", "Use version"] {
        assert!(!shown.contains(bad), "{bad} in {shown}");
    }
    assert_eq!(shown.matches('`').count(), 4, "{shown}");
}

const ALL_FILES: [(&str, &str); 14] = [
    ("package-lock.json", NPM),
    ("npm-shrinkwrap.json", NPM_1),
    ("yarn.lock", YARN),
    ("yarn.lock", YARN_MODERN),
    ("pnpm-lock.yaml", PNPM),
    ("pnpm-lock.yaml", PNPM_5),
    ("bun.lock", BUN),
    ("uv.lock", UV),
    ("poetry.lock", POETRY),
    ("Pipfile.lock", PIPFILE),
    ("requirements.txt", REQUIREMENTS),
    ("Cargo.lock", CARGO),
    ("go.mod", GO_MOD),
    ("go.sum", GO_SUM),
];

fn check_blocking(path: &str, text: &str) -> PackageReport {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Nothing listens there, so only the reading is tried.
    let osv = Osv::at("http://127.0.0.1:9").unwrap();
    // All names are private, so that no time is lost with attempts.
    let private = PrivateNames::new(["*"]).unwrap();
    let repo = Repo::changing(path, "", text);
    runtime.block_on(repo.check_without(&osv, &private))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    #[test]
    fn damaged_lock_files_cause_no_panic(
        file in prop::sample::select(ALL_FILES.to_vec()),
        cuts in prop::collection::vec((any::<prop::sample::Index>(), any::<prop::sample::Index>()), 1..5),
        junk in "[\\PC\n\"'{}:@/=\\[\\]\u{0}\u{feff}é ]{0,12}",
    ) {
        let (path, text) = file;
        let mut damaged = text.to_owned();
        for (from, length) in cuts {
            let from = damaged.floor_char_boundary(from.index(damaged.len() + 1));
            let to = damaged.floor_char_boundary((from + length.index(20)).min(damaged.len()));
            damaged.replace_range(from..to.max(from), &junk);
        }
        let _ = check_blocking(path, &damaged);
    }
}

#[test]
fn deep_and_huge_files_end_quickly() {
    let start = Instant::now();
    let deep =
        |open: &str, close: &str| format!("{}{}", open.repeat(200_000), close.repeat(200_000));
    let texts = [
        deep("[", "]"),
        deep("{\"dependencies\":{\"a\":", "}}"),
        deep("a = [", "]"),
        "a".repeat(1_000_000),
        "\"".repeat(1_000_000),
        " ".repeat(1_000_000),
        "a@".repeat(500_000),
        "(".repeat(1_000_000),
        ", ".repeat(500_000),
        "/a".repeat(500_000),
        "\n".repeat(1_000_000),
    ];
    for (path, start) in ALL_FILES {
        for text in &texts {
            let _ = check_blocking(path, text);
            // Behind a start that makes the reader go on.
            let _ = check_blocking(
                path,
                &format!("{}\n{text}", start.trim_end().trim_end_matches('}')),
            );
        }
    }
    // Keys as long as the file, which a careless reader copies for every name in it.
    let key = "a/".repeat(500_000);
    let names: Vec<String> = (0..20_000).map(|n| format!("\"n{n}\": \"1\"")).collect();
    let needs = names.join(",");
    let bun = format!(
        "{{\"packages\": {{\"{key}\": [\"a@1.0.0\", \"\", {{\"dependencies\": {{{needs}}}}}]}}}}"
    );
    let _ = check_blocking("bun.lock", &bun);
    assert!(
        start.elapsed() < Duration::from_secs(120),
        "{:?}",
        start.elapsed()
    );
}

/// Sends the names of a few public packages to the real database:
/// `cargo test -p knightsaber-scan -- --ignored`
#[tokio::test]
#[ignore = "asks the real OSV"]
async fn the_real_osv_answers_as_expected() {
    let npm = npm(&[("lodash", "4.17.20"), ("flatmap-stream", "0.1.1")]);
    let cargo = CARGO
        .replace("left-pad", "time")
        .replace("\"1.0.0\"", "\"0.1.43\"")
        .replace("\"0.9.0\"", "\"0.3.47\"");
    let repo = Repo::changing(LOCK, "", &npm)
        .with("requirements.txt", "jinja2==3.1.5\n", "Jinja2==3.1.4\n")
        .with("Cargo.lock", "", &cargo)
        .with(
            "go.mod",
            "",
            "module x\ngo 1.22\nrequire golang.org/x/text v0.3.5\n",
        );
    let report = repo.check(&Osv::new().unwrap()).await;
    println!("{report:#?}");
    assert!(report.is_complete());
    let titles = report.findings.iter().map(|found| found.title.as_str());
    let titles: Vec<&str> = titles.collect();
    assert_eq!(titles[0], "Malware: `flatmap-stream` 0.1.1");
    for name in [
        "`lodash` 4.17.20",
        "`jinja2` 3.1.4",
        "`time` 0.1.43",
        "`golang.org/x/text` v0.3.5",
    ] {
        assert!(titles.iter().any(|title| title.starts_with(name)), "{name}");
    }
}

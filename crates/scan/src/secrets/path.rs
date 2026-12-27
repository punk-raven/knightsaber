//! What the path of a file says about the secrets in it.

use knightsaber_core::secret::Syntax;

/// How much a file is trusted to hold real secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileKind {
    pub syntax: Syntax,
    /// Generated, or code from elsewhere. Nothing in it is worth a look.
    pub is_generated: bool,
    /// Written by a program from the names and checksums of packages. Only known formats count.
    pub is_lockfile: bool,
    /// A test, an example or a document, where made-up values are normal.
    pub is_sample: bool,
}

impl FileKind {
    pub fn of(path: &str) -> Self {
        let lower = path.to_ascii_lowercase();
        let (folders, name) = lower.rsplit_once('/').unwrap_or(("", &lower));
        let has_folder = |wanted: &[&str]| folders.split('/').any(|part| wanted.contains(&part));
        let ends = |endings: &[&str]| endings.iter().any(|ending| name.ends_with(ending));

        let is_generated = has_folder(&["node_modules", "vendor", "third_party", ".yarn", ".next"])
            || ends(&[
                ".min.js",
                ".min.css",
                ".bundle.js",
                ".map",
                ".snap",
                ".svg",
                ".ipynb",
            ]);
        let is_lockfile = ends(&[
            "-lock.json",
            "-lock.yaml",
            ".lock",
            "go.sum",
            "shrinkwrap.json",
        ]);
        let is_sample = folders.split('/').any(is_sample_name)
            || name.split(['.', '-', '_']).any(is_sample_name)
            || is_camel_case_test(path)
            || ends(&[".md", ".mdx", ".rst", ".txt", ".adoc", ".html", ".cassette"]);
        Self {
            syntax: Syntax::of(path),
            is_generated,
            is_lockfile,
            is_sample,
        }
    }
}

/// Whether insecure code in this file does no harm. Unlike for secrets, a template or a page counts
/// as real, because it is used.
pub(crate) fn is_test_or_example(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut words = lower.split(['/', '.', '-', '_']);
    words.any(|word| !word.starts_with("template") && is_sample_name(word))
        || is_camel_case_test(path)
}

fn is_sample_name(part: &str) -> bool {
    const SAMPLES: &[&str] = &[
        "test",
        "tests",
        "testing",
        "testdata",
        "spec",
        "specs",
        "e2e",
        "fixture",
        "fixtures",
        "mock",
        "mocks",
        "fake",
        "fakes",
        "stub",
        "stubs",
        "example",
        "examples",
        "sample",
        "samples",
        "demo",
        "demos",
        "doc",
        "docs",
        "cassettes",
        "snapshots",
        "dummy",
        "template",
        "templates",
        "conftest",
        "devenv",
        "testhelpers",
        "testutil",
        "testutils",
        "bench",
        "benches",
        "benchmark",
        "benchmarks",
        "playwright",
        "cypress",
        "stories",
        "storybook",
    ];
    let part = part.trim_matches('_');
    SAMPLES.contains(&part)
        || part
            .split(['.', '-', '_'])
            .any(|word| SAMPLES.contains(&word))
}

/// `LoginTest.java`, `LoginTests.cs` and `LoginSpec.kt`.
fn is_camel_case_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = name.split('.').next().unwrap_or(name);
    ["Test", "Tests", "Spec", "TestCase"]
        .iter()
        .any(|ending| stem.ends_with(ending))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_tell_samples_from_real_files() {
        for sample in [
            "tests/api.py",
            "src/login.test.ts",
            "src/__tests__/a.ts",
            "pkg/auth_test.go",
            "app/LoginTest.java",
            "docs/guide.html",
            "README.md",
            ".env.example",
            "config-sample.php",
            "integration_tests/a.py",
            "bench/app/page.js",
            "src/Button.stories.ts",
        ] {
            assert!(FileKind::of(sample).is_sample, "{sample}");
        }
        for real in [
            "src/latest.py",
            "src/contest/a.ts",
            "config/prod.yaml",
            ".env",
            "deploy/k8s.yml",
            "src/attestation.rs",
        ] {
            assert!(!FileKind::of(real).is_sample, "{real}");
        }
        for real in ["app/templates/page.py", "deploy/templates/web.yaml"] {
            assert!(!is_test_or_example(real), "{real}");
        }
        assert!(is_test_or_example("tests/Dockerfile"));
        assert!(is_test_or_example("deploy/docker-compose.e2e.yml"));
        assert!(FileKind::of("web/app.min.js").is_generated);
        assert!(FileKind::of("web/package-lock.json").is_lockfile);
    }
}

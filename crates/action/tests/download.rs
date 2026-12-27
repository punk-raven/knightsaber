//! Runs the shell of `action.yml` with a stand-in for the releases on GitHub.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const PROGRAM: &str = "#!/bin/sh\necho it runs\n";
/// The SHA-256 of [`PROGRAM`].
const CHECKSUM: &str = "dec4bdebd6c0da2f8ccaa20e65784423dd123b373a0b575166f473e6196991ca";
const NAME: &str = "knightsaber-action-linux-x64";

/// Sends what is meant for GitHub to the stand-in, and leaves everything else to the real curl.
const CURL: &str = r#"#!/bin/bash
args=()
for arg in "$@"; do
  [ "$arg" = "=https" ] && arg="=http"
  args+=("${arg/https:\/\/github.com/$STAND_IN}")
done
exec /usr/bin/curl "${args[@]}"
"#;

struct Runner {
    releases: MockServer,
    folder: TempDir,
}

impl Runner {
    async fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let curl = folder.path().join("curl");
        fs::write(&curl, CURL).unwrap();
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            releases: MockServer::start().await,
            folder,
        }
    }

    async fn offer(&self, name: &str, content: &str) {
        let version = env!("CARGO_PKG_VERSION");
        let url = format!("/punk-raven/knightsaber/releases/download/v{version}/{name}");
        Mock::given(path(url))
            .respond_with(ResponseTemplate::new(200).set_body_string(content))
            .mount(&self.releases)
            .await;
    }

    fn run(&self, arch: &str) -> Output {
        let action = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let folder = self.folder.path();
        let search = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", folder.display());
        Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c"])
            .arg(script(&action, "Download knightsaber"))
            .env_clear()
            .env("PATH", search)
            .env("STAND_IN", self.releases.uri())
            .env("GITHUB_ACTION_PATH", action)
            .env("GITHUB_OUTPUT", folder.join("output"))
            .env("RUNNER_TEMP", folder)
            .env("RUNNER_OS", "Linux")
            .env("RUNNER_ARCH", arch)
            .output()
            .unwrap()
    }

    /// The program that the next step would start.
    fn program(&self) -> Option<String> {
        let output = fs::read_to_string(self.folder.path().join("output")).ok()?;
        Some(output.trim().strip_prefix("program=")?.to_owned())
    }

    fn assert_refused(&self, output: &Output, why: &str) {
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success() && log.contains(why), "{output:?}");
        assert!(log.starts_with("::error title=knightsaber::"), "{log}");
        assert_eq!(self.program(), None);
    }
}

/// Takes the command of a step out of `action.yml`, as the runner would.
fn script(action: &Path, step: &str) -> String {
    let text = fs::read_to_string(action.join("action.yml")).unwrap();
    let (_, step) = text.split_once(&format!("name: {step}")).unwrap();
    let mut lines = step.lines().map(str::trim);
    let run = lines.find_map(|line| line.strip_prefix("run: ")).unwrap();
    run.trim_matches('\'').to_owned()
}

#[tokio::test]
async fn a_program_with_the_right_checksum_can_be_started() {
    let runner = Runner::new().await;
    runner.offer(NAME, PROGRAM).await;
    let sums = format!("{}  licenses.txt\n{CHECKSUM}  {NAME}\n", "0".repeat(64));
    runner.offer("SHA256SUMS", &sums).await;
    let output = runner.run("X64");
    assert!(output.status.success(), "{output:?}");
    let action = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let started = Command::new("bash")
        .args(["-c", &script(&action, "Review the pull request")])
        .env("PROGRAM", runner.program().unwrap())
        .output()
        .unwrap();
    assert_eq!(started.stdout, b"it runs\n");
}

#[tokio::test]
async fn a_program_with_a_wrong_or_missing_checksum_is_refused() {
    for (sums, why) in [
        (
            format!("{}  {NAME}\n", "0".repeat(64)),
            "The checksum of knightsaber-action-linux-x64 is wrong",
        ),
        (
            format!("{CHECKSUM}  another-program\n"),
            "has no checksum for knightsaber-action-linux-x64",
        ),
    ] {
        let runner = Runner::new().await;
        runner.offer(NAME, PROGRAM).await;
        runner.offer("SHA256SUMS", &sums).await;
        runner.assert_refused(&runner.run("X64"), why);
    }
}

#[tokio::test]
async fn a_missing_release_and_another_platform_are_explained() {
    let runner = Runner::new().await;
    let missing = format!("There is no release v{}", env!("CARGO_PKG_VERSION"));
    runner.assert_refused(&runner.run("X64"), &missing);
    runner.assert_refused(&runner.run("ARM64"), &missing);
    runner.assert_refused(
        &runner.run("RISCV"),
        "There is no program for Linux on RISCV",
    );
}

#[test]
fn the_action_has_the_limit_of_the_server_and_puts_nothing_into_its_scripts() {
    let action = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = fs::read_to_string(action.join("action.yml")).unwrap();
    let (_, limit) = text.split_once("max-usd:").unwrap();
    let mut limit = limit.lines().map(str::trim);
    let limit = limit
        .find_map(|line| line.strip_prefix("default: "))
        .unwrap();
    let limit: f64 = limit.trim_matches('"').parse().unwrap();
    let of_server = knightsaber_server::Limits::default().review_usd();
    assert!((limit - of_server).abs() < f64::EPSILON);
    for step in ["Download knightsaber", "Review the pull request"] {
        assert!(!script(&action, step).contains("${{"));
    }
}

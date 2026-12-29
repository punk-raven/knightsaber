use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use knightsaber_core::diff::{FileDiff, FileStatus};
use knightsaber_core::finding::Severity;
use tempfile::TempDir;

use super::patterns::RULES;
use super::*;
use crate::secrets::QuietReason;
use crate::texts::{NoText, Side};

/// The files of a made-up pull request, by path, with the text before and after it.
#[derive(Default)]
struct Repo(HashMap<String, (Option<String>, String)>);

impl Repo {
    fn with(mut self, path: &str, old: Option<&str>, new: &str) -> Self {
        let texts = (old.map(str::to_owned), new.to_owned());
        self.0.insert(path.to_owned(), texts);
        self
    }

    /// Every line that the old version does not have at the same place counts as changed.
    fn changes(&self) -> Vec<FileDiff> {
        let changes = self.0.iter().map(|(path, (old, new))| {
            let before: Vec<&str> = old.iter().flat_map(|old| old.lines()).collect();
            let mut patch = String::new();
            for (index, line) in new.lines().enumerate() {
                let number = index + 1;
                patch += &match before.get(index) {
                    Some(old) if *old == line => continue,
                    Some(old) => format!("@@ -{number} +{number} @@\n-{old}\n+{line}\n"),
                    None => format!("@@ -{number},0 +{number} @@\n+{line}\n"),
                };
            }
            let status = match old {
                Some(_) => FileStatus::Modified,
                None => FileStatus::Added,
            };
            FileDiff::from_hunks(path.clone(), path.clone(), status, &patch).unwrap()
        });
        changes.collect()
    }
}

impl FileTexts for Repo {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        let file = self.0.get(path);
        Ok(file.and_then(|(old, new)| match side {
            Side::Old => old.clone(),
            Side::New => Some(new.clone()),
        }))
    }
}

/// A program that is a few lines of shell. It can leave notes in `folder`.
struct Fake {
    folder: TempDir,
}

impl Fake {
    fn new(script: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().display();
        let program = folder.path().join("program");
        fs::write(&program, format!("#!/bin/sh\nnotes='{place}'\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        Self { folder }
    }

    fn programs(&self) -> Programs {
        let program = self.folder.path().join("program");
        Programs {
            limits: Limits {
                time: Duration::from_secs(20),
                output_bytes: 100_000,
            },
            ..Programs::new(&program, &program)
        }
    }

    fn note(&self, name: &str) -> String {
        fs::read_to_string(self.folder.path().join(name)).unwrap()
    }
}

async fn patterns(programs: &Programs, repo: &Repo) -> ProgramReport {
    programs.check_patterns(&repo.changes(), repo, None).await
}

fn python() -> Repo {
    Repo::default().with("src/a.py", Some("old\n"), "old\neval(x)\n")
}

#[tokio::test]
async fn a_program_sees_the_files_and_nothing_of_the_server() {
    let fake = Fake::new(
        r#"/usr/bin/env > "$notes/env"
           /bin/pwd > "$notes/pwd"
           /usr/bin/find .. -type f > "$notes/files"
           /bin/ps -o nice= -p $$ > "$notes/nice"
           echo '{"results": []}'"#,
    );
    // Cargo itself sets variables, as a server has its keys.
    assert!(std::env::vars().any(|(name, _)| name.starts_with("CARGO")));
    let report = patterns(&fake.programs(), &python()).await;
    assert_eq!(report, ProgramReport::default());

    let env = fake.note("env");
    let names = env.lines().filter_map(|line| line.split('=').next());
    // The shell and the system add the others.
    let ours = ["HOME", "TMPDIR", "PWD", "OLDPWD", "SHLVL", "_", "PATH"];
    let foreign: Vec<_> = names
        .filter(|name| !ours.contains(name) && !name.starts_with("__CF"))
        .collect();
    assert!(foreign.is_empty(), "{foreign:?}");
    let files = fake.note("files");
    let mut files: Vec<&str> = files.lines().collect();
    files.sort_unstable();
    let expected = [
        "../files/.knightsaber-ignore",
        "../files/new/src/a.py",
        "../rules.yml",
    ];
    assert_eq!(files, expected);
    assert_eq!(fake.note("nice").trim(), "19");
    let room = PathBuf::from(fake.note("pwd").trim());
    assert!(room.ends_with("work") && !room.exists(), "{room:?}");
}

/// Whether the process with the number in this note still runs.
fn is_running(fake: &Fake, note: &str) -> bool {
    let id = fake.note(note);
    let mut signal = std::process::Command::new("/bin/kill");
    let signal = signal.args(["-0", id.trim()]).output().unwrap();
    signal.status.success()
}

/// Whether this process ends long before it would by itself. After it was killed, it still needs a
/// moment on the processor to end, and with the lowest priority it can wait long for one.
async fn ends(fake: &Fake, note: &str) -> bool {
    let is_gone = async {
        while is_running(fake, note) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(30), is_gone).await.is_ok()
}

const HANGS: &str = r#"/bin/sleep 60 & echo $! > "$notes/child"
    /bin/pwd > "$notes/pwd"
    wait"#;

#[tokio::test]
async fn a_slow_program_is_stopped_with_all_that_it_started() {
    let fake = Fake::new(HANGS);
    let mut programs = fake.programs();
    // Long enough for the program to start on a busy machine.
    programs.limits.time = Duration::from_secs(8);
    let start = Instant::now();
    let report = patterns(&programs, &python()).await;
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!(report.failure(), Some(WhyUnseen::TooSlow));
    assert!(report.notes("code patterns")[0].contains("took too long"));
    assert!(ends(&fake, "child").await);
    assert!(!Path::new(fake.note("pwd").trim()).exists());
}

#[tokio::test]
async fn what_a_program_leaves_behind_is_stopped() {
    let fake = Fake::new(
        r#"/bin/sleep 60 > /dev/null 2>&1 & echo $! > "$notes/child"
           echo '{"results": []}'"#,
    );
    let report = patterns(&fake.programs(), &python()).await;
    assert_eq!(report, ProgramReport::default());
    assert!(ends(&fake, "child").await);
}

#[tokio::test]
async fn a_program_ends_when_nobody_waits_for_it() {
    let fake = Fake::new(HANGS);
    let programs = fake.programs();
    let left = timeout(Duration::from_secs(8), patterns(&programs, &python())).await;
    assert!(left.is_err());
    assert!(ends(&fake, "child").await);
    assert!(!Path::new(fake.note("pwd").trim()).exists());
}

#[tokio::test]
async fn bad_answers_fail_the_check_and_nothing_else() {
    let endless =
        r#"while :; do echo "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"; done"#;
    for (script, why) in [
        ("exit 3", WhyUnseen::Failed),
        ("echo '{\"results\": [{'", WhyUnseen::Failed),
        ("echo '[]'", WhyUnseen::Failed),
        ("echo '{}'", WhyUnseen::Failed),
        (endless, WhyUnseen::TooMuchOutput),
    ] {
        let programs = Fake::new(script);
        let programs = (programs.programs(), programs);
        let report = patterns(&programs.0, &python()).await;
        assert_eq!(report.failure(), Some(why), "{script}");
        let docker = Repo::default().with("Dockerfile", None, "FROM x\n");
        let report = programs.0.check_setup(&docker.changes(), &docker).await;
        assert_eq!(report.failure(), Some(why), "{script}");
    }
    let programs = Programs::new("/nowhere/opengrep", "");
    assert!(!programs.can_check_patterns() && !programs.can_check_setup());
    let report = patterns(&programs, &python()).await;
    assert_eq!(report.failure(), Some(WhyUnseen::NotInstalled));
}

#[tokio::test]
async fn samples_take_no_room_from_a_real_finding() {
    let fake = Fake::new(
        r#"at() { echo "{\"check_id\": \"r\", \"path\": \"new/$1\", \"start\": {\"line\": $2}, \"end\": {\"line\": $2}, \"extra\": {}}"; }
        echo '{"results": ['
        line=1
        while [ $line -le 52 ]; do at examples/a.py $line; echo ,; line=$((line + 1)); done
        at src/a.py 1; echo ,; at src/a.py 2
        echo ']}'"#,
    );
    let code = "eval(x)\n".repeat(52);
    let repo = Repo::default()
        .with("examples/a.py", None, &code)
        .with("src/a.py", None, &code);
    let report = patterns(&fake.programs(), &repo).await;
    let found: Vec<_> = report.findings.iter().map(|own| &*own.path).collect();
    assert_eq!(found, ["src/a.py", "src/a.py"], "{:?}", report.not_checked);
    assert_eq!((report.quiet.len(), report.more), (48, 4));
}

#[tokio::test]
async fn hostile_paths_and_places_reach_no_file_and_no_finding() {
    let fake = Fake::new(
        r#"/usr/bin/find ../files/new -type f > "$notes/files"
        at() { echo "{\"check_id\": \"r\", \"path\": \"$1\", \"start\": {\"line\": $2}, \"end\": {\"line\": $3}, \"extra\": {\"severity\": \"CRITICAL\", \"message\": \"[x](https://evil.test) @all\"}}"; }
        echo "{\"results\": [$(at /etc/passwd 1 1), $(at new/../../x.py 1 1), $(at new/src/a.py 1 1),
            $(at new/src/a.py 2 2), $(at new/src/a.py 2 2), $(at new/src/a.py 2 4000000000), $(at new/src/a.py 9 2)]}""#,
    );
    let mut repo = python();
    for path in ["../up.py", "/tmp/root.py", "a/../../up.py", "a//b.py"] {
        repo = repo.with(path, None, "eval(x)\n");
    }
    let report = patterns(&fake.programs(), &repo).await;
    assert_eq!(fake.note("files").trim(), "../files/new/src/a.py");
    assert_eq!(report.not_checked.len(), 4);
    let lines: Vec<_> = report.findings.iter().map(|found| found.line).collect();
    assert_eq!(
        lines,
        [Some(2), Some(2)],
        "only changed lines count, and the same match once"
    );
    let found = &report.findings[0];
    assert_eq!(found.severity, Severity::ShouldFix);
    assert!(!found.explanation.contains(['[', '@']), "{found:?}");
    assert_ne!(found.identity, report.findings[1].identity);
}

/// The programs from their official releases. Name them in `OPENGREP_PATH` and `TRIVY_PATH`.
fn real() -> Programs {
    let path = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    Programs::new(path("OPENGREP_PATH"), path("TRIVY_PATH"))
}

fn rules(report: &ProgramReport) -> Vec<(&str, u32, Severity)> {
    let findings = report.findings.iter();
    let mut rules: Vec<_> = findings
        .map(|found| {
            let rule = found.identity.split(' ').next().unwrap();
            (rule, found.line.unwrap(), found.severity)
        })
        .collect();
    rules.sort_unstable();
    rules
}

#[tokio::test]
#[ignore = "needs Opengrep"]
async fn opengrep_finds_known_patterns_in_changed_lines() {
    let app = "import requests\neval(old)\nrequests.get(\n    url,\n    verify=False,\n)\n\
               eval(x)  # nosemgrep\neval(y)\n";
    let before = app
        .replace("verify=False", "verify=True")
        .replace("eval(x)  # nosemgrep\neval(y)\n", "");
    let repo = Repo::default()
        .with("src/app.py", Some(&before), app)
        .with("tests/app.py", None, "eval(x)\n")
        .with(".semgrepignore", None, "*\n")
        .with("src/.semgrepignore", None, "*\n")
        .with(
            "deploy/compose.yaml",
            None,
            "services:\n  a:\n    privileged: true\n",
        )
        .with(
            "web/a.ts",
            None,
            "eval(x);\nconst token = `${Math.random()}`;\n",
        );
    let programs = real();
    let report = patterns(&programs, &repo).await;
    assert_eq!(report.not_checked, []);
    use Severity::ShouldFix;
    let expected = [
        ("compose-privileged", 3, ShouldFix),
        ("js-eval", 1, ShouldFix),
        ("js-weak-random", 2, ShouldFix),
        ("python-eval", 8, ShouldFix),
        ("python-tls-check-off", 5, ShouldFix),
    ];
    assert_eq!(rules(&report), expected);
    let quiet = report.quiet.iter();
    let mut quiet: Vec<_> = quiet
        .map(|quiet| (&*quiet.finding.path, quiet.why))
        .collect();
    quiet.sort_by_key(|(path, _)| *path);
    let expected = [
        ("src/app.py", QuietReason::IgnoreComment),
        ("tests/app.py", QuietReason::Sample),
    ];
    assert_eq!(quiet, expected);

    // The rules of a repository come on top, and a broken one takes nothing away.
    let own = "rules:\n  - {id: no-print, languages: [python], severity: WARNING, message: Use a \
               log., pattern: requests.get(...)}\n";
    let changes = repo.changes();
    let report = programs.check_patterns(&changes, &repo, Some(own)).await;
    assert_eq!(report.not_checked, []);
    assert!(rules(&report).contains(&("no-print", 5, Severity::Suggestion)));
    let report = programs
        .check_patterns(&changes, &repo, Some("rules: ["))
        .await;
    assert_eq!(report.not_checked, [Unseen::OwnRules]);
    assert_eq!(rules(&report).len(), 5);
}

/// Lines of the samples end in `// <rule>` where one has to be found.
#[tokio::test]
#[ignore = "needs Opengrep"]
async fn opengrep_finds_what_is_planted_in_go_java_and_rust_and_nothing_else() {
    let samples = [
        ("src/shop.go", include_str!("samples/planted.go.txt")),
        ("src/Shop.java", include_str!("samples/Planted.java.txt")),
        ("src/shop.rs", include_str!("samples/planted.rs.txt")),
        ("lib/shop.go", include_str!("samples/clean.go.txt")),
        ("lib/Shop.java", include_str!("samples/Clean.java.txt")),
        ("lib/shop.rs", include_str!("samples/clean.rs.txt")),
    ];
    let mut repo = Repo::default();
    let mut planted = Vec::new();
    let ours = |rule: &&str| {
        ["go-", "java-", "rust-"]
            .iter()
            .any(|own| rule.starts_with(own))
    };
    for (path, code) in samples {
        repo = repo.with(path, None, code);
        for (number, line) in (1..).zip(code.lines()) {
            let rule = line.rsplit_once("// ").map(|(_, rule)| rule);
            planted.extend(rule.filter(ours).map(|rule| (path, number, rule)));
        }
    }
    let report = patterns(&real(), &repo).await;
    assert_eq!(report.not_checked, []);
    let findings = report.findings.iter();
    let mut found: Vec<_> = findings
        .map(|found| {
            let rule = found.identity.split(' ').next().unwrap();
            (&*found.path, found.line.unwrap(), rule)
        })
        .collect();
    found.sort_unstable();
    planted.sort_unstable();
    assert_eq!(found, planted);
    let rules = RULES
        .lines()
        .filter_map(|line| line.strip_prefix("  - id: "));
    let ours = rules.filter(ours);
    for rule in ours {
        assert!(planted.iter().any(|(_, _, other)| *other == rule), "{rule}");
    }
}

#[tokio::test]
#[ignore = "needs Trivy"]
async fn trivy_finds_what_a_change_makes_insecure() {
    let deployment = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: a\nspec:\n  \
        template:\n    spec:\n      containers:\n        - name: app\n          image: x:1\n          \
        securityContext:\n            privileged: false\n";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let module = format!("module \"x\" {{\n  source = \"http://{address}/x.zip\"\n}}\n");
    let terraform = "\
        resource \"aws_security_group_rule\" \"a\" {\n  type = \"ingress\"\n  protocol = \"tcp\"\n  from_port = 22\n  \
        to_port = 22\n  cidr_blocks = [\"0.0.0.0/0\"]\n}\n";
    let repo = Repo::default()
        .with(
            "k8s/a.yaml",
            Some(deployment),
            &deployment.replace("privileged: false", "privileged: true"),
        )
        .with(
            "k8s/b.yaml",
            Some(deployment),
            &deployment.replace("x:1", "x:2"),
        )
        .with("main.tf", None, &(module + terraform))
        .with("trivy.yaml", None, "severity: [LOW]\n")
        .with(".trivyignore", None, "DS-0002\n")
        .with("Dockerfile", None, "FROM a:1\nRUN ls\n")
        .with(
            "api/Dockerfile",
            None,
            "#trivy:ignore:DS-0001\nFROM a\nUSER b\n",
        )
        .with("tests/Dockerfile", None, "FROM a:1\nRUN ls\n");
    let report = real().check_setup(&repo.changes(), &repo).await;
    assert_eq!(report.not_checked, []);
    assert!(listener.accept().is_err(), "it loaded a module");
    use Severity::ShouldFix;
    let expected = [
        ("AWS-0107", 9, ShouldFix),
        ("DS-0002", 1, ShouldFix),
        ("KSV-0017", 12, ShouldFix),
    ];
    assert_eq!(rules(&report), expected);
    let quiet = report.quiet.iter();
    let mut quiet: Vec<_> = quiet
        .map(|quiet| (&*quiet.finding.path, quiet.why))
        .collect();
    quiet.sort_by_key(|(path, _)| *path);
    let expected = [
        ("api/Dockerfile", QuietReason::IgnoreComment),
        ("tests/Dockerfile", QuietReason::Sample),
    ];
    assert_eq!(quiet, expected);
}

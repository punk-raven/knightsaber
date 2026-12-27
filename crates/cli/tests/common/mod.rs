use std::path::Path;
use std::process::Command;

/// Runs git without the settings of the person who runs the tests.
pub fn git(repo: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).args([
        "-c",
        "user.name=dev",
        "-c",
        "user.email=dev@acme.test",
        "-c",
        "commit.gpgsign=false",
    ]);
    let output = command.args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

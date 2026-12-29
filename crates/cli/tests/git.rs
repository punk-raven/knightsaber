#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod common;

use std::fs;
use std::path::PathBuf;

use common::git;
use knightsaber::git::load;
use knightsaber_core::filter::ReviewFilter;

#[tokio::test]
async fn a_line_break_in_a_name_does_not_mix_up_the_other_files() {
    let repo = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("git-names");
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    git(
        &repo,
        &["commit", "--quiet", "--allow-empty", "-m", "Start"],
    );
    git(&repo, &["switch", "--quiet", "-c", "change"]);
    for (name, text) in [
        ("a\nHEAD:d.py", "a = 1\n"),
        ("c.py", "c = 1\n"),
        ("d.py", "d = 1\n"),
    ] {
        fs::write(repo.join(name), text).unwrap();
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "Add files"]);

    let filter = ReviewFilter::new(&[]).unwrap();
    let change = load(&repo, "main", "HEAD", &filter, false).await.unwrap();
    let files = change.files.iter();
    let texts: Vec<_> = files
        .map(|file| (file.diff.path.as_str(), file.content.as_deref()))
        .collect();
    assert_eq!(
        texts,
        [
            ("a\nHEAD:d.py", None),
            ("c.py", Some("c = 1\n")),
            ("d.py", Some("d = 1\n"))
        ]
    );
}

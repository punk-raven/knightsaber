//! Compares two versions of a lock file:
//!
//! `cargo run --release -p knightsaber-scan --example packages -- old/yarn.lock new/yarn.lock`
//!
//! It only counts and sends nothing. With `--ask-osv` at the end it asks the public database, which
//! sends the names and versions of the new packages to <https://osv.dev>.

use std::error::Error;
use std::time::Instant;

use knightsaber_core::diff::{FileDiff, FileStatus};
use knightsaber_scan::{FileTexts, NoText, Osv, PrivateNames, Side, check_packages};

struct TwoFiles {
    name: String,
    old: String,
    new: String,
}

impl FileTexts for TwoFiles {
    async fn text(&self, path: &str, side: Side) -> Result<Option<String>, NoText> {
        let text = match side {
            Side::Old => &self.old,
            Side::New => &self.new,
        };
        Ok((path == self.name).then(|| text.clone()))
    }

    async fn folder(&self, _: &str) -> Result<Vec<String>, NoText> {
        Ok(vec![self.name.clone()])
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [old, new, rest @ ..] = arguments.as_slice() else {
        return Err("two files are needed".into());
    };
    let everything = PrivateNames::new(["*"])?;
    let private = if rest == ["--ask-osv"] {
        PrivateNames::default()
    } else {
        everything
    };
    let texts = TwoFiles {
        name: new.rsplit('/').next().unwrap_or(new).to_owned(),
        old: std::fs::read_to_string(old)?,
        new: std::fs::read_to_string(new)?,
    };
    let name = texts.name.clone();
    let file = FileDiff::from_hunks(name.clone(), name, FileStatus::Modified, "")?;
    let start = Instant::now();
    let report = check_packages(&[file], &texts, &private, &Osv::new()?).await;
    let time = start.elapsed();
    for found in &report.findings {
        let line = found.line.unwrap_or_default();
        println!(
            "{}:{line}\t{}\n\t{}",
            found.path, found.title, found.explanation
        );
    }
    for note in report.notes() {
        println!("{note}");
    }
    println!("{} packages asked about, {time:?}", report.checked);
    Ok(())
}

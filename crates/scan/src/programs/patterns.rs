//! Runs Opengrep with our own rules, and then with those of the repository.

use std::fs;

use knightsaber_core::diff::FileDiff;
use knightsaber_core::finding::Severity;
use serde::Deserialize;

use super::files::{self, ChangedFile, Versions};
use super::report::{Hit, ProgramReport, Unseen, WhyUnseen};
use super::room::Room;
use super::{Programs, failed, run};
use crate::finding::FindingKind;
use crate::texts::FileTexts;

pub(super) const RULES: &str = include_str!("rules.yml");
const MAX_FILES: usize = 100;
const SIDE: &str = "new";
/// An empty list that we write ourselves. Without it, Opengrep leaves out tests and whatever a
/// `.semgrepignore` of the repository names.
const IGNORE_FILE: &str = ".knightsaber-ignore";

pub(super) async fn check(
    programs: &Programs,
    changed: &[FileDiff],
    texts: &impl FileTexts,
    own_rules: Option<&str>,
) -> Result<ProgramReport, WhyUnseen> {
    let is_wanted = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name != IGNORE_FILE && (own_rules.is_some() || has_rules(name))
    };
    let (files, missing) = files::read(changed, texts, is_wanted, Versions::New, MAX_FILES).await;
    let mut report = ProgramReport {
        not_checked: missing.into_iter().map(Unseen::File).collect(),
        ..ProgramReport::default()
    };
    if files.is_empty() {
        return Ok(report);
    }
    let work = async {
        let broken = |error| failed(&programs.opengrep, error);
        let room = Room::new().map_err(broken)?;
        fs::write(room.files().join(IGNORE_FILE), "").map_err(broken)?;
        for file in &files {
            if room.write(SIDE, &file.path, &file.text).is_err() {
                report.not_checked.push(Unseen::File(file.path.clone()));
            }
        }
        let ours = search(programs, &room, RULES).await?;
        if !ours.take_into(&mut report, &files, &room, Author::Us) {
            return Err(failed(&programs.opengrep, "it cannot use our rules"));
        }
        if let Some(rules) = own_rules {
            // A mistake in them must not hide what our rules found.
            let theirs = search(programs, &room, rules).await;
            let is_whole = theirs
                .is_ok_and(|theirs| theirs.take_into(&mut report, &files, &room, Author::Repo));
            if !is_whole {
                report.not_checked.push(Unseen::OwnRules);
            }
        }
        room.close();
        Ok(report)
    };
    programs.in_turn(work).await
}

/// Whether our own rules say something about files with this name.
fn has_rules(name: &str) -> bool {
    let Some((_, ending)) = name.rsplit_once('.') else {
        return false;
    };
    match ending {
        "py" | "pyi" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => true,
        "go" | "java" | "rs" => true,
        "yml" | "yaml" => name.contains("compose"),
        _ => false,
    }
}

async fn search(programs: &Programs, room: &Room, rules: &str) -> Result<Answer, WhyUnseen> {
    let program = &programs.opengrep;
    let config = room.write_own("rules.yml", rules);
    let config = config.map_err(|error| failed(program, error))?;
    // It asks the network only for rules that are named by an address, and it has neither
    // statistics nor a check for new versions.
    let mut args: Vec<_> = [
        "scan",
        "--json",
        "--quiet",
        "--disable-nosem",
        "--no-git-ignore",
        "--no-rewrite-rule-ids",
        "--jobs=1",
        "--timeout=5",
        "--max-memory=512",
        "--semgrepignore-filename",
        IGNORE_FILE,
        "--config",
    ]
    .map(Into::into)
    .into();
    args.push(config.into());
    args.push("--project-root".into());
    args.push(room.files().into());
    args.push(room.files().into());
    let output = run::run(program, args, &[], room, programs.limits).await;
    let output = output.map_err(|error| {
        failed(program, &error);
        WhyUnseen::from(error)
    })?;
    // What serde says could quote the file.
    serde_json::from_slice(&output).map_err(|_| failed(program, "its answer cannot be read"))
}

/// Only what is used here.
#[derive(Deserialize)]
struct Answer {
    results: Vec<Match>,
    #[serde(default)]
    errors: Vec<Problem>,
}

#[derive(Deserialize)]
struct Match {
    check_id: String,
    path: String,
    start: Position,
    end: Position,
    extra: Extra,
}

#[derive(Deserialize)]
struct Position {
    line: u32,
}

#[derive(Deserialize)]
struct Extra {
    #[serde(default)]
    message: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    metadata: serde_json::Value,
    #[serde(default)]
    is_ignored: bool,
}

#[derive(Deserialize)]
struct Problem {
    #[serde(default)]
    level: String,
    #[serde(default)]
    path: Option<String>,
}

/// Who wrote the rules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Author {
    Us,
    Repo,
}

impl Answer {
    /// Returns whether all rules could be used.
    fn take_into(
        self,
        report: &mut ProgramReport,
        files: &[ChangedFile],
        room: &Room,
        author: Author,
    ) -> bool {
        let mut is_whole = true;
        for problem in self.errors {
            let path = problem.path.and_then(|path| room.path_of(SIDE, &path));
            if let Some(path) = path {
                // It took too long, or a part of it could not be read.
                let unseen = Unseen::File(path);
                if !report.not_checked.contains(&unseen) {
                    report.not_checked.push(unseen);
                }
            } else {
                is_whole &= problem.level != "error";
            }
        }
        let hits = self.results.into_iter().filter_map(|found| {
            let title = found.extra.metadata.get("title");
            let title = title.and_then(|title| title.as_str());
            Some(Hit {
                path: room.path_of(SIDE, &found.path)?,
                lines: Some((found.start.line, found.end.line)),
                title: title
                    .unwrap_or("A rule of this repository matches")
                    .to_owned(),
                rule: match author {
                    Author::Us => found.check_id,
                    Author::Repo => format!("{} of this repository", found.check_id),
                },
                explanation: found.extra.message,
                severity: severity(&found.extra.severity),
                is_ignored: found.extra.is_ignored,
            })
        });
        report.add(FindingKind::CodePattern, hits.collect(), files);
        is_whole
    }
}

/// A pattern cannot know what stands around it, so nothing here stops a merge.
fn severity(name: &str) -> Severity {
    match name {
        "ERROR" | "HIGH" | "CRITICAL" => Severity::ShouldFix,
        _ => Severity::Suggestion,
    }
}

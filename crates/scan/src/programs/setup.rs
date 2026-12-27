//! Runs Trivy on files that say how something is built or deployed. It looks for insecure settings
//! only: secrets and packages have checks of their own.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::LazyLock;

use knightsaber_core::diff::FileDiff;
use knightsaber_core::finding::Severity;
use regex::Regex;
use serde::Deserialize;

use super::files::{self, ChangedFile, Versions};
use super::report::{Hit, ProgramReport, Unseen, WhyUnseen};
use super::room::Room;
use super::{Programs, failed, run};
use crate::finding::FindingKind;
use crate::texts::FileTexts;

/// Each is read twice, before and after the change.
const MAX_FILES: usize = 70;
const NEW: &str = "new";
const OLD: &str = "old";
/// Nobody listens there. Nothing should ask the network anyway.
const NO_NETWORK: &str = "http://127.0.0.1:9";
/// Without Helm, whose templates mean nothing without the rest of their chart.
const KINDS: &str = "--misconfig-scanners=dockerfile,kubernetes,terraform,cloudformation,azure-arm";

/// Comments that make Trivy look away. Not `trivy:0.77`, which is the name of an image.
static IGNORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(trivy|tfsec):(ignore|exp|ws)\b").expect("the pattern for comments is valid")
});

pub(super) async fn check(
    programs: &Programs,
    changed: &[FileDiff],
    texts: &impl FileTexts,
) -> Result<ProgramReport, WhyUnseen> {
    let is_wanted = |path: &str| Format::of(path).is_some();
    let (mut files, missing) =
        files::read(changed, texts, is_wanted, Versions::Both, MAX_FILES).await;
    files.retain(|file| Format::of(&file.path).is_some_and(|format| format.is_setup(&file.text)));
    let mut report = ProgramReport {
        not_checked: missing.into_iter().map(Unseen::File).collect(),
        ..ProgramReport::default()
    };
    if files.is_empty() {
        return Ok(report);
    }
    let work = async {
        let room = Room::new().map_err(|error| failed(&programs.trivy, error))?;
        // Without its old version, everything in a file would look new.
        files.retain(|file| {
            let is_written = write_both(&room, file).is_ok();
            if !is_written {
                report.not_checked.push(Unseen::File(file.path.clone()));
            }
            is_written
        });
        let hits = scan(programs, &room).await?.new_hits(&room, &files);
        report.add(FindingKind::InsecureSetup, hits, &files);
        room.close();
        Ok(report)
    };
    programs.in_turn(work).await
}

fn write_both(room: &Room, file: &ChangedFile) -> std::io::Result<()> {
    let is_terraform = Format::of(&file.path) == Some(Format::Terraform);
    if let Some(old) = &file.old {
        room.write(OLD, &file.path, &harmless(old, is_terraform))?;
    }
    room.write(NEW, &file.path, &harmless(&file.text, is_terraform))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Dockerfile,
    Terraform,
    /// Kubernetes, CloudFormation, Azure or something else altogether.
    Data,
}

impl Format {
    fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let first = name.split('.').next().unwrap_or(name);
        let (stem, ending) = name.rsplit_once('.').unwrap_or((name, ""));
        // Terraform can also be JSON, where the name of a block can be written in other ways and
        // `harmless` would miss it.
        if stem.ends_with(".tf") || stem.ends_with(".tofu") {
            return None;
        }
        match ending {
            "tf" | "tofu" => Some(Self::Terraform),
            _ if ["Dockerfile", "Containerfile"].contains(&first)
                || ending.eq_ignore_ascii_case("dockerfile") =>
            {
                Some(Self::Dockerfile)
            }
            "yml" | "yaml" | "json" => Some(Self::Data),
            _ => None,
        }
    }

    /// Whether Trivy has checks for a file with this text.
    fn is_setup(self, text: &str) -> bool {
        let has = |word: &str| text.contains(word);
        self != Self::Data
            || (has("apiVersion") && has("kind"))
            || (has("Resources") && has("AWS::"))
            || has("schema.management.azure.com")
    }
}

/// Changes what would make Trivy look away or load something. All lines keep their numbers.
fn harmless(text: &str, is_terraform: bool) -> String {
    let text = IGNORE.replace_all(text, "${1}_$2");
    if is_terraform {
        // Trivy downloads the modules that a file names, from any address, and has no switch for
        // it. A block has to be called by this very word, so without it there is none. An output is
        // written the same way and loads nothing. Trivy skips a whole file with an unknown block.
        text.replace("module", "output")
    } else {
        text.into_owned()
    }
}

async fn scan(programs: &Programs, room: &Room) -> Result<Answer, WhyUnseen> {
    let program = &programs.trivy;
    let mut args: Vec<_> = [
        "config",
        "--quiet",
        "--format=json",
        // No settings and no list of exceptions, wherever they are.
        "--config=",
        "--ignorefile=",
        // The checks are part of the program.
        "--skip-check-update",
        "--skip-version-check",
        "--disable-telemetry",
        "--timeout=5m",
        KINDS,
        "--cache-dir",
    ]
    .map(Into::into)
    .into();
    args.push(room.work().join("cache").into());
    args.push(room.files().into());
    let env = [
        ("GOMAXPROCS", "1"),
        ("GOMEMLIMIT", "512MiB"),
        ("HTTP_PROXY", NO_NETWORK),
        ("HTTPS_PROXY", NO_NETWORK),
    ];
    let output = run::run(program, args, &env, room, programs.limits).await;
    let output = output.map_err(|error| {
        failed(program, &error);
        WhyUnseen::from(error)
    })?;
    // What serde says could quote the file.
    serde_json::from_slice(&output).map_err(|_| failed(program, "its answer cannot be read"))
}

/// Only what is used here. `Message` is not, because it repeats names from the files.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    /// Always there, so nothing else passes for an answer without findings.
    #[serde(rename = "SchemaVersion")]
    _schema: u32,
    #[serde(default)]
    results: Vec<Scanned>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Scanned {
    #[serde(default)]
    target: String,
    #[serde(default)]
    misconfigurations: Vec<Misconfiguration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Misconfiguration {
    #[serde(rename = "ID")]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    resolution: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    cause_metadata: Cause,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Cause {
    start_line: u32,
    end_line: u32,
}

impl Answer {
    /// Leaves out what the old versions of the files have too. Most checks name a whole block, so
    /// one changed line in it would else bring up everything that was wrong with it before.
    fn new_hits(self, room: &Room, files: &[ChangedFile]) -> Vec<Hit> {
        let files: HashMap<&str, &ChangedFile> =
            files.iter().map(|file| (&*file.path, file)).collect();
        let mut before: HashMap<(String, String), usize> = HashMap::new();
        let mut now: HashMap<(String, String), Vec<Hit>> = HashMap::new();
        for scanned in self.results {
            let old = room.path_of(OLD, &scanned.target);
            let new = room.path_of(NEW, &scanned.target);
            // The least serious ones are about taste, and there are many.
            let found = scanned.misconfigurations.into_iter();
            for one in found.filter(|one| one.severity != "LOW") {
                if let Some(path) = &old {
                    *before.entry((path.clone(), one.id)).or_default() += 1;
                } else if let Some(path) = &new {
                    let key = (path.clone(), one.id.clone());
                    now.entry(key).or_default().push(one.hit(path.clone()));
                }
            }
        }
        let mut hits = Vec::new();
        for (key, mut same) in now {
            let Some(file) = files.get(key.0.as_str()) else {
                continue;
            };
            let known = before.get(&key).copied().unwrap_or_default();
            let new = same.len().saturating_sub(known);
            same.retain(|hit| file.changed_line(hit.lines).is_some());
            // A block that begins on a new line is most likely the new one, then the shortest.
            same.sort_by_key(|hit| {
                let (start, end) = hit.lines.unwrap_or_default();
                (!file.added.contains(&start), end - start, start)
            });
            same.truncate(new);
            for hit in &mut same {
                hit.is_ignored = has_ignore_comment(&file.text, hit.lines);
            }
            hits.extend(same);
        }
        one_comment_for_each_place(&mut hits);
        hits
    }
}

impl Misconfiguration {
    fn hit(self, path: String) -> Hit {
        let Cause {
            start_line: start,
            end_line: end,
        } = self.cause_metadata;
        Hit {
            path,
            lines: (start > 0).then_some((start, end.max(start))),
            rule: format!("{} of Trivy", self.id),
            title: self.title.trim_end_matches('.').to_owned(),
            explanation: format!("{}.", self.resolution.trim_end_matches('.')),
            severity: match self.severity.as_str() {
                "CRITICAL" | "HIGH" => Severity::ShouldFix,
                _ => Severity::Suggestion,
            },
            is_ignored: false,
        }
    }
}

/// Whether such a comment is on these lines or on the one above. Without lines, anywhere counts.
fn has_ignore_comment(text: &str, lines: Option<(u32, u32)>) -> bool {
    let (start, end) = lines.unwrap_or((1, u32::MAX));
    let mut numbered = (1..).zip(text.lines());
    numbered.any(|(number, line)| (start - 1..=end).contains(&number) && IGNORE.is_match(line))
}

/// A single new block can have ten problems. The worst gets a comment, and the others are listed.
fn one_comment_for_each_place(hits: &mut [Hit]) {
    hits.sort_by_cached_key(|hit| {
        (
            hit.path.clone(),
            hit.lines,
            hit.is_ignored,
            Reverse(hit.severity),
            hit.rule.clone(),
        )
    });
    let mut last = None;
    for hit in hits {
        let place = Some((hit.path.clone(), hit.lines));
        if last == place {
            hit.severity = Severity::Suggestion;
        }
        last = place;
    }
}

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use knightsaber_core::finding::Finding;
use knightsaber_engine::{Candidates, DropCause, Impact, Ruling};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::manifest::{Case, Manifest};

const SETTINGS_FILE: &str = "run.json";
const VERDICTS_FILE: &str = "verdicts.json";
const CASES_DIR: &str = "cases";

/// What must stay the same for the results of one run to be comparable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub finder: String,
    pub verifier: String,
    pub summarizer: String,
    pub batch_chars: usize,
    pub max_batches: usize,
    pub max_findings: usize,
    #[serde(default)]
    pub instructions: String,
    /// Whether the finder saw who uses what a change alters.
    #[serde(default)]
    pub shows_callers: bool,
    /// Whether the verifier could ask for more code.
    #[serde(default)]
    pub looks_up: bool,
    /// Whether the findings were also weighed against the change.
    #[serde(default)]
    pub weighs_findings: bool,
    /// Whether large repositories were read only as far as the server does.
    #[serde(default)]
    pub as_server: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResult {
    pub case: String,
    pub base: String,
    pub head: String,
    /// What the case counts against the spending limit, over all its attempts.
    pub charged_usd: f64,
    pub outcome: Outcome,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Reviewed(SavedReview),
    Failed(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedReview {
    /// What became a comment.
    pub findings: Vec<SavedFinding>,
    #[serde(default)]
    pub minor: Vec<SavedFinding>,
    /// Everything the finder reported, so that other verifiers can check the same.
    #[serde(default)]
    pub candidates: Candidates,
    /// Findings the verifier did not let through, kept to see whether it drops real bugs.
    #[serde(default, alias = "refuted")]
    pub dropped: Vec<SavedDropped>,
    pub files_left_out: Vec<String>,
    pub ungrounded: usize,
    pub over_limit: usize,
    #[serde(default)]
    pub cut_off: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub unpriced_calls: u32,
    pub seconds: f64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedFinding {
    pub finding: Finding,
    /// False when the lines are outside the change, so it could not become an inline comment.
    pub inline: bool,
    #[serde(default)]
    pub uncertain: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedDropped {
    pub finding: Finding,
    pub cause: Option<DropCause>,
    pub reason: String,
    pub ruling: Option<Ruling>,
    pub impact: Option<Impact>,
}

/// Points at one bug and one finding of a case, both counted from 1: `case/bug/finding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitId {
    pub case: String,
    pub bug: usize,
    pub finding: usize,
}

impl fmt::Display for HitId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}/{}", self.case, self.bug, self.finding)
    }
}

impl FromStr for HitId {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let [case, bug, finding] = text.split('/').collect::<Vec<_>>()[..] else {
            bail!("expected case/bug/finding");
        };
        Ok(Self {
            case: case.to_owned(),
            bug: bug.parse().context("the bug is not a number")?,
            finding: finding.parse().context("the finding is not a number")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed,
    Rejected,
}

pub type Verdicts = BTreeMap<String, Verdict>;

/// The folder that holds the results of one run.
pub struct RunDir(PathBuf);

impl RunDir {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn start(&self, settings: &Settings) -> Result<()> {
        std::fs::create_dir_all(self.0.join(CASES_DIR))
            .with_context(|| format!("could not create {}", self.0.display()))?;
        let path = self.0.join(SETTINGS_FILE);
        match read_json::<Settings>(&path)? {
            Some(earlier) => ensure!(
                earlier == *settings,
                "{} was started with other models or limits; use a new folder",
                self.0.display()
            ),
            None => write_json(&path, settings)?,
        }
        Ok(())
    }

    /// Fails when the case has changed, because old findings would be scored against the wrong lines.
    pub fn result(&self, case: &Case) -> Result<Option<CaseResult>> {
        let result: Option<CaseResult> = read_json(&self.case_path(&case.id))?;
        if let Some(result) = &result {
            ensure!(
                result.base == case.base && result.head == case.head,
                "case {} changed after it was reviewed; use a new folder",
                case.id
            );
        }
        Ok(result)
    }

    pub fn save(&self, result: &CaseResult) -> Result<()> {
        write_json(&self.case_path(&result.case), result)
    }

    pub fn candidates(&self, case: &Case) -> Result<Candidates> {
        match self.result(case)?.map(|result| result.outcome) {
            Some(Outcome::Reviewed(review)) => Ok(review.candidates),
            _ => bail!("{} has no review of case {}", self.0.display(), case.id),
        }
    }

    pub fn verdicts(&self) -> Result<Verdicts> {
        Ok(read_json(&self.0.join(VERDICTS_FILE))?.unwrap_or_default())
    }

    /// Accepts any finding of the case, so a person can also credit one that is far from the expected lines.
    pub fn judge(&self, manifest: &Manifest, hit: &HitId, verdict: Verdict) -> Result<()> {
        let case = manifest
            .cases
            .iter()
            .find(|case| case.id == hit.case)
            .with_context(|| format!("there is no case {}", hit.case))?;
        ensure!(
            (1..=case.bugs.len()).contains(&hit.bug),
            "case {} has {} bugs",
            case.id,
            case.bugs.len()
        );
        let Some(Outcome::Reviewed(review)) = self.result(case)?.map(|result| result.outcome)
        else {
            bail!("case {} has no review in this run", case.id);
        };
        ensure!(
            (1..=review.findings.len()).contains(&hit.finding),
            "case {} has {} findings",
            case.id,
            review.findings.len()
        );
        let mut verdicts = self.verdicts()?;
        verdicts.insert(hit.to_string(), verdict);
        write_json(&self.0.join(VERDICTS_FILE), &verdicts)
    }

    fn case_path(&self, id: &str) -> PathBuf {
        self.0.join(CASES_DIR).join(format!("{id}.json"))
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("{} is damaged", path.display()))
}

/// The rename keeps an interrupted write from leaving half a file behind.
fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, serde_json::to_string_pretty(value)?)
        .and_then(|()| std::fs::rename(&partial, path))
        .with_context(|| format!("could not write {}", path.display()))
}

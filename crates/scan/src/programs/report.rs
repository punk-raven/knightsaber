//! What a program found and missed, in the form that all scanners share.

use std::collections::{HashMap, HashSet};

use knightsaber_core::finding::Severity;

use super::files::ChangedFile;
use super::run::RunError;
use crate::finding::{FindingKind, ScanFinding};
use crate::secrets::{QuietReason, QuietSecret, mark, some_of};
use crate::words::{count, plain};

/// More than anybody reads. What is over the limit is counted.
const MAX_FINDINGS: usize = 50;
const MAX_TITLE_CHARS: usize = 120;
const MAX_TEXT_CHARS: usize = 600;

/// What one of the programs found in the changed lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgramReport {
    pub findings: Vec<ScanFinding>,
    /// Findings that should not interrupt anybody. The panel can list them with their reason.
    pub quiet: Vec<QuietSecret>,
    /// How many further findings were left out.
    pub more: usize,
    pub not_checked: Vec<Unseen>,
}

/// Something that was not checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unseen {
    Everything(WhyUnseen),
    /// The path of a changed file.
    File(String),
    /// The rules that the repository adds, or some of them.
    OwnRules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhyUnseen {
    /// The program is not on this server.
    NotInstalled,
    Failed,
    TooSlow,
    TooMuchOutput,
    /// Other reviews used the programs all the time.
    Busy,
}

impl From<RunError> for WhyUnseen {
    fn from(error: RunError) -> Self {
        match error {
            RunError::Broken(_) => Self::Failed,
            RunError::TooSlow => Self::TooSlow,
            RunError::TooMuchOutput => Self::TooMuchOutput,
        }
    }
}

impl ProgramReport {
    pub(super) fn nothing(why: WhyUnseen) -> Self {
        Self {
            not_checked: vec![Unseen::Everything(why)],
            ..Self::default()
        }
    }

    /// Why nothing at all was checked.
    #[must_use]
    pub fn failure(&self) -> Option<WhyUnseen> {
        self.not_checked.iter().find_map(|unseen| match unseen {
            Unseen::Everything(why) => Some(*why),
            _ => None,
        })
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.not_checked.is_empty()
    }

    /// Says in sentences what was not checked for `what`. Paths are in it as they are, so escape
    /// them.
    #[must_use]
    pub fn notes(&self, what: &str) -> Vec<String> {
        let mut notes = Vec::new();
        let mut files = Vec::new();
        for unseen in &self.not_checked {
            match unseen {
                Unseen::Everything(why) => {
                    let why = match why {
                        WhyUnseen::NotInstalled => "the program for it is not installed",
                        WhyUnseen::Failed => "the program failed",
                        WhyUnseen::TooSlow => "the program took too long",
                        WhyUnseen::TooMuchOutput => "the answer of the program was too long",
                        WhyUnseen::Busy => "the program was busy with other reviews",
                    };
                    notes.push(format!("Not checked for {what}, because {why}."));
                }
                Unseen::File(path) => files.push(path.as_str()),
                Unseen::OwnRules => notes.push(format!(
                    "Some or all rules in {} could not be used.",
                    super::OWN_RULES_PATH
                )),
            }
        }
        if !files.is_empty() {
            let files = some_of(&files);
            notes.push(format!("Not or only partly checked for {what}: {files}."));
        }
        if self.more > 0 {
            let more = count(self.more, "more finding");
            notes.push(format!("Found and not listed: {more} for {what}."));
        }
        notes
    }

    /// Adds what a program says about changed lines.
    pub(super) fn add(&mut self, kind: FindingKind, hits: Vec<Hit>, files: &[ChangedFile]) {
        let by_path: HashMap<&str, &ChangedFile> =
            files.iter().map(|file| (&*file.path, file)).collect();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut matches = HashSet::new();
        for hit in hits {
            let Some(file) = by_path.get(&*hit.path) else {
                continue;
            };
            // A program can give the same match once for each way in which its rule fits.
            if !matches.insert((hit.path.clone(), hit.rule.clone(), hit.lines)) {
                continue;
            }
            let Some(line) = file.changed_line(hit.lines) else {
                continue;
            };
            let first = hit.lines.map_or(line, |(start, _)| start);
            // The number of a line changes with every push, so its text and its place among equal
            // ones tell it apart. About a whole file there is nothing more to say.
            let code = hit.lines.and_then(|_| file.line(first));
            let code = mark(code.unwrap_or_default().trim());
            let identity = format!("{} {code:04x}", hit.rule);
            let nth = seen
                .entry(format!("{} {identity}", hit.path))
                .and_modify(|nth| *nth += 1)
                .or_default();
            let identity = format!("{identity} {nth}");
            let why = if hit.is_ignored {
                Some(QuietReason::IgnoreComment)
            } else {
                file.is_example.then_some(QuietReason::Sample)
            };
            if self.findings.len() + self.quiet.len() >= MAX_FINDINGS {
                self.more += 1;
                // A quiet one makes room for one that somebody should see.
                if why.is_some() || self.quiet.pop().is_none() {
                    continue;
                }
            }
            let finding = ScanFinding {
                kind,
                path: hit.path,
                line: Some(line),
                severity: hit.severity,
                uncertain: false,
                title: plain(&hit.title, MAX_TITLE_CHARS),
                explanation: format!(
                    "{} Rule: {}.",
                    plain(&hit.explanation, MAX_TEXT_CHARS),
                    plain(&hit.rule, MAX_TITLE_CHARS)
                ),
                advisories: Vec::new(),
                identity,
            };
            match why {
                Some(why) => self.quiet.push(QuietSecret { finding, why }),
                None => self.findings.push(finding),
            }
        }
    }
}

/// Something that a program says about a file.
#[derive(Debug)]
pub(super) struct Hit {
    pub path: String,
    /// The first and the last line. Missing when it is about the whole file.
    pub lines: Option<(u32, u32)>,
    pub rule: String,
    pub title: String,
    pub explanation: String,
    pub severity: Severity,
    /// A comment of the author asks to look away.
    pub is_ignored: bool,
}

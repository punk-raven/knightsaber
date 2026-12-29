//! Finds written rules, comments and docstrings that a pull request leaves in disagreement with the
//! code.
//!
//! Both checks end with a look that tries to reject what was found. They get a small part of the
//! money and time of a review, and whatever goes wrong in them, the rest of the review goes on.

mod before;
mod comments;
mod language;
mod notes;
pub(crate) mod prompt;
mod rules;

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::time::Duration;

use knightsaber_core::finding::{Finding, Severity};
use knightsaber_llm::{CallStep, GatewayKind, LlmError, Usage, UsedUp};
use serde::{Deserialize, Serialize};

pub(crate) use self::before::before;
pub(crate) use self::language::{Language, blank};
use crate::batch::NotReviewed;
use crate::crew::Crew;
use crate::knowledge::{is_document, is_limit, is_rule_file};
use crate::review::{DropCause, DroppedFinding, PullRequest};
use crate::verify::{Impact, Ruling};
use crate::vet::{Checked, FindingCalls};

/// The most that both checks of one review may cost together. Usual models need far less.
const MAX_USD: f64 = 0.5;
/// After this, no further call begins.
const MAX_TIME: Duration = Duration::from_secs(240);
/// Findings of both checks together.
const MAX_FINDINGS: usize = 3;

const TOO_MANY: &str = "there is too much new text for one review";
pub(crate) const NO_MONEY: &str = "the spending limit was reached";
const NO_TIME: &str = "it took too long";
pub(crate) const NO_MODEL: &str = "its model cannot be used";
pub(crate) const NO_ANSWER: &str = "the model gave no usable answer";
pub(crate) const EDITED_PROMPT: &str = "the model gave no usable answer, and its prompt was edited";

/// Whether nothing but a comment or a docstring stands on a line, which is counted from 1.
pub(crate) fn is_only_comment(path: &str, content: &str, line: u32) -> bool {
    let at = line.saturating_sub(1) as usize;
    if let Some(language) = Language::with_marks(path) {
        let mut comments = language.comments(content).into_iter();
        return comments.any(|comment| comment.is_alone && comment.lines.contains(&at));
    }
    let text = content.lines().nth(at).unwrap_or_default().trim_start();
    let marks = ["//", "/*", "*", "#", "--", "<!--", ";", "\"\"\"", "'''"];
    marks.iter().any(|mark| text.starts_with(mark))
}

/// Which texts of a pull request are compared with the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocChecks {
    /// New and changed rules in files such as AGENTS.md.
    pub rules: bool,
    /// Comments and docstrings that were changed, or whose code was.
    pub comments: bool,
}

impl Default for DocChecks {
    fn default() -> Self {
        Self {
            rules: true,
            comments: true,
        }
    }
}

impl DocChecks {
    /// Whether the check of changed rules needs all files that
    /// [`Repository::reads`](crate::knowledge::Repository::reads) accepts, given the paths that a
    /// pull request changes.
    pub fn needs_whole_repository<'a>(self, paths: impl IntoIterator<Item = &'a str>) -> bool {
        let mut paths = paths.into_iter();
        self.rules && paths.any(|path| is_rule_file(path) || is_document(path))
    }
}

/// What the checks found out.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// Without their sorting, the most important first.
    pub findings: Vec<(Finding, FindingCalls)>,
    pub dropped: Vec<DroppedFinding>,
    /// Texts that were not compared with the code, and why.
    pub unchecked: Vec<NotReviewed>,
    pub ungrounded: usize,
    pub usage: Usage,
    pub gateways: BTreeSet<GatewayKind>,
    /// Files whose check a limit has stopped.
    stopped: BTreeSet<String>,
}

/// Why something that was found is not reported.
enum Drop {
    Rejected(String),
    Repeat(String),
    OverLimit,
}

impl Found {
    fn leave_out(&mut self, path: &str, reason: &'static str) {
        if !self.unchecked.iter().any(|own| own.path == path) {
            self.unchecked.push(NotReviewed {
                path: path.to_owned(),
                reason,
            });
        }
    }

    fn stop<'a>(&mut self, paths: impl Iterator<Item = &'a str>) {
        self.stopped.extend(paths.map(str::to_owned));
    }

    /// `steps` are those that may have been asked.
    fn fail<'a>(
        &mut self,
        paths: impl Iterator<Item = &'a str>,
        error: &LlmError,
        crew: &Crew,
        steps: &[CallStep],
    ) {
        if is_limit(error) {
            self.stop(paths);
            return;
        }
        let reason = match error {
            LlmError::NoGateway => NO_MODEL,
            error if crew.prompts.may_any_explain(steps, error) => EDITED_PROMPT,
            _ => NO_ANSWER,
        };
        tracing::warn!(%error, "going on without comparing some texts with the code");
        for path in paths {
            self.leave_out(path, reason);
        }
    }

    fn drop(&mut self, finding: Finding, calls: FindingCalls, why: Drop) {
        let (cause, ruling, reason) = match why {
            Drop::Rejected(reason) => (DropCause::Verifier, Ruling::Refuted, reason),
            Drop::Repeat(reason) => (DropCause::Repeat, Ruling::Confirmed, reason),
            Drop::OverLimit => (DropCause::OverLimit, Ruling::Unclear, String::new()),
        };
        let checked = Checked {
            ruling,
            ..checked(finding, calls)
        };
        self.dropped.push(checked.drop(cause, &reason));
    }

    fn add(&mut self, other: Self) {
        self.findings.extend(other.findings);
        self.dropped.extend(other.dropped);
        for NotReviewed { path, reason } in other.unchecked {
            self.leave_out(&path, reason);
        }
        self.ungrounded += other.ungrounded;
        self.usage += other.usage;
        self.gateways.extend(other.gateways);
        self.stopped.extend(other.stopped);
    }
}

pub(crate) fn checked(finding: Finding, calls: FindingCalls) -> Checked {
    let impact = if finding.severity == Severity::MustFix {
        Impact::High
    } else {
        Impact::Low
    };
    Checked {
        finding,
        ruling: Ruling::Confirmed,
        impact,
        is_checked: true,
        prompt: None,
        is_from_docs: true,
        must_stop: false,
        label_reason: None,
        calls,
    }
}

/// Never fails, because the rest of the review is worth more. It makes no call when the pull
/// request has nothing to compare.
pub(crate) async fn check(crew: &Crew, checks: DocChecks, pull_request: &PullRequest) -> Found {
    let files = pull_request.files.iter();
    let files: Vec<_> = files.filter(|file| !file.already_reviewed).collect();
    let codebase = &pull_request.codebase;
    let (crew, share) = crew.sharing(MAX_USD, MAX_TIME);
    let rules = async {
        if checks.rules {
            rules::check(&crew, &files, codebase).await
        } else {
            Found::default()
        }
    };
    let comments = async {
        if checks.comments {
            comments::check(&crew, &files, codebase).await
        } else {
            Found::default()
        }
    };
    let (mut found, comments) = futures_util::join!(rules, comments);
    found.add(comments);
    let reason = match share.used_up() {
        Some(UsedUp::Time) => NO_TIME,
        Some(UsedUp::Money) | None => NO_MONEY,
    };
    for path in std::mem::take(&mut found.stopped) {
        found.leave_out(&path, reason);
    }
    found
        .findings
        .sort_by_key(|(finding, _)| Reverse(finding.severity));
    let over = MAX_FINDINGS.min(found.findings.len());
    for (finding, calls) in found.findings.split_off(over) {
        found.drop(finding, calls, Drop::OverLimit);
    }
    found
}

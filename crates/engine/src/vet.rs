use std::fmt;

use knightsaber_core::diff::LineKind;
use knightsaber_core::finding::Finding;
use knightsaber_llm::{CallId, PromptId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::batch::Batch;
use crate::redact::{Syntax, show_lines};
use crate::review::{DropCause, DroppedFinding};
use crate::verify::{Impact, Ruling};

const MIN_PROOF_CHARS: usize = 8;

/// Identifies a finding by the code it is about, so it survives moved lines and reworded text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    #[must_use]
    pub fn of(finding: &Finding) -> Self {
        let mut hash = Sha256::new();
        hash.update(&finding.path);
        hash.update([0]);
        hash.update(squash(&finding.evidence));
        Self(hex::encode(&hash.finalize()[..16]))
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<String> for Fingerprint {
    /// Restores a fingerprint that was stored earlier.
    fn from(stored: String) -> Self {
        Self(stored)
    }
}

/// Drops findings about files the model was not shown and findings whose quoted code does not exist.
pub fn is_grounded(finding: &Finding, batch: &Batch<'_>) -> bool {
    let quoted = squash(&finding.evidence);
    if quoted.is_empty() {
        return false;
    }
    batch
        .files
        .iter()
        .filter(|file| file.diff.path == finding.path)
        .any(|file| {
            let shown =
                |lines: Vec<&str>| squash(&show_lines(lines, Syntax::of(&file.diff.path)).concat());
            let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
            let side = |without: LineKind| {
                let text: Vec<&str> = lines
                    .clone()
                    .filter(|line| line.kind != without)
                    .map(|line| line.text.as_str())
                    .collect();
                shown(text)
            };
            side(LineKind::Removed).contains(&quoted)
                || side(LineKind::Added).contains(&quoted)
                || file
                    .content
                    .as_deref()
                    .is_some_and(|content| shown(content.lines().collect()).contains(&quoted))
        })
}

/// Whether a finding quotes a line that the change added.
pub fn quotes_added(finding: &Finding, batch: &Batch<'_>) -> bool {
    let quoted: Vec<String> = finding.evidence.lines().map(squash).collect();
    let mut files = batch.files.iter();
    let own = files.find(|file| file.diff.path == finding.path);
    let lines = own.into_iter().flat_map(|file| &file.diff.hunks);
    let mut added = lines
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.kind == LineKind::Added)
        .map(|line| show_lines([line.text.as_str()], Syntax::of(&finding.path)).concat());
    added.any(|line| {
        let line = squash(&line);
        // A quote can also be a part of a line.
        quoted
            .iter()
            .any(|quote| !quote.is_empty() && line.contains(quote.as_str()))
    })
}

/// Leaves only what matters when code is compared with a quote of it.
pub fn squash(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Whether a quote has any lines, and all of them stand in what was shown, which is squashed.
pub fn is_shown(quote: &str, shown: &str) -> bool {
    let mut lines = quote
        .lines()
        .map(squash)
        .filter(|line| !line.is_empty())
        .peekable();
    lines.peek().is_some() && lines.all(|line| shown.contains(&line))
}

/// Whether squashed code is long enough to say something. A closing bracket is not.
pub fn is_long(code: &str) -> bool {
    code.chars().count() >= MIN_PROOF_CHARS
}

/// The calls to a model that a finding went through. One call is about several findings.
///
/// A step that was left out or that gave no answer has none, and nor has anything from before calls
/// were recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FindingCalls {
    pub found_by: Option<CallId>,
    pub verified_by: Option<CallId>,
    pub sorted_by: Option<CallId>,
    /// Only for one that would have stopped the merge.
    pub doubted_by: Option<CallId>,
}

impl FindingCalls {
    /// Lists them in the order they were made.
    pub fn iter(self) -> impl Iterator<Item = CallId> {
        let calls = [
            self.found_by,
            self.verified_by,
            self.sorted_by,
            self.doubted_by,
        ];
        calls.into_iter().flatten()
    }
}

/// A finding that the verifier did not refute.
#[derive(Debug)]
pub struct Checked {
    pub finding: Finding,
    pub ruling: Ruling,
    pub impact: Impact,
    /// Somebody looked at it. Otherwise the ruling and the impact are only the most careful guess.
    pub is_checked: bool,
    /// The custom prompt that found it.
    pub prompt: Option<PromptId>,
    /// It is about a text that does not fit the code, and that check has its own rule for labels.
    pub is_from_docs: bool,
    /// The verifier and the triage agree that it stops the merge. Only known after sorting.
    pub must_stop: bool,
    /// Why it has its label, when that was looked at once more.
    pub label_reason: Option<String>,
    pub calls: FindingCalls,
}

impl Checked {
    /// Whether to look at its label once more.
    pub fn may_be_must_fix(&self) -> bool {
        self.must_stop && self.prompt.is_none() && !self.is_from_docs
    }

    /// The code that was shown does not prove it.
    pub fn uncertain(&self) -> bool {
        self.ruling != Ruling::Confirmed
    }

    /// The check against the code confirmed serious harm.
    pub fn is_proven_harm(&self) -> bool {
        self.is_checked && !self.uncertain() && self.impact == Impact::High
    }

    pub fn drop(self, cause: DropCause, reason: &str) -> DroppedFinding {
        DroppedFinding {
            finding: self.finding,
            cause,
            reason: reason.to_owned(),
            ruling: self.ruling,
            impact: self.impact,
            prompt: self.prompt,
            calls: self.calls,
        }
    }
}

/// Sorts the most important first, for when nothing better orders them.
pub fn rank(findings: &mut [Checked]) {
    findings.sort_by(|first, second| {
        let (a, b) = (&first.finding, &second.finding);
        b.severity
            .cmp(&a.severity)
            .then_with(|| (first.impact != Impact::High).cmp(&(second.impact != Impact::High)))
            .then_with(|| first.uncertain().cmp(&second.uncertain()))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::finding::{Category, Severity};

    #[test]
    fn a_fingerprint_survives_moved_lines_and_new_wording() {
        let finding = |path: &str, line: u32, title: &str, evidence: &str| Finding {
            path: path.into(),
            start_line: line,
            end_line: line,
            severity: Severity::MustFix,
            category: Category::FunctionalCorrectness,
            title: title.into(),
            explanation: String::new(),
            example: String::new(),
            evidence: evidence.into(),
            replacement: None,
            rule: None,
        };
        let first = Fingerprint::of(&finding("a.py", 1, "Wrong", "return  x"));
        assert_eq!(
            first,
            Fingerprint::of(&finding("a.py", 9, "Bad", "return x\n"))
        );
        assert_ne!(
            first,
            Fingerprint::of(&finding("b.py", 1, "Wrong", "return x"))
        );
        assert_ne!(
            first,
            Fingerprint::of(&finding("a.py", 1, "Wrong", "return y"))
        );
    }
}

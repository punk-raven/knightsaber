//! What people already decided about findings of a pull request, which must not come up again.

use std::fmt::Write;
use std::ops::RangeInclusive;

use knightsaber_core::finding::{Category, Finding};
use sha2::{Digest, Sha256};

use crate::code_map::definition_around;
use crate::redact::show_line;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub path: String,
    pub category: Category,
    /// Where its code is now. `None` when the code has changed since.
    pub lines: Option<RangeInclusive<u32>>,
    pub title: String,
    pub explanation: String,
    /// Who decided what, for people. The models do not see it.
    pub decision: String,
}

impl Settled {
    /// Whether a finding is about the same thing at the same lines.
    pub(crate) fn covers(&self, finding: &Finding) -> bool {
        let overlaps = self.lines.as_ref().is_some_and(|lines| {
            *lines.start() <= finding.end_line && finding.start_line <= *lines.end()
        });
        overlaps && self.path == finding.path && self.category == finding.category
    }
}

/// Identifies the function or class around some lines, or the whole file where that is not known, so
/// that a decision ends as soon as anything there changes. The lines are counted from 1.
#[must_use]
pub fn surroundings_id(path: &str, content: &str, lines: &RangeInclusive<u32>) -> String {
    let index = |line: u32| line.saturating_sub(1) as usize;
    let lines = index(*lines.start())..=index(*lines.end());
    let around = definition_around(path, content, &lines).unwrap_or(0..usize::MAX);
    let mut hash = Sha256::new();
    // The space before a line has a meaning in some languages.
    for line in content.lines().skip(around.start).take(around.len()) {
        hash.update(line.trim_end());
        hash.update([0]);
    }
    hex::encode(&hash.finalize()[..16])
}

/// Lists them for the triage, numbered after the `findings` that it sorts.
pub(crate) fn add_settled(prompt: &mut String, settled: &[Settled], findings: usize) {
    if settled.is_empty() {
        return;
    }
    prompt.push_str(
        "\nThe team has already decided about the findings below. Give no decision for them and do \
         not rank them. When a finding above has the same cause as one of them in the same file, \
         name its number in same_cause_as.\n",
    );
    for (number, own) in (findings + 1..).zip(settled) {
        let path = show_line(&own.path);
        let _ = writeln!(prompt, "\n{number}. {path} ({}, decided)", own.category);
        let _ = writeln!(prompt, "{}", show_line(&own.title));
        let _ = writeln!(prompt, "{}", show_line(&own.explanation));
    }
}

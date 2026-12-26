//! Chooses which findings interrupt the author, by comparing all of a pull request with each other.

use std::collections::HashMap;
use std::fmt::Write;

use knightsaber_core::finding::{Category, Severity};
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::crew::Crew;
use crate::prompt::{ASKED_FOR_TRIAGE, TRIAGE, describe, user_prompt};
use crate::redact::{hide_tokens, show_line};
use crate::review::{DropCause, DroppedFinding, PullRequest, ReviewOptions, file_list};
use crate::vet::Checked;

const MAX_OUTPUT_TOKENS: u32 = 32_000;
/// Every change may get this many comments, and one more for each `LINES_PER_COMMENT` lines.
const MIN_COMMENTS: usize = 3;
const LINES_PER_COMMENT: usize = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Tier {
    List,
    Comment,
    Stop,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Decision {
    /// The number of the finding.
    finding: usize,
    reason: String,
    same_cause_as: Option<usize>,
    tier: Tier,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Triage {
    decisions: Vec<Decision>,
    /// Numbers of findings, the most important first.
    ranking: Vec<usize>,
}

#[derive(Debug, Default)]
pub struct Sorted {
    pub comments: Vec<Checked>,
    pub minor: Vec<Checked>,
    pub dropped: Vec<DroppedFinding>,
}

/// The findings are numbered from 1.
pub async fn triage(
    crew: &Crew,
    findings: &[Checked],
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<Completion<Triage>, LlmError> {
    let mut changes = format!("{}\nFindings:\n", file_list(pull_request));
    let mut names_rules = false;
    for (number, checked) in (1..).zip(findings) {
        let finding = &checked.finding;
        let _ = writeln!(
            changes,
            "\n{number}. {}:{}-{} ({}{})",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
            finding.category,
            if checked.uncertain() {
                ", not certain"
            } else {
                ""
            },
        );
        names_rules |= describe(&mut changes, finding, &options.rules);
        if checked.prompt.is_some() {
            changes.push_str("The team asked for this kind of finding.\n");
        }
    }
    let mut system = crew.prompts.system_with_rules(&TRIAGE, names_rules);
    if findings.iter().any(|checked| checked.prompt.is_some()) {
        system.push_str(ASKED_FOR_TRIAGE);
    }
    let user = user_prompt(pull_request, &options.instructions, &changes, "");
    crew.model(CallStep::Sort)
        .complete(&Prompt {
            purpose: Purpose::of(CallStep::Sort),
            system: &system,
            user: &hide_tokens(&user),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
        .await
}

/// Findings without a decision keep their order and are judged by what is known about them.
pub fn sort(
    triage: &Triage,
    findings: Vec<Checked>,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Sorted {
    let decisions: HashMap<usize, &Decision> = triage
        .decisions
        .iter()
        .map(|decision| (decision.finding, decision))
        .collect();
    let known = 1..=findings.len();
    let points_to = |number: usize| {
        let other = decisions.get(&number)?.same_cause_as?;
        (other != number && known.contains(&other)).then_some(other)
    };
    // Only the finding that the others point to stays, so it must not point to another itself.
    let repeats = |number: usize| points_to(number).filter(|other| points_to(*other).is_none());
    let own_tier = |number: usize, checked: &Checked| {
        decisions.get(&number).map_or_else(
            || {
                let is_clear =
                    !checked.uncertain() && checked.finding.severity == Severity::MustFix;
                if is_clear { Tier::Comment } else { Tier::List }
            },
            |decision| decision.tier,
        )
    };
    let mut tiers: HashMap<usize, Tier> = (1..)
        .zip(&findings)
        .map(|(number, checked)| (number, own_tier(number, checked)))
        .collect();
    for (number, checked) in (1..).zip(&findings) {
        if let Some(tier) = repeats(number).and_then(|other| tiers.get_mut(&other)) {
            *tier = own_tier(number, checked).max(*tier);
        }
    }

    let mut sorted = Sorted::default();
    let mut waiting = Vec::new();
    for (number, checked) in (1..).zip(findings) {
        let reason = decisions
            .get(&number)
            .map_or("", |decision| &decision.reason);
        if repeats(number).is_some() {
            sorted.dropped.push(checked.drop(DropCause::Repeat, reason));
        } else {
            let place = triage.ranking.iter().position(|ranked| *ranked == number);
            waiting.push((tiers[&number], place.unwrap_or(usize::MAX), reason, checked));
        }
    }
    waiting.sort_by_key(|(tier, place, ..)| (std::cmp::Reverse(*tier), *place));
    let limit = comment_limit(options, pull_request);
    for (tier, _, reason, checked) in waiting {
        // Architecture findings have their own places, because they do not become inline comments.
        let is_architecture =
            |checked: &Checked| checked.finding.category == Category::Architecture;
        let same_kind = sorted
            .comments
            .iter()
            .filter(|other| is_architecture(other) == is_architecture(&checked));
        let fits = same_kind.count() < limit;
        if tier == Tier::Stop || (tier == Tier::Comment && fits) {
            sorted.comments.push(checked);
        } else if sorted.minor.len() < options.max_minor {
            sorted.minor.push(checked);
        } else {
            sorted
                .dropped
                .push(checked.drop(DropCause::OverLimit, reason));
        }
    }
    sorted
}

fn comment_limit(options: &ReviewOptions, pull_request: &PullRequest) -> usize {
    let new = pull_request
        .files
        .iter()
        .filter(|file| !file.already_reviewed);
    let lines: usize = new.map(|file| file.diff.changed_lines()).sum();
    (MIN_COMMENTS + lines / LINES_PER_COMMENT).min(options.max_findings)
}

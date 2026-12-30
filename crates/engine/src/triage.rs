//! Chooses which findings interrupt the author, by comparing all of a pull request with each other.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use knightsaber_core::finding::{Category, RuleId, Severity};
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::again::{EarlierFinding, Fate};
use crate::crew::Crew;
use crate::prompt::{
    AGAIN_FOR_TRIAGE, ASKED_FOR_TRIAGE, STYLE_FOR_TRIAGE, TRIAGE, describe, user_prompt,
};
use crate::redact::{hide_tokens, show_line};
use crate::review::{DropCause, DroppedFinding, PullRequest, ReviewOptions, file_list};
use crate::settled::add_settled;
use crate::verify::Impact;
use crate::vet::Checked;
use crate::weigh::{Weight, Weights};

const MAX_OUTPUT_TOKENS: u32 = 32_000;
/// Every change may get this many comments, and one more for each `LINES_PER_COMMENT` lines.
const MIN_COMMENTS: usize = 3;
const LINES_PER_COMMENT: usize = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Tier {
    Drop,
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
    /// Only asked for after an earlier review.
    #[serde(skip)]
    compared: Vec<Compared>,
}

/// How a finding relates to the earlier reviews.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Compared {
    /// The number of the finding.
    finding: usize,
    reason: String,
    /// The number of the earlier finding that says the same.
    same_as: Option<usize>,
    because_of_change: bool,
}

/// What a triage answers when there were earlier reviews.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TriageAgain {
    compared: Vec<Compared>,
    decisions: Vec<Decision>,
    ranking: Vec<usize>,
}

impl From<TriageAgain> for Triage {
    fn from(answer: TriageAgain) -> Self {
        Self {
            decisions: answer.decisions,
            ranking: answer.ranking,
            compared: answer.compared,
        }
    }
}

impl Triage {
    /// Whether it says something about at least one of so many findings.
    pub fn decides(&self, findings: usize) -> bool {
        let mut decisions = self.decisions.iter();
        decisions.any(|decision| (1..=findings).contains(&decision.finding))
    }
}

impl Triage {
    /// Lets the look that saw the change decide what is worth reading and what is the same. What the
    /// triage knows better stays: what stops a merge, what people settled, and what breaks a rule of
    /// the team or was asked for.
    pub fn weigh(&mut self, weights: &Weights, findings: &[Checked]) {
        let count = findings.len();
        let weights = weights.of(count);
        for ((number, checked), weight) in (1..).zip(findings).zip(&weights) {
            let Some(weight) = weight else {
                continue;
            };
            let own = self.decisions.iter_mut().find(|own| own.finding == number);
            let known = own.as_ref().map(|own| own.tier);
            let is_wanted = checked.prompt.is_some() || checked.finding.rule.is_some();
            let tier = match (known, weight.is_worth_reading()) {
                (Some(Tier::Stop), _) => Tier::Stop,
                (Some(tier), _) if is_wanted => tier,
                (None, _) if is_wanted => Tier::Comment,
                // Without a triage, the verifier decides alone what must stop a merge.
                (None, true) if checked.is_proven_harm() => Tier::Stop,
                (_, true) => Tier::Comment,
                (_, false) => Tier::Drop,
            };
            let reason = weight.reason.clone();
            // A number that no finding has would stand for something that people settled.
            let same_as = weight.same_as.filter(|other| (1..=count).contains(other));
            if let Some(own) = own {
                if own.tier != tier {
                    own.reason = reason;
                }
                own.tier = tier;
                // Numbers after those of the findings stand for what people settled.
                if own.same_cause_as.is_none_or(|other| other <= count) {
                    own.same_cause_as = same_as.or(own.same_cause_as);
                }
            } else {
                self.decisions.push(Decision {
                    finding: number,
                    reason,
                    same_cause_as: same_as,
                    tier,
                });
            }
        }
        if weights.iter().any(Option::is_some) {
            self.point_to_the_last(count);
            let chance = |number: &usize| weights[number - 1].map(Weight::chance);
            let mut ranking: Vec<usize> = (1..=count).collect();
            ranking.sort_by_key(|number| {
                let place = self.ranking.iter().position(|ranked| ranked == number);
                (
                    std::cmp::Reverse(chance(number)),
                    place.unwrap_or(usize::MAX),
                )
            });
            self.ranking = ranking;
        }
    }

    /// Two looks can say that one repeats another that repeats a third. All then point to the last,
    /// and where they point in a circle, the first of them stays.
    fn point_to_the_last(&mut self, count: usize) {
        let next: HashMap<usize, usize> = self
            .decisions
            .iter()
            .filter_map(|own| Some((own.finding, own.same_cause_as?)))
            .filter(|(own, other)| own != other && (1..=count).contains(other))
            .collect();
        for own in &mut self.decisions {
            if !next.contains_key(&own.finding) {
                continue;
            }
            let mut path = vec![own.finding];
            let mut last = own.finding;
            while let Some(&other) = next.get(&last) {
                if let Some(start) = path.iter().position(|passed| *passed == other) {
                    last = path[start..].iter().copied().min().unwrap_or(last);
                    break;
                }
                path.push(other);
                last = other;
            }
            own.same_cause_as = Some(last).filter(|last| *last != own.finding);
        }
    }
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
            "\n{number}. {}:{}-{} ({}, {})",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
            finding.category,
            known_harm(checked),
        );
        names_rules |= describe(&mut changes, finding, &options.rules);
        if checked.prompt.is_some() {
            changes.push_str("The team asked for this kind of finding.\n");
        }
        if !options.earlier.is_in_new_code(finding) {
            changes.push_str("Its lines did not change since the last review.\n");
        }
    }
    add_settled(&mut changes, &options.settled, findings.len());
    let mut system = crew.prompts.system_with_rules(&TRIAGE, names_rules);
    let mut all = findings.iter();
    if all.any(|checked| options.rules.is_only_style(&checked.finding)) {
        system.push_str(STYLE_FOR_TRIAGE);
    }
    if findings.iter().any(|checked| checked.prompt.is_some()) {
        system.push_str(ASKED_FOR_TRIAGE);
    }
    let is_first = options.earlier.is_empty();
    if !is_first {
        system.push_str(AGAIN_FOR_TRIAGE);
        changes.push_str(&options.earlier.describe(findings, pull_request));
    }
    let user = user_prompt(pull_request, &options.instructions, &changes, "");
    let user = hide_tokens(&user);
    let prompt = Prompt {
        purpose: Purpose::of(CallStep::Sort),
        system: &system,
        user: &user,
        max_output_tokens: MAX_OUTPUT_TOKENS,
    };
    let model = crew.model(CallStep::Sort);
    if is_first {
        return model.complete(&prompt).await;
    }
    let answer = model.complete::<TriageAgain>(&prompt).await?;
    Ok(answer.map(Triage::from))
}

/// What the check against the code found out about a finding.
fn known_harm(checked: &Checked) -> &'static str {
    let is_high = checked.impact == Impact::High;
    match (checked.is_checked, is_high, checked.uncertain()) {
        (false, ..) => "not checked",
        (true, true, false) => "harm high",
        (true, true, true) => "harm high, not certain",
        (true, false, false) => "harm low",
        (true, false, true) => "harm low, not certain",
    }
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
    // Whoever decided about a file decided nothing about another one.
    let settled_by = |(number, checked): (usize, &Checked)| {
        let other = decisions.get(&number)?.same_cause_as?;
        let settled = options
            .settled
            .get(other.checked_sub(findings.len() + 1)?)?;
        (settled.path == checked.finding.path).then_some(settled.decision.as_str())
    };
    let settled_elsewhere = |checked: &Checked| {
        let finding = &checked.finding;
        let always_counts = finding.severity == Severity::MustFix
            || finding.category == Category::Security
            || checked.is_proven_harm();
        let mut settled = options.settled_elsewhere.iter();
        let settled = settled.find(|own| !always_counts && own.covers(finding));
        settled.map(|own| own.decision.as_str())
    };
    let settled: Vec<Option<&str>> = (1..)
        .zip(&findings)
        .map(|own| settled_by(own).or_else(|| settled_elsewhere(own.1)))
        .collect();
    let past = Past::new(triage, &findings, options);
    // Only the finding that the others point to stays, so it must not point to another itself, or
    // go away because it is known.
    let stays = |other: &usize| {
        points_to(*other).is_none() && settled[other - 1].is_none() && past.told(*other).is_none()
    };
    let repeats = |number: usize| points_to(number).filter(stays);
    let is_new = |number: usize| {
        let mut repeated = known
            .clone()
            .filter(|other| repeats(*other) == Some(number));
        past.is_new(number) || repeated.any(|other| past.is_new(other))
    };
    let own_tier = |number: usize, checked: &Checked| {
        decisions.get(&number).map_or_else(
            || {
                let is_clear =
                    !checked.uncertain() && checked.finding.severity == Severity::MustFix;
                if is_clear { Tier::Comment } else { Tier::List }
            },
            |decision| {
                // The finder wants it fixed. It cannot disappear, unless the check had doubts and
                // saw little harm in it. Nor can harm that the check confirmed.
                let is_doubted = checked.uncertain() && checked.is_checked;
                let is_serious = checked.finding.severity == Severity::MustFix
                    && (!is_doubted || checked.impact == Impact::High);
                match decision.tier {
                    Tier::Drop if is_serious || checked.is_proven_harm() => Tier::List,
                    // Any other doubt is not worth the author's time.
                    Tier::List if is_doubted && !is_serious => Tier::Drop,
                    tier => tier,
                }
            },
        )
    };
    let weigh = |number, checked| (own_tier(number, checked), checked.is_proven_harm());
    let mut weights: HashMap<usize, (Tier, bool)> = (1..)
        .zip(&findings)
        .map(|(number, checked)| (number, weigh(number, checked)))
        .collect();
    for (number, checked) in (1..).zip(&findings) {
        if let Some(kept) = repeats(number).and_then(|other| weights.get_mut(&other)) {
            let (tier, is_harmful) = weigh(number, checked);
            *kept = (tier.max(kept.0), is_harmful || kept.1);
        }
    }
    // The one that stays names the rule that another one at the same place breaks.
    let mut named: HashMap<usize, RuleId> = HashMap::new();
    for (number, checked) in (1..).zip(&findings) {
        let own = &checked.finding;
        let kept = repeats(number).filter(|other| {
            let other = &findings[other - 1].finding;
            other.path == own.path
                && other.start_line <= own.end_line
                && own.start_line <= other.end_line
        });
        if let (Some(kept), Some(rule)) = (kept, own.rule) {
            named.entry(kept).or_insert(rule);
        }
    }

    let mut sorted = Sorted::default();
    let mut waiting = Vec::new();
    for (number, mut checked) in (1..).zip(findings) {
        let reason = decisions
            .get(&number)
            .map_or("", |decision| &decision.reason);
        if let Some(decision) = settled[number - 1] {
            let dropped = checked.drop(DropCause::Answered, decision);
            sorted.dropped.push(dropped);
        } else if repeats(number).is_some() {
            sorted.dropped.push(checked.drop(DropCause::Repeat, reason));
        } else {
            let rule = checked.finding.rule;
            checked.finding.rule = rule.or_else(|| named.get(&number).copied());
            let place = triage.ranking.iter().position(|ranked| *ranked == number);
            let (tier, is_harmful) = weights[&number];
            waiting.push(Waiting {
                tier,
                is_harmful,
                place: place.unwrap_or(usize::MAX),
                is_decided: decisions.contains_key(&number),
                reason,
                told: past.told(number),
                has_new_lines: past.in_new_code.contains(&number),
                is_new: is_new(number),
                checked,
            });
        }
    }
    waiting.sort_by_key(|own| (std::cmp::Reverse(own.tier), own.place));
    let limit = comment_limit(options, pull_request);
    let mut listed = Vec::new();
    for Waiting {
        tier,
        is_harmful,
        is_decided,
        reason,
        told,
        has_new_lines,
        is_new,
        mut checked,
        ..
    } in waiting
    {
        // Both looks have to agree on this. Without a triage, the verifier decides alone.
        let must_stop = checked.is_proven_harm() && (tier == Tier::Stop || !is_decided);
        checked.must_stop = must_stop;
        // New code can make something true that was no problem before.
        let counts_again = |earlier: &EarlierFinding| {
            earlier.fate == Fate::LeftOut && (has_new_lines || (must_stop && is_new))
        };
        if let Some((earlier, why)) = told.filter(|(earlier, _)| !counts_again(earlier)) {
            let reason = format!("Same as \"{}\". {why}", earlier.title);
            sorted.dropped.push(checked.drop(DropCause::Known, &reason));
            continue;
        }
        if tier == Tier::Drop {
            sorted
                .dropped
                .push(checked.drop(DropCause::TooSmall, reason));
            continue;
        }
        if !is_new && !must_stop {
            sorted.dropped.push(checked.drop(DropCause::Late, reason));
            continue;
        }
        if !must_stop {
            checked.finding.severity = checked.finding.severity.min(Severity::ShouldFix);
        }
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
        } else {
            listed.push((is_harmful, reason, checked));
        }
    }
    // Confirmed harm comes first and is listed even when there is no room left.
    listed.sort_by_key(|(is_harmful, ..)| !is_harmful);
    for (is_harmful, reason, checked) in listed {
        if is_harmful || sorted.minor.len() < options.max_minor {
            sorted.minor.push(checked);
        } else {
            sorted
                .dropped
                .push(checked.drop(DropCause::OverLimit, reason));
        }
    }
    sorted
}

/// A finding that is on its way to its place.
struct Waiting<'a> {
    tier: Tier,
    /// The check confirmed serious harm, of this one or of another that repeats it.
    is_harmful: bool,
    place: usize,
    is_decided: bool,
    reason: &'a str,
    /// The earlier finding that says the same, and why it is the same.
    told: Option<(&'a EarlierFinding, &'a str)>,
    /// Its own lines changed since an earlier review.
    has_new_lines: bool,
    /// It has to do with code that changed since then.
    is_new: bool,
    checked: Checked,
}

/// What the triage found out about the new findings and the earlier reviews.
struct Past<'a> {
    compared: HashMap<usize, &'a Compared>,
    earlier: Vec<&'a EarlierFinding>,
    /// Findings whose own lines changed since an earlier review.
    in_new_code: HashSet<usize>,
}

impl<'a> Past<'a> {
    fn new(triage: &'a Triage, findings: &[Checked], options: &'a ReviewOptions) -> Self {
        let compared = triage.compared.iter();
        let in_new_code = (1..)
            .zip(findings)
            .filter(|(_, checked)| options.earlier.is_in_new_code(&checked.finding));
        Self {
            compared: compared.map(|own| (own.finding, own)).collect(),
            earlier: options.earlier.to_compare(findings),
            in_new_code: in_new_code.map(|(number, _)| number).collect(),
        }
    }

    fn told(&self, number: usize) -> Option<(&'a EarlierFinding, &'a str)> {
        let compared = self.compared.get(&number)?;
        let earlier = self.earlier.get(compared.same_as?.checked_sub(1)?)?;
        Some((earlier, &compared.reason))
    }

    /// A finding that nobody compared counts as new, so that none gets lost.
    fn is_new(&self, number: usize) -> bool {
        self.in_new_code.contains(&number)
            || self
                .compared
                .get(&number)
                .is_none_or(|own| own.because_of_change)
    }
}

/// Counts only what is new since the last review.
fn comment_limit(options: &ReviewOptions, pull_request: &PullRequest) -> usize {
    let new = pull_request
        .files
        .iter()
        .filter(|file| !file.already_reviewed);
    let lines = new.map(|file| {
        let changed = options.earlier.changed.get(&file.diff.path);
        changed.map_or_else(|| file.diff.changed_lines(), BTreeSet::len)
    });
    let lines: usize = lines.sum();
    (MIN_COMMENTS + lines / LINES_PER_COMMENT).min(options.max_findings)
}

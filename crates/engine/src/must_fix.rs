//! The last look at findings that would stop a merge.
//!
//! A model names facts about each of them: who sets it off, what it harms and what limits it. What
//! follows from the facts is up to the code. Nothing here drops a finding or moves it.

use std::fmt::Write;

use knightsaber_core::finding::{Finding, Severity};
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::batch::plan;
use crate::crew::Crew;
use crate::prompt::{DOUBT_MUST_FIX, add_background, user_prompt};
use crate::redact::{hide_tokens, show_line};
use crate::review::{PullRequest, ReviewOptions, file_list};
use crate::verify::list_findings;
use crate::vet::{is_long, is_shown, squash};

const MAX_OUTPUT_TOKENS: u32 = 32_000;
/// The files of the findings are always shown. Other changed files are added up to this size,
/// because what limits a harm can be in one of them.
const MAX_CODE_CHARS: usize = 48_000;
const MAX_REASON_CHARS: usize = 200;
const NOT_PROVEN: &str = "The shown code does not prove it.";

// Without doc comments on the names, for the same reason as in `Harm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SetOffBy {
    NormalUse,
    WithoutRights,
    WithRights,
    UnluckyTiming,
    UnusualCase,
    NotShown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Damage {
    Money,
    Access,
    StoredData,
    Broken,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Limit {
    Nothing,
    Caught,
    CorrectsItself,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Affects {
    Product,
    Report,
    DeveloperTool,
}

/// What a model says about one finding.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Facts {
    /// The number of the finding.
    finding: usize,
    /// The shown lines that cause the harm, copied exactly.
    proof: String,
    /// Who does what, and what they lose, in one short sentence.
    reason: String,
    set_off_by: SetOffBy,
    harm: Damage,
    limit: Limit,
    affects: Affects,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AllFacts {
    facts: Vec<Facts>,
}

impl Facts {
    /// What keeps the harm small enough to merge, or nothing. A model would often name another fact
    /// than the one that decides, so the words are ours.
    fn keeps_it_small(&self) -> Option<&'static str> {
        // The verifier counts these as great harm too, however unlucky the timing is.
        let is_for_good = matches!(
            self.harm,
            Damage::Money | Damage::Access | Damage::StoredData
        );
        Some(match (self.set_off_by, self.affects, self.limit) {
            (SetOffBy::WithRights, ..) => "Only people who may do the same anyway can cause it.",
            (_, Affects::Report, _) => "It only affects a report or a log.",
            (_, Affects::DeveloperTool, _) => "It only affects a tool for developers.",
            (SetOffBy::UnusualCase, ..) => "It takes unusual input or an unusual setup.",
            (SetOffBy::NotShown, ..) => "The code does not show who would run into it.",
            (_, _, Limit::Caught) => "Something else catches it.",
            (_, _, Limit::CorrectsItself) => "It corrects itself.",
            (SetOffBy::UnluckyTiming, ..) if !is_for_good => {
                "It takes unlucky timing, and nothing is lost for good."
            }
            _ if self.harm == Damage::Other => "The harm is small.",
            _ => return None,
        })
    }

    /// `shown` is squashed.
    fn is_proven(&self, shown: &str) -> bool {
        let mut lines = self.proof.lines();
        is_shown(&self.proof, shown) && lines.any(|line| is_long(&squash(line)))
    }

    /// The label that follows from the facts, and why.
    fn label(&self, shown: &str) -> Label {
        let is_proven = self.is_proven(shown);
        let objection = self.keeps_it_small();
        if let Some(why) = objection.or((!is_proven).then_some(NOT_PROVEN)) {
            return Label {
                severity: Severity::ShouldFix,
                reason: why.to_owned(),
            };
        }
        let reason = show_line(self.reason.trim());
        Label {
            severity: Severity::MustFix,
            reason: reason.chars().take(MAX_REASON_CHARS).collect(),
        }
    }
}

/// What a finding is called in the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub severity: Severity,
    /// One short sentence.
    pub reason: String,
}

/// Asks about all findings at once. The answer has one entry for each of them, in their order, and
/// `None` where the model said nothing that can be used.
pub async fn doubt_must_fix(
    crew: &Crew,
    findings: &[Finding],
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<Completion<Vec<Option<(Facts, Label)>>>, LlmError> {
    let code = code_for(findings, options, pull_request);
    let codebase = &pull_request.codebase;
    let related = codebase.look_around(findings, &code, options.related_chars);
    let related = related.await;
    let mut user = user_prompt(pull_request, &options.instructions, &code, &related);
    let _ = write!(
        user,
        "\nAll files of the pull request:\n{}\nFindings:\n",
        file_list(pull_request)
    );
    list_findings(&mut user, findings, &options.rules);
    let mut system = crew.prompts.system(&DOUBT_MUST_FIX);
    let paths = findings.iter().map(|finding| finding.path.as_str());
    let background = options.background.list_for(paths);
    add_background(&mut system, &mut user, CallStep::DoubtMustFix, &background);
    let answer = crew
        .model(CallStep::DoubtMustFix)
        .complete::<AllFacts>(&Prompt {
            purpose: Purpose::of(CallStep::DoubtMustFix),
            system: &system,
            user: &hide_tokens(&user),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
        .await?;
    // The name of a file proves nothing.
    let lines = code.lines().chain(related.lines());
    let shown: String = lines
        .filter(|line| !line.starts_with("=== "))
        .map(squash)
        .collect();
    // Without a single proof, an edited prompt no longer asks for what makes a label count.
    let is_usable = !crew.prompts.is_edited(CallStep::DoubtMustFix)
        || answer.output.facts.iter().any(|own| own.is_proven(&shown));
    Ok(answer.map(|AllFacts { facts }| {
        let of = |number| {
            let mut facts = facts.iter().filter(|_| is_usable);
            let own = facts.find(|own| own.finding == number)?;
            Some((own.clone(), own.label(&shown)))
        };
        (1..=findings.len()).map(of).collect()
    }))
}

/// Shows the changed files of the findings, and then others as far as there is room.
fn code_for(findings: &[Finding], options: &ReviewOptions, pull_request: &PullRequest) -> String {
    let (own, others): (Vec<_>, Vec<_>) = pull_request.files.iter().partition(|file| {
        let mut findings = findings.iter();
        findings.any(|finding| finding.path == file.diff.path)
    });
    let own = plan(own, options.batch_chars, usize::MAX).batches;
    let mut code: String = own.into_iter().map(|batch| batch.text).collect();
    let room = MAX_CODE_CHARS.saturating_sub(code.len());
    let others = plan(others, room, 1).batches;
    code.extend(others.into_iter().map(|batch| batch.text));
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: &str = "charge(total*2)";

    fn facts() -> Facts {
        Facts {
            finding: 1,
            proof: "charge(total * 2)".into(),
            reason: "Every buyer pays twice.".into(),
            set_off_by: SetOffBy::NormalUse,
            harm: Damage::Money,
            limit: Limit::Nothing,
            affects: Affects::Product,
        }
    }

    #[test]
    fn only_serious_harm_that_nothing_limits_stops_a_merge() {
        use {Damage::*, SetOffBy::*};
        let stops = |facts: Facts| facts.label(SHOWN).severity == Severity::MustFix;
        for (set_off_by, harm, expected) in [
            (NormalUse, Money, true),
            (NormalUse, Broken, true),
            (NormalUse, Other, false),
            (WithoutRights, Access, true),
            (WithoutRights, Broken, true),
            (WithRights, Access, false),
            (UnluckyTiming, StoredData, true),
            (UnluckyTiming, Broken, false),
            (UnusualCase, Money, false),
            (NotShown, StoredData, false),
        ] {
            let facts = Facts {
                set_off_by,
                harm,
                ..facts()
            };
            assert_eq!(stops(facts), expected, "{set_off_by:?} {harm:?}");
        }
        for limit in [Limit::Caught, Limit::CorrectsItself] {
            assert!(!stops(Facts { limit, ..facts() }), "{limit:?}");
        }
        for affects in [Affects::Report, Affects::DeveloperTool] {
            assert!(!stops(Facts { affects, ..facts() }), "{affects:?}");
        }
    }

    #[test]
    fn a_proof_is_real_code_and_the_reason_never_contradicts_the_label() {
        assert_eq!(facts().label(SHOWN).reason, "Every buyer pays twice.");
        for proof in [
            "",
            "refund(total)",
            "(\n(\n(\n(\n(\n(\n(\n(",
            "charge(total * 2)\nrefund(total)",
        ] {
            let label = Facts {
                proof: proof.into(),
                ..facts()
            };
            let label = label.label(SHOWN);
            assert_eq!(label.severity, Severity::ShouldFix, "{proof}");
            assert_eq!(label.reason, NOT_PROVEN);
        }
        // Here the facts already say why, whatever the proof is worth.
        let small = Facts {
            proof: String::new(),
            set_off_by: SetOffBy::WithRights,
            ..facts()
        };
        let reason = "Only people who may do the same anyway can cause it.";
        assert_eq!(small.label(SHOWN).reason, reason);
    }
}

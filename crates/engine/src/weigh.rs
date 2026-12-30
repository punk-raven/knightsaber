//! A look at all findings together with the change, which says how likely each one leads to a fix.
//!
//! The triage compares the findings without seeing any code. This look sees the code but knows
//! nothing of tiers. [`Triage::weigh`] brings the two together.

use std::fmt::Write;

use knightsaber_core::finding::Finding;
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::batch::plan;
use crate::crew::Crew;
use crate::prompt::{WEIGH_FINDINGS, add_background, user_prompt};
use crate::redact::hide_tokens;
use crate::review::{PullRequest, ReviewOptions, file_list};
use crate::verify::list_findings;

const MAX_OUTPUT_TOKENS: u32 = 32_000;
/// A finding that is less likely than this to be fixed is not worth reading. Chosen on one half of
/// a benchmark and confirmed on the other.
const WORTH_READING: u8 = 40;

/// What a model says about one finding.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Weight {
    /// The number of the finding.
    pub finding: usize,
    /// The number of the finding that tells the same problem best, if that is another one.
    pub same_as: Option<usize>,
    /// At most 15 words.
    pub reason: String,
    /// From 0 to 100.
    chance: u8,
}

impl Weight {
    pub fn is_worth_reading(&self) -> bool {
        self.chance >= WORTH_READING
    }

    pub fn chance(&self) -> u8 {
        self.chance
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Weights {
    findings: Vec<Weight>,
}

impl Weights {
    /// Whether it says something about at least one of so many findings.
    pub fn is_about(&self, findings: usize) -> bool {
        self.of(findings).iter().any(Option::is_some)
    }

    /// What was said about each of so many findings, in their order.
    pub fn of(&self, findings: usize) -> Vec<Option<&Weight>> {
        let of = |number| self.findings.iter().find(|own| own.finding == number);
        (1..=findings).map(of).collect()
    }
}

/// The findings are numbered from 1.
pub async fn weigh(
    crew: &Crew,
    findings: &[Finding],
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<Completion<Weights>, LlmError> {
    let mut code = code_for(findings, options, pull_request);
    let _ = write!(
        code,
        "\nAll files of the pull request:\n{}",
        file_list(pull_request)
    );
    let mut user = user_prompt(pull_request, &options.instructions, &code, "");
    user.push_str("\nFindings:\n");
    list_findings(&mut user, findings, &options.rules);
    let mut system = crew.prompts.system(&WEIGH_FINDINGS);
    let paths = findings.iter().map(|finding| finding.path.as_str());
    let background = options.background.list_for(paths);
    add_background(&mut system, &mut user, CallStep::WeighFindings, &background);
    crew.model(CallStep::WeighFindings)
        .complete(&Prompt {
            purpose: Purpose::of(CallStep::WeighFindings),
            system: &system,
            user: &hide_tokens(&user),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
        .await
}

/// Shows as much of the change as fits, beginning with the files of the findings.
fn code_for(findings: &[Finding], options: &ReviewOptions, pull_request: &PullRequest) -> String {
    let (own, others): (Vec<_>, Vec<_>) = pull_request.files.iter().partition(|file| {
        let mut findings = findings.iter();
        findings.any(|finding| finding.path == file.diff.path)
    });
    let mut code = String::new();
    for files in [own, others] {
        let room = options.summary_chars.saturating_sub(code.len());
        let batches = plan(files, room, 1).batches;
        code.extend(batches.into_iter().map(|batch| batch.text));
    }
    code
}

use std::fmt::Write;

use knightsaber_core::finding::Finding;
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::crew::Crew;
use crate::custom::CustomPrompt;
use crate::knowledge::RuleBook;
use crate::prompt::{ASKED_FOR_VERIFY, VERIFY, describe};
use crate::redact::{Syntax, hide_tokens, show_line, show_text};
use crate::vet::squash;

const MAX_OUTPUT_TOKENS: u32 = 32_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Ruling {
    Confirmed,
    Unclear,
    Refuted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    High,
    Low,
    None,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    /// The number of the finding.
    pub finding: usize,
    /// The shown lines that decide it, copied exactly.
    pub proof: String,
    /// How they decide it, in one or two sentences.
    pub reason: String,
    pub ruling: Ruling,
    pub impact: Impact,
    /// The number of an earlier finding about the same mistake.
    pub repeats: Option<usize>,
}

impl Verdict {
    /// A refutation that quotes no code that was shown is only an opinion.
    fn demand_proof(&mut self, shown: &str) {
        let mut lines = self
            .proof
            .lines()
            .map(squash)
            .filter(|line| !line.is_empty())
            .peekable();
        let is_proven = lines.peek().is_some() && lines.all(|line| shown.contains(&line));
        if self.ruling == Ruling::Refuted && !is_proven {
            self.ruling = Ruling::Unclear;
        }
    }

    /// A small problem is only worth reporting when it is certain.
    pub fn keeps(&self) -> bool {
        match (self.ruling, self.impact) {
            (Ruling::Refuted, _) | (_, Impact::None) | (Ruling::Unclear, Impact::Low) => false,
            (Ruling::Confirmed, _) | (Ruling::Unclear, Impact::High) => true,
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Verdicts {
    pub verdicts: Vec<Verdict>,
}

impl Verdicts {
    /// A finding without a verdict was not refuted.
    pub fn of(&self, number: usize) -> Option<&Verdict> {
        self.verdicts
            .iter()
            .find(|verdict| verdict.finding == number)
    }
}

/// The code that a verifier gets to see.
pub struct Shown<'a> {
    pub code: &'a str,
    pub related: &'a str,
    pub changed_files: &'a str,
}

/// Asks a second model to refute the findings, which are numbered from 1. It is told what the custom
/// prompt asked for that found them.
pub async fn verify(
    purpose: Purpose,
    crew: &Crew,
    asked_by: Option<&CustomPrompt>,
    findings: &[Finding],
    rules: &RuleBook,
    shown: Shown<'_>,
) -> Result<Completion<Verdicts>, LlmError> {
    let Shown {
        code,
        related,
        changed_files,
    } = shown;
    let mut user = format!(
        "All files of the pull request:\n{changed_files}\nCode:\n{code}\nRelated code:\n{related}\nFindings:\n"
    );
    let mut names_rules = false;
    for (number, finding) in (1..).zip(findings) {
        let _ = writeln!(
            user,
            "\n{number}. {}:{}-{}",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
        );
        names_rules |= describe(&mut user, finding, rules);
    }
    let mut system = crew.prompts.system_with_rules(&VERIFY, names_rules);
    if let Some(prompt) = asked_by {
        system.push_str(ASKED_FOR_VERIFY);
        let _ = write!(
            user,
            "\nWhat the team asked for:\n{}\n",
            show_text(&prompt.text, Syntax::Text)
        );
    }
    let mut answer = crew
        .model(CallStep::Verify)
        .complete::<Verdicts>(&Prompt {
            purpose,
            system: &system,
            user: &hide_tokens(&user),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
        .await?;
    let shown = squash(&format!("{changed_files}\n{code}\n{related}"));
    for verdict in &mut answer.output.verdicts {
        verdict.demand_proof(&shown);
    }
    Ok(answer)
}

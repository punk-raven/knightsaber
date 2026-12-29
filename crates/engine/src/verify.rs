use std::fmt::Write;

use knightsaber_core::finding::Finding;
use knightsaber_llm::{CallStep, Completion, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::code_map::NewComments;
use crate::crew::Crew;
use crate::custom::{CustomPrompt, custom_wish};
use crate::knowledge::RuleBook;
use crate::lookup::{LookedUp, Lookup};
use crate::prompt::{
    ASKED_FOR_VERIFY, LOOKED_UP_FOR_VERIFY, VERIFY, add_background, add_rationales_of, describe,
    lookups_for_verify,
};
use crate::redact::{Syntax, hide_tokens, show_line, show_text};
use crate::review::ChangedFile;
use crate::vet::{is_shown, squash};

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
    /// A refutation that quotes no code that was shown is only an opinion, and a bracket alone says
    /// nothing. Tells whether it quotes some.
    fn demand_proof(&mut self, shown: &str) -> bool {
        let is_proven = self.proof.contains(char::is_alphanumeric) && is_shown(&self.proof, shown);
        if self.ruling == Ruling::Refuted && !is_proven {
            self.ruling = Ruling::Unclear;
        }
        is_proven
    }

    /// A comment that the change adds says what its author believes, which can be the mistake. So a
    /// refutation that quotes nothing else is no proof. `without` is what was shown without them.
    fn demand_code(&mut self, shown: &str, without: &str) {
        let lines = self.proof.lines().map(squash);
        let mut lines = lines.filter(|line| line.contains(char::is_alphanumeric));
        let quotes_other = lines.any(|line| without.contains(&line));
        if self.ruling == Ruling::Refuted && is_shown(&self.proof, shown) && !quotes_other {
            self.ruling = Ruling::Unclear;
        }
    }

    /// Whether more code could change what happens to the finding.
    pub fn is_open(&self) -> bool {
        self.ruling == Ruling::Unclear && self.impact != Impact::None && self.repeats.is_none()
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
    /// What it wants to see before it decides for good. Only asked for when it may.
    #[serde(skip)]
    pub lookups: Vec<Lookup>,
}

/// What a verifier answers that may look things up.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VerdictsAndLookups {
    verdicts: Vec<Verdict>,
    lookups: Vec<Lookup>,
}

impl From<VerdictsAndLookups> for Verdicts {
    fn from(answer: VerdictsAndLookups) -> Self {
        Self {
            verdicts: answer.verdicts,
            lookups: answer.lookups,
        }
    }
}

impl Verdicts {
    /// A finding without a verdict was not refuted.
    pub fn of(&self, number: usize) -> Option<&Verdict> {
        self.verdicts
            .iter()
            .find(|verdict| verdict.finding == number)
    }

    /// Puts a verdict in the place of the one about the same finding.
    pub fn replace(&mut self, verdict: Verdict) {
        let mut own = self.verdicts.iter_mut();
        if let Some(earlier) = own.find(|own| own.finding == verdict.finding) {
            *earlier = verdict;
        }
    }
}

/// The code that a verifier gets to see.
#[derive(Clone, Copy)]
pub struct Shown<'a> {
    pub code: &'a str,
    pub related: &'a str,
    pub changed_files: &'a str,
    /// What an admin wrote down about the files, a line for each entry.
    pub background: &'a str,
    /// What it asked for before.
    pub looked_up: Option<&'a LookedUp>,
    /// The changed files in the code.
    pub files: &'a [&'a ChangedFile],
    /// How many things it may still ask for.
    pub may_look_up: usize,
}

/// Writes down the findings, numbered from 1. Returns whether one breaks a confirmed rule.
pub fn list_findings(user: &mut String, findings: &[Finding], rules: &RuleBook) -> bool {
    let mut names_rules = false;
    for (number, finding) in (1..).zip(findings) {
        let _ = writeln!(
            user,
            "\n{number}. {}:{}-{}",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
        );
        names_rules |= describe(user, finding, rules);
    }
    names_rules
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
        background,
        looked_up,
        files,
        may_look_up,
    } = shown;
    let mut user = format!(
        "All files of the pull request:\n{changed_files}\nCode:\n{code}\nRelated code:\n{related}\nFindings:\n"
    );
    let names_rules = list_findings(&mut user, findings, rules);
    let mut system = crew.prompts.system_with_rules(&VERIFY, names_rules);
    add_rationales_of(&mut system, &mut user, findings, rules);
    if let Some(prompt) = asked_by {
        system.push_str(ASKED_FOR_VERIFY);
        let _ = write!(
            user,
            "\nWhat the team asked for:\n{}\n",
            show_text(
                custom_wish(&prompt.text).unwrap_or(&prompt.text),
                Syntax::Text
            )
        );
    }
    add_background(&mut system, &mut user, CallStep::Verify, background);
    if let Some(looked_up) = looked_up {
        system.push_str(LOOKED_UP_FOR_VERIFY);
        let _ = write!(user, "\nLooked up:\n{}", looked_up.text);
    }
    if may_look_up > 0 {
        system.push_str(&lookups_for_verify(may_look_up));
    }
    let prompt = Prompt {
        purpose,
        system: &system,
        user: &hide_tokens(&user),
        max_output_tokens: MAX_OUTPUT_TOKENS,
    };
    let model = crew.model(CallStep::Verify);
    let mut answer = if may_look_up > 0 {
        let answer = model.complete::<VerdictsAndLookups>(&prompt).await?;
        answer.map(Verdicts::from)
    } else {
        model.complete::<Verdicts>(&prompt).await?
    };
    let seen = looked_up.map_or("", |looked_up| &looked_up.code);
    let all = format!("{changed_files}\n{code}\n{related}\n{background}\n{seen}");
    let shown = squash(&all);
    let mut verdicts = answer.output.verdicts.iter();
    if verdicts.any(|own| own.ruling == Ruling::Refuted) {
        let new = NewComments::look_up(files).await;
        if !new.is_empty() {
            let without = new.take_from(&all);
            for verdict in &mut answer.output.verdicts {
                verdict.demand_code(&shown, &without);
            }
        }
    }
    let mut proven = 0;
    for verdict in &mut answer.output.verdicts {
        let is_proven = verdict.demand_proof(&shown);
        proven += usize::from(is_proven);
        let finding = verdict
            .finding
            .checked_sub(1)
            .and_then(|at| findings.get(at));
        let is_style = finding.is_some_and(|finding| rules.is_only_style(finding));
        if is_style && !is_proven && verdict.ruling == Ruling::Confirmed {
            // Nothing goes wrong without it, so it has to be certain.
            verdict.ruling = Ruling::Unclear;
        }
    }
    if proven == 0 && crew.prompts.is_edited(CallStep::Verify) {
        // Without a single proof, the prompt no longer asks for what makes a verdict count. No
        // finding may be lost to that.
        answer.output = Verdicts::default();
    }
    Ok(answer)
}

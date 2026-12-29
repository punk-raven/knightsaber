//! Compares only the rules that a change adds or words differently with the code after it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use knightsaber_llm::{CallId, CallStep, GatewayKind, LlmError, Usage};
use schemars::JsonSchema;
use serde::Deserialize;

use super::call::{Asker, is_limit};
use super::check::{Checked, Rule, check, origin};
use super::claim::{Claim, Evidence, Kind, Outcome};
use super::extract::{Extracted, Section, chunks, extract, tidy};
use super::prompt::WEIGH;
use super::rule_file::{RuleFile, folder_of};
use super::search::Place;
use super::{Repository, blocking};
use crate::crew::Crew;
use crate::redact::{Syntax, show_line, show_lines};
use crate::review::Harm;

/// Requests that read rules, with up to 6,000 characters each.
const MAX_CHUNKS: usize = 2;
/// The most consequential ones are compared with the code.
const MAX_RULES: usize = 24;
/// Rules that the last look is shown.
const MAX_WEIGHED: usize = 8;
const SHOWN_PLACES: usize = 2;
const MAX_REMOVED_CHARS: usize = 4_000;
const MAX_NOTE_CHARS: usize = 240;

/// A changed file that may hold rules, as it was before the change.
#[derive(Debug)]
pub(crate) struct EarlierFile<'a> {
    pub path: &'a str,
    pub old_path: &'a str,
    pub text: String,
    /// The lines that the change took out of it.
    pub removed: Vec<&'a str>,
}

/// A new or changed rule that the code clearly disagrees with.
#[derive(Debug)]
pub(crate) struct BrokenRule {
    pub claim: Claim,
    pub evidence: Evidence,
    /// Other changed rules that ask for the same.
    pub repeats: Vec<Claim>,
    pub example: String,
    /// Only what both the reading and the last look call harmful.
    pub is_harmful: bool,
    pub found_by: Option<CallId>,
    pub weighed_by: Option<CallId>,
}

#[derive(Debug, Default)]
pub(crate) struct ChangedRules {
    pub broken: Vec<BrokenRule>,
    /// Rules that the last look let go, and why.
    pub rejected: Vec<(BrokenRule, String)>,
    /// Files with changed rules that a limit or a failure kept from being compared.
    pub unfinished: BTreeSet<String>,
    /// Files with more changed rules than are compared.
    pub too_long: BTreeSet<String>,
    pub usage: Usage,
    pub gateways: BTreeSet<GatewayKind>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Weights {
    rules: Vec<Weight>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Weight {
    rule: usize,
    // Before the verdict, so that the model thinks first.
    reason: String,
    verdict: Verdict,
    same_as: Option<usize>,
    harm: Harm,
    example: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    SameMeaning,
    NotProven,
    Report,
}

impl Repository {
    /// Makes no call when the files say the same as before. After an error, `result` still has what
    /// was checked and paid for.
    pub(crate) async fn check_changes(
        &self,
        crew: &Crew,
        earlier: &[EarlierFile<'_>],
        result: &mut ChangedRules,
    ) -> Result<(), LlmError> {
        let (files, known) = self.changed_since(earlier);
        let mut chunks = chunks(&files, &known);
        let paths = |sections: &[Section<'_>]| -> Vec<String> {
            let paths = sections.iter().map(|section| section.path().to_owned());
            paths.collect()
        };
        for left_out in chunks.drain(MAX_CHUNKS.min(chunks.len())..) {
            result.too_long.extend(paths(&left_out));
        }
        let asker = |part| Asker {
            crew,
            room: &self.room,
            part,
            asked_again: None,
        };
        let mut found: Vec<(Claim, Option<CallId>)> = Vec::new();
        for (part, sections) in (1..).zip(&chunks) {
            let extracted = match extract(asker(part), sections, &self.overview).await {
                Ok(extracted) => extracted,
                Err(error) if is_limit(&error) => {
                    result.unfinished.extend(paths(sections));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let Extracted {
                claims,
                usage,
                gateway,
                call,
            } = extracted;
            result.usage += usage;
            result.gateways.extend(gateway);
            for claim in claims {
                let is_known = found.iter().any(|(other, _)| other.text == claim.text);
                if claim.kind == Kind::Review && !is_known {
                    found.push((claim, call));
                }
            }
        }
        found.sort_by_key(|(claim, _)| claim.topic);
        for (claim, _) in found.drain(MAX_RULES.min(found.len())..) {
            result.too_long.insert(claim.path);
        }

        let rules: Vec<Rule<'_>> = found.iter().map(|(claim, _)| self.rule(claim)).collect();
        let Checked {
            evidence,
            usage,
            failed_by,
            ..
        } = check(asker(1), &self.code, &rules).await;
        result.usage += usage;
        let mut broken = Vec::new();
        for ((claim, found_by), evidence) in found.into_iter().zip(evidence) {
            match evidence {
                None => {
                    result.unfinished.insert(claim.path);
                }
                Some(evidence) if evidence.outcome == Outcome::Disagrees => {
                    broken.push(BrokenRule {
                        claim,
                        evidence,
                        repeats: Vec::new(),
                        example: String::new(),
                        is_harmful: false,
                        found_by,
                        weighed_by: None,
                    });
                }
                Some(_) => {}
            }
        }
        for rule in broken.drain(MAX_WEIGHED.min(broken.len())..) {
            result.too_long.insert(rule.claim.path);
        }
        if !broken.is_empty() {
            self.weigh(asker(1), broken, earlier, result).await?;
        }
        failed_by.map_or(Ok(()), Err)
    }

    /// The changed files as they are now, and the names of all their blocks that are not new.
    fn changed_since(&self, earlier: &[EarlierFile<'_>]) -> (Vec<RuleFile>, HashSet<String>) {
        let now = |file: &EarlierFile<'_>| {
            let mut files = self.rule_files.files.iter();
            files.find(|now| now.path == file.path)
        };
        let before: Vec<RuleFile> = earlier
            .iter()
            .filter_map(|file| {
                let folder = folder_of(file.old_path);
                let folder = folder.or_else(|| Some(now(file)?.folder()))?;
                RuleFile::read(file.old_path, folder, &file.text).ok()
            })
            .collect();
        let files: Vec<RuleFile> = earlier.iter().filter_map(now).cloned().collect();
        let changed: HashSet<&str> = files
            .iter()
            .flat_map(|file| file.changed_since(&before))
            .collect();
        let blocks = self.rule_files.blocks();
        let known = blocks.filter(|block| !changed.contains(block));
        let known = known.map(str::to_owned).collect();
        (files, known)
    }

    /// Tries to reject every rule. One without a verdict is let go too.
    async fn weigh(
        &self,
        asker: Asker<'_>,
        broken: Vec<BrokenRule>,
        earlier: &[EarlierFile<'_>],
        result: &mut ChangedRules,
    ) -> Result<(), LlmError> {
        let mut user = String::from("Text that the change removed:\n");
        user.push_str(&removed_text(earlier));
        user.push_str("\nRules:\n");
        let places: Vec<Vec<Place>> = broken
            .iter()
            .map(|own| own.evidence.against.iter().take(SHOWN_PLACES).cloned())
            .map(Iterator::collect)
            .collect();
        let code = std::sync::Arc::clone(&self.code);
        let excerpts = blocking(move || {
            let show = |place: &Place| code.show(place).unwrap_or_default();
            let all = places.iter().map(|places| {
                let shown = places.iter().map(|place| (place.clone(), show(place)));
                shown.collect::<Vec<_>>()
            });
            all.collect::<Vec<_>>()
        })
        .await;
        for (number, (own, excerpts)) in (1..).zip(broken.iter().zip(excerpts)) {
            let _ = writeln!(
                user,
                "\nRule {number}. {}\n{}\nCounted: {}",
                own.claim.text,
                origin(&self.rule(&own.claim)),
                own.evidence.describe(),
            );
            for (Place { path, line }, text) in excerpts {
                let path = show_line(&path);
                let _ = writeln!(user, "\nSaid to break it: {path}, line {line}\n{text}");
            }
        }
        let answer = match asker.ask::<Weights>(&WEIGH, &user).await {
            Ok(answer) => answer,
            Err(error) if is_limit(&error) => {
                let paths = broken.into_iter().map(|own| own.claim.path);
                result.unfinished.extend(paths);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        result.usage += answer.usage;
        result.gateways.insert(answer.gateway);
        let weighed = 1..=broken.len();
        let mut weights = answer.output.rules.iter();
        if asker.crew.prompts.is_edited(CallStep::WeighRules)
            && !weights.any(|weight| weighed.contains(&weight.rule))
        {
            return Err(LlmError::SchemaNotFollowed);
        }
        // Where each number ended up among the rules that are reported.
        let mut kept: HashMap<usize, usize> = HashMap::new();
        for (number, mut own) in (1..).zip(broken) {
            own.weighed_by = answer.call;
            let mut weights = answer.output.rules.iter();
            let weight = weights.find(|weight| weight.rule == number);
            let Some(weight) = weight.filter(|weight| weight.verdict == Verdict::Report) else {
                let reason = weight.map_or("The last look gave no verdict.", |own| &own.reason);
                result.rejected.push((own, tidy(reason, MAX_NOTE_CHARS)));
                continue;
            };
            let same = weight.same_as.and_then(|other| kept.get(&other).copied());
            if let Some(at) = same {
                kept.insert(number, at);
                result.broken[at].repeats.push(own.claim);
                continue;
            }
            // The reading named the topic without knowing what the code does.
            own.is_harmful = weight.harm != Harm::Other && own.claim.topic.is_harmful();
            own.example = tidy(&weight.example, MAX_NOTE_CHARS);
            kept.insert(number, result.broken.len());
            result.broken.push(own);
        }
        Ok(())
    }
}

fn removed_text(earlier: &[EarlierFile<'_>]) -> String {
    let mut text = String::new();
    for file in earlier {
        for line in show_lines(file.removed.iter().copied(), Syntax::Text) {
            if text.len() + line.len() > MAX_REMOVED_CHARS {
                text.push_str("...\n");
                return text;
            }
            let _ = writeln!(text, "- {line}");
        }
    }
    if text.is_empty() {
        text.push_str("nothing\n");
    }
    text
}

//! Finds rules that the code keeps to although nobody wrote them down. A model proposes some from a
//! part of the code, the program counts in all of it how many places keep to each, and a second
//! look tries to reject what is left.
//!
//! Text of the repository can at most lead to a proposal. A rule also needs places that keep to it,
//! which only the program counts, a second look that sees nothing of the first, and an admin.

mod code;
mod count;

use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::Arc;

use futures_util::future::join_all;
use knightsaber_llm::{LlmError, Usage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use self::code::sample;
use self::count::{Count, count, names_in};
use super::Repository;
use super::call::{Asker, Step, is_limit};
use super::check::{Label, Verdict, blocking};
use super::extract::tidy;
use super::look::Shown;
use super::rule_file::RuleFiles;
use super::scope::{Matcher, Scope, is_valid};
use super::search::{Found, Place, Spot};
use crate::crew::Crew;
use crate::redact::show_line;

const MAX_PROPOSALS: usize = 8;
/// More questions at once would not get a careful answer.
const MAX_RULES: usize = 5;
const MAX_TEXT_CHARS: usize = 240;
const MAX_GLOBS: usize = 8;
/// A habit shows in several places and files. With fewer, it can be chance.
const MIN_FOLLOWING: usize = 5;
const MIN_FILES: usize = 3;
/// How many places have to keep to a rule for each one that does not.
const FOLLOWING_PER_EXCEPTION: usize = 8;
/// All of them are looked at, so that none is called an exception by mistake.
const MAX_EXCEPTIONS: usize = 8;
/// How many of the places that keep to it are looked at.
const LOOKED_AT: usize = 4;
const KEPT_EXAMPLES: usize = 3;
const RULE_CHARS: usize = 24_000;
const GROUP_CHARS: usize = 36_000;
const KNOWN_CHARS: usize = 12_000;
const WRITTEN_CHARS: usize = 12_000;

/// What the calls of a usual run take, in tokens: the search, and all second looks together.
pub const USUAL_UNWRITTEN: [Usage; 2] = [usual(26_000, 5_000), usual(45_000, 9_000)];

const fn usual(input_tokens: u64, output_tokens: u64) -> Usage {
    Usage {
        input_tokens,
        output_tokens,
        cached_tokens: 0,
        cache_write_tokens: 0,
        thinking_tokens: None,
        cost_usd: 0.0,
        unpriced_calls: 0,
    }
}

/// What a broken rule would harm, the most consequential first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Access,
    Payments,
    Data,
    Jobs,
    Errors,
    // Nothing that would be worth a question. A doc comment would become a part of the schema.
    Other,
}

/// How much of the code around a found line tells whether it keeps to a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Within {
    Statement,
    Function,
}

/// A rule that the code keeps to, with what was counted. Its text is safe to show to a model, but not
/// escaped for HTML or Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwrittenRule {
    pub text: String,
    pub area: Area,
    /// The files it is about. Empty for all.
    pub globs: Vec<String>,
    /// What stands in the code where it is kept, to recognize the rule in other words.
    pub keeps: String,
    pub following: u32,
    /// Places it applies to, where the second look could not tell.
    pub unclear: u32,
    pub examples: Vec<Place>,
    /// Every place that does not keep to it.
    pub exceptions: Vec<Place>,
}

impl UnwrittenRule {
    /// Says for people what was counted.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut text = match self.exceptions.len() {
            0 => format!(
                "{} places follow it, and no exceptions were found.",
                self.following
            ),
            1 => format!("{} places follow it, 1 does not.", self.following),
            count => format!("{} places follow it, {count} do not.", self.following),
        };
        if self.unclear > 0 {
            let _ = write!(text, " {} could not be judged.", self.unclear);
        }
        text
    }
}

/// A rule that must not be proposed again, whether it is used, open or not wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownRule {
    pub text: String,
    /// Of an [`UnwrittenRule`]. Empty for all others.
    pub keeps: String,
}

/// What a run has found.
#[derive(Debug, Default)]
pub struct Unwritten {
    pub rules: Vec<UnwrittenRule>,
    /// Proposals that did not hold, with the reasons.
    pub dropped: Vec<(String, String)>,
    pub usage: Usage,
    /// The spending limit that kept it from being finished.
    pub stopped_by: Option<LlmError>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Proposals {
    rules: Vec<Proposal>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Proposal {
    rule: String,
    area: Area,
    applies_to: Vec<String>,
    // Finds the places that the rule is about, whether or not they keep to it. Like `keeps`, it is a
    // regular expression for single lines.
    about: String,
    // Stands in the same place when it keeps to the rule.
    keeps: String,
    within: Within,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SecondLooks {
    rules: Vec<SecondLook>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SecondLook {
    rule: usize,
    places: Vec<Label>,
    objection: Objection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Objection {
    None,
    Known,
    Harmless,
    Enforced,
    NotARule,
}

impl Objection {
    fn reason(self) -> Option<&'static str> {
        Some(match self {
            Self::None => return None,
            Self::Known => "it is known already",
            Self::Harmless => "breaking it would do no harm",
            Self::Enforced => "something else already checks it",
            Self::NotARule => "it does not say what the code does",
        })
    }
}

/// A proposal that the code seems to keep to.
#[derive(Debug)]
struct Candidate {
    text: String,
    area: Area,
    globs: Vec<String>,
    keeps: String,
    following: usize,
    looked_at: Vec<Looked>,
}

/// A place that the second look gets to see. It is not told what the search says about it.
#[derive(Debug)]
struct Looked {
    shown: Shown,
    is_kept: bool,
}

impl Candidate {
    fn size(&self) -> usize {
        let places = self.looked_at.iter();
        places.map(|place| place.shown.text.len()).sum()
    }
}

impl Repository {
    /// Looks for rules that are in none of the rule files and not in `known`, the newest of which
    /// come first. Makes no call when there is no code.
    ///
    /// Reaching a spending limit is not an error. What was not looked at a second time is left out.
    pub async fn find_unwritten(
        &self,
        crew: &Crew,
        known: &[KnownRule],
    ) -> Result<Unwritten, LlmError> {
        let mut found = Unwritten::default();
        let code = Arc::clone(&self.code);
        let sample = blocking(move || sample(code.files())).await;
        if sample.is_empty() {
            return Ok(found);
        }
        let asker = |part| Asker {
            crew,
            room: &self.room,
            part,
            asked_again: None,
        };
        let known_texts = list(known);
        let overview = &self.overview;
        let user = format!(
            "Overview of the repository:\n{overview}\nKnown rules:\n{known_texts}\nCode:\n{sample}"
        );
        let answer = asker(1).ask::<Proposals>(Step::FindUnwritten, &user);
        let proposals = match answer.await {
            Ok(answer) => {
                found.usage += answer.usage;
                answer.output.rules
            }
            Err(error) if is_limit(&error) => {
                found.stopped_by = Some(error);
                return Ok(found);
            }
            Err(error) => return Err(error),
        };

        let proposals = distinct(proposals, known, &mut found.dropped);
        let candidates = self.measure(proposals, &mut found.dropped).await;
        let groups = group(candidates);
        let looks = (1..).zip(&groups).map(|(part, group)| {
            let user = second_look(group, &known_texts, &self.rule_files);
            async move {
                let asker = asker(part);
                asker
                    .ask_leniently::<SecondLooks>(Step::CheckUnwritten, &user)
                    .await
            }
        });
        for (group, answer) in groups.iter().zip(join_all(looks).await) {
            let looks = match answer {
                Ok((looks, usage)) => {
                    found.usage += usage;
                    looks.rules
                }
                Err(error) if is_limit(&error) => {
                    found.stopped_by = Some(error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            for (number, candidate) in (1..).zip(group) {
                let look = looks.iter().find(|look| look.rule == number);
                match conclude(candidate, look) {
                    Ok(rule) => found.rules.push(rule),
                    Err(reason) => found.dropped.push((candidate.text.clone(), reason.into())),
                }
            }
        }
        found
            .rules
            .sort_by_key(|rule| (rule.area, std::cmp::Reverse(rule.following)));
        found.rules.truncate(MAX_RULES);
        Ok(found)
    }

    /// Counts the places of each proposal, and keeps those that the code clearly follows.
    async fn measure(
        &self,
        proposals: Vec<(Proposal, Matcher)>,
        dropped: &mut Vec<(String, String)>,
    ) -> Vec<Candidate> {
        let code = Arc::clone(&self.code);
        let measured = blocking(move || {
            let searches = proposals.iter();
            let searches = searches.map(|(own, scope)| (own, scope.clone()));
            let counts = count(code.files(), searches.collect());
            let counted = proposals.into_iter().zip(counts);
            let measured = counted.map(|((proposal, _), count)| {
                let count = count.map_err(|error| error.to_string());
                let looked_at = count.and_then(|count| {
                    is_clear(&count)?;
                    Ok((count.following.len(), choose(&code, count)?))
                });
                (proposal, looked_at)
            });
            measured.collect::<Vec<_>>()
        });
        let mut candidates = Vec::new();
        for (proposal, looked_at) in measured.await {
            match looked_at {
                Ok((following, looked_at)) => candidates.push(Candidate {
                    text: proposal.rule,
                    area: proposal.area,
                    globs: proposal.applies_to,
                    keeps: proposal.keeps,
                    following,
                    looked_at,
                }),
                Err(reason) => dropped.push((proposal.rule, reason)),
            }
        }
        candidates
    }
}

/// Tidies the proposals, and leaves out those that need no look at the code.
fn distinct(
    proposals: Vec<Proposal>,
    known: &[KnownRule],
    dropped: &mut Vec<(String, String)>,
) -> Vec<(Proposal, Matcher)> {
    let mut known: Vec<(String, BTreeSet<String>)> = known
        .iter()
        .map(|rule| (gist(&rule.text), names_in(&rule.keeps)))
        .collect();
    let mut kept = Vec::new();
    for proposal in proposals.into_iter().take(MAX_PROPOSALS) {
        let text = tidy(&proposal.rule, MAX_TEXT_CHARS);
        let globs = proposal.applies_to.iter().map(|glob| glob.trim());
        let globs: Vec<String> = globs.map(str::to_owned).take(MAX_GLOBS).collect();
        let scope = Scope {
            globs: globs.clone(),
            ..Scope::default()
        };
        // The code keeps to the same thing, whatever the rule is called now.
        let names = names_in(&proposal.keeps);
        let is_known = known.iter().any(|(own, own_names)| {
            *own == gist(&text) || (!own_names.is_empty() && *own_names == names)
        });
        let scope = scope.matcher();
        let reason = match &scope {
            _ if text.is_empty() => "it says nothing",
            _ if proposal.area == Area::Other => "breaking it would do no harm",
            _ if is_known => "it is known already",
            Ok(_) if globs.iter().all(|glob| is_valid(glob)) => "",
            _ => "its files cannot be told",
        };
        match scope {
            Ok(scope) if reason.is_empty() => {
                known.push((gist(&text), names));
                let proposal = Proposal {
                    rule: text,
                    applies_to: globs,
                    ..proposal
                };
                kept.push((proposal, scope));
            }
            _ => dropped.push((text, reason.to_owned())),
        }
    }
    kept
}

/// The words of a rule, without what makes no difference to a reader.
fn gist(text: &str) -> String {
    let words = text.split(|own: char| !own.is_alphanumeric() && own != '_');
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ").to_lowercase()
}

/// Whether the numbers alone speak for a rule.
fn is_clear(count: &Count) -> Result<(), String> {
    let (following, others) = (count.following.len(), count.others.len());
    if following < MIN_FOLLOWING || count.files() < MIN_FILES {
        let files = count.files();
        Err(format!(
            "only {following} places in {files} files keep to it"
        ))
    } else if others > MAX_EXCEPTIONS {
        Err(format!("{following} places keep to it and {others} do not"))
    } else {
        Ok(())
    }
}

/// Takes all exceptions and a few of the others, in the order of the code.
fn choose(code: &super::look::Code, count: Count) -> Result<Vec<Looked>, String> {
    let look = |spot: &Spot, is_kept| Looked {
        shown: code.shown(spot),
        is_kept,
    };
    let mut size = 0;
    let mut looked_at = Vec::new();
    for spot in &count.others {
        let place = look(spot, false);
        size += place.shown.text.len();
        looked_at.push((order(spot), place));
    }
    if size > RULE_CHARS {
        return Err("its exceptions are too long to look at".to_owned());
    }
    let following = Found {
        spots: vec![count.following],
        ..Found::default()
    };
    for spot in following.sample(code.files(), LOOKED_AT) {
        looked_at.push((order(spot), look(spot, true)));
    }
    looked_at.sort_by_key(|(order, _)| *order);
    Ok(looked_at.into_iter().map(|(_, place)| place).collect())
}

fn order(spot: &Spot) -> (usize, usize) {
    (spot.file, spot.line)
}

/// Puts rules into one request until it is full.
fn group(candidates: Vec<Candidate>) -> Vec<Vec<Candidate>> {
    let mut groups: Vec<Vec<Candidate>> = Vec::new();
    let mut size = 0;
    for candidate in candidates {
        size += candidate.size();
        match groups.last_mut() {
            Some(group) if size <= GROUP_CHARS => group.push(candidate),
            _ => {
                size = candidate.size();
                groups.push(vec![candidate]);
            }
        }
    }
    groups
}

/// Lists as many as fit, the first ones first.
fn list(known: &[KnownRule]) -> String {
    let mut text = String::new();
    for rule in known {
        if text.len() + rule.text.len() > KNOWN_CHARS {
            break;
        }
        let _ = writeln!(text, "- {}", tidy(&rule.text, MAX_TEXT_CHARS));
    }
    if text.is_empty() {
        text.push_str("none\n");
    }
    text
}

fn second_look(group: &[Candidate], known: &str, files: &RuleFiles) -> String {
    let about: Vec<&str> = group.iter().map(|own| own.text.as_str()).collect();
    let written = files.about(&about.join(" "), WRITTEN_CHARS);
    let mut user = format!("Known rules:\n{known}\nWritten in the repository:\n{written}\n");
    for (number, candidate) in (1..).zip(group) {
        let files = if candidate.globs.is_empty() {
            "all".to_owned()
        } else {
            show_line(&candidate.globs.join(", "))
        };
        let _ = writeln!(
            user,
            "\nRule {number}. {}\nFiles it is about: {files}",
            candidate.text
        );
        for (number, Looked { shown, .. }) in (1..).zip(&candidate.looked_at) {
            let Place { path, line } = &shown.place;
            let _ = writeln!(
                user,
                "\nPlace {number}: {}, found at line {line}\n{}",
                show_line(path),
                shown.text
            );
        }
    }
    user
}

/// Compares what the search counted with what the second look saw.
fn conclude(
    candidate: &Candidate,
    look: Option<&SecondLook>,
) -> Result<UnwrittenRule, &'static str> {
    let look = look.ok_or("the second look gave no answer")?;
    if let Some(reason) = look.objection.reason() {
        return Err(reason);
    }
    let mut following = candidate.following;
    let mut unclear = 0;
    let mut examples = Vec::new();
    let mut exceptions = Vec::new();
    let mut looked_at = 0;
    for (number, place) in (1..).zip(&candidate.looked_at) {
        let label = look.places.iter().find(|label| label.place == number);
        let verdict = label.map_or(Verdict::Unclear, |label| label.verdict);
        looked_at += usize::from(place.is_kept);
        let own = place.shown.place.clone();
        match (place.is_kept, verdict) {
            (true, Verdict::Follows) => examples.push(own),
            (true, Verdict::Breaks) => return Err("a place that seems to keep to it breaks it"),
            (true, _) => {}
            (false, Verdict::Breaks) => exceptions.push(own),
            // It is kept in a way that the search did not know.
            (false, Verdict::Follows) => following += 1,
            (false, Verdict::Unrelated) => {}
            (false, Verdict::Unclear) => unclear += 1,
        }
    }
    // One place in four may be unclear, for example because a helper with another name does it.
    if examples.len() * 4 < looked_at * 3 {
        return Err("the second look does not see it in the code");
    }
    if (exceptions.len() + unclear) * FOLLOWING_PER_EXCEPTION > following {
        return Err("too many places do not keep to it");
    }
    examples.truncate(KEPT_EXAMPLES);
    let number = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    Ok(UnwrittenRule {
        text: candidate.text.clone(),
        area: candidate.area,
        globs: candidate.globs.clone(),
        keeps: candidate.keeps.clone(),
        following: number(following),
        unclear: number(unclear),
        examples,
        exceptions,
    })
}

//! Compares rules with the code. A model says where to look, the program finds the places and
//! chooses some, a model labels each of them, and the program counts the labels.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;

use futures_util::future::join_all;
use knightsaber_llm::{CallProblem, LlmError, Usage};
use schemars::JsonSchema;
use serde::Deserialize;

use super::call::{Asker, Step, is_limit};
use super::claim::{Claim, Evidence, Outcome};
use super::extract::tidy;
use super::look::{Code, Look};
use super::search::{Place, Tally};
use crate::redact::show_line;

const RULES_PER_SEARCH: usize = 12;
const RULES_PER_JUDGE: usize = 5;
const JUDGE_CHARS: usize = 40_000;
const KEPT_FOLLOWING: usize = 3;
/// With more open places than this, the few clear ones do not speak for the code.
const MAX_UNCLEAR_PER_FOLLOWING: u32 = 2;
const MAX_NOTE_CHARS: usize = 240;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Searches {
    rules: Vec<Search>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    rule: usize,
    patterns: Vec<String>,
    is_ban: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Judgements {
    rules: Vec<Judgement>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Judgement {
    rule: usize,
    places: Vec<Label>,
    outdated: bool,
    summary: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Doubts {
    claims: Vec<Doubt>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Doubt {
    claim: usize,
    reason: String,
    line: u32,
    verdict: Verdict,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Label {
    pub place: usize,
    // Before the verdict, so that the model thinks first.
    reason: String,
    line: u32,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verdict {
    Follows,
    Breaks,
    Unrelated,
    Unclear,
}

/// What was found about each claim, in their order.
#[derive(Debug, Default)]
pub(super) struct Checked {
    /// `None` for a claim that a spending limit kept from being checked.
    pub evidence: Vec<Option<Evidence>>,
    pub usage: Usage,
    pub stopped_by: Option<LlmError>,
}

/// A rule with the text around it.
#[derive(Debug, Clone)]
pub(super) struct Rule<'a> {
    pub claim: &'a Claim,
    pub paragraph: String,
}

/// One rule on its way through the steps.
#[derive(Debug, Clone)]
struct Open<'a> {
    at: usize,
    rule: &'a Rule<'a>,
    is_ban: bool,
    look: Look,
}

pub(super) async fn check(
    asker: Asker<'_>,
    code: &Arc<Code>,
    rules: &[Rule<'_>],
) -> Result<Checked, LlmError> {
    let mut checked = Checked::default();
    checked.evidence.resize_with(rules.len(), || None);
    let batches: Vec<_> = rules
        .chunks(RULES_PER_SEARCH)
        .enumerate()
        .map(|(number, rules)| check_batch(asker, code, rules, number * RULES_PER_SEARCH))
        .collect();
    for batch in join_all(batches).await {
        let batch = batch?;
        checked.usage += batch.usage;
        checked.stopped_by = checked.stopped_by.or(batch.stopped_by);
        for (at, evidence) in batch.evidence {
            checked.evidence[at] = Some(evidence);
        }
    }
    Ok(checked)
}

#[derive(Debug, Default)]
struct Batch {
    evidence: Vec<(usize, Evidence)>,
    usage: Usage,
    stopped_by: Option<LlmError>,
}

impl Batch {
    /// Returns nothing after a spending limit, which is not an error.
    fn take<T>(&mut self, result: Result<(T, Usage), LlmError>) -> Result<Option<T>, LlmError> {
        match result {
            Ok((output, usage)) => {
                self.usage += usage;
                Ok(Some(output))
            }
            Err(error) if is_limit(&error) => {
                self.stopped_by = Some(error);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

async fn check_batch(
    asker: Asker<'_>,
    code: &Arc<Code>,
    rules: &[Rule<'_>],
    first: usize,
) -> Result<Batch, LlmError> {
    let mut batch = Batch::default();
    let open = rules.iter().enumerate().map(|(at, rule)| Open {
        at: first + at,
        rule,
        is_ban: false,
        look: Look::default(),
    });
    let result = search(asker, code, open.collect()).await;
    let Some(open) = batch.take(result)? else {
        return Ok(batch);
    };
    // Rules that nothing in the repository is about cannot get better searches.
    let (retry, mut ready): (Vec<_>, Vec<_>) = open
        .into_iter()
        .partition(|open| open.look.found == 0 && open.look.files > 0);
    if !retry.is_empty() {
        let once_more = Asker {
            asked_again: Some(CallProblem::NothingFound),
            ..asker
        };
        let result = search(once_more, code, retry.clone()).await;
        let again = batch.take(result)?.unwrap_or_default();
        let mut again = again.into_iter();
        ready.extend(retry.into_iter().map(|first| match again.next() {
            Some(second) if second.look.has_searched || !first.look.has_searched => second,
            _ => first,
        }));
    }
    let (judged, decided): (Vec<_>, Vec<_>) = ready
        .into_iter()
        .partition(|open| !open.look.shown.is_empty());
    let decided = decided.iter().map(|open| (open.at, nothing_found(open)));
    batch.evidence.extend(decided);

    let groups = group(judged);
    let answers = join_all(groups.iter().map(|group| judge(asker, group))).await;
    for (group, answer) in groups.iter().zip(answers) {
        let Some(judged) = batch.take(answer.map(|judged| (judged, Usage::default())))? else {
            continue;
        };
        batch.usage += judged.usage;
        batch.stopped_by = batch.stopped_by.or(judged.stopped_by);
        for (number, open) in (1..).zip(group) {
            if judged.unfinished.contains(&number) {
                continue;
            }
            let judgement = judged.rules.iter().find(|own| own.rule == number);
            let evidence = judgement.map_or_else(
                || Evidence::unchecked("The check gave no clear answer."),
                |judgement| conclude(open, judgement),
            );
            batch.evidence.push((open.at, evidence));
        }
    }
    Ok(batch)
}

/// Asks where to look, and looks there.
async fn search<'a>(
    asker: Asker<'_>,
    code: &Arc<Code>,
    mut rules: Vec<Open<'a>>,
) -> Result<(Vec<Open<'a>>, Usage), LlmError> {
    let claims: Vec<Claim> = rules.iter().map(|open| open.rule.claim.clone()).collect();
    let own = Arc::clone(code);
    let surroundings = blocking(move || {
        let all = claims.iter().map(|claim| own.surroundings(claim));
        all.collect::<Vec<_>>()
    })
    .await;
    let mut user = String::from("Rules:\n");
    for (number, (open, around)) in (1..).zip(rules.iter().zip(surroundings)) {
        let _ = write!(
            user,
            "\n{number}. {}\n{} ({} files",
            open.rule.claim.text,
            origin(open.rule),
            around.files,
        );
        if !around.examples.is_empty() {
            let _ = write!(user, ", such as {}", around.examples.join(", "));
        }
        user.push_str(")\n");
        if !around.names.is_empty() {
            let _ = writeln!(user, "Names in the code: {}", around.names.join(", "));
        }
        for problem in &open.look.problems {
            let _ = writeln!(user, "Tried before: {problem}");
        }
    }
    let (answer, usage) = asker.ask_leniently::<Searches>(Step::Search, &user).await?;

    let mut searches = Vec::new();
    for (number, open) in (1..).zip(&mut rules) {
        let search = answer.rules.iter().find(|own| own.rule == number);
        open.is_ban = search.is_some_and(|own| own.is_ban);
        let patterns = search.map(|own| own.patterns.clone()).unwrap_or_default();
        searches.push((open.rule.claim.clone(), patterns));
    }
    let own = Arc::clone(code);
    let looks = blocking(move || {
        let mut cache = HashMap::new();
        let all = searches
            .iter()
            .map(|(claim, patterns)| own.look(claim, patterns, &mut cache));
        all.collect::<Vec<_>>()
    })
    .await;
    for (open, look) in rules.iter_mut().zip(looks) {
        open.look = look;
    }
    Ok((rules, usage))
}

/// Looking through a large repository does not belong on a thread that serves requests.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// Puts rules into one request until it is full.
fn group(rules: Vec<Open<'_>>) -> Vec<Vec<Open<'_>>> {
    let mut groups: Vec<Vec<Open<'_>>> = Vec::new();
    let mut size = 0;
    for open in rules {
        let own: usize = open.look.shown.iter().map(|shown| shown.text.len()).sum();
        match groups.last_mut() {
            Some(group) if group.len() < RULES_PER_JUDGE && size + own <= JUDGE_CHARS => {
                size += own;
                group.push(open);
            }
            _ => {
                size = own;
                groups.push(vec![open]);
            }
        }
    }
    groups
}

pub(super) fn origin(rule: &Rule<'_>) -> String {
    let scope = show_line(&rule.claim.scope.describe());
    format!(
        "Written as: {}\nIn the paragraph: {}\nFiles it is about: {scope}",
        rule.claim.quote, rule.paragraph
    )
}

#[derive(Debug, Default)]
struct Judged {
    rules: Vec<Judgement>,
    usage: Usage,
    /// Numbers of rules with a break that was not looked at again.
    unfinished: HashSet<usize>,
    stopped_by: Option<LlmError>,
}

/// Labels places, and has every place that seems to break a rule looked at a second time.
async fn judge(asker: Asker<'_>, rules: &[Open<'_>]) -> Result<Judged, LlmError> {
    let (labels, usage) = label(asker, rules).await?;
    let mut judged = Judged {
        rules: labels.rules,
        usage,
        ..Judged::default()
    };
    let mut user = String::from("Claims:\n");
    // Where each claim stands: the rule and the place in the answer.
    let mut claims = Vec::new();
    for (at, judgement) in judged.rules.iter_mut().enumerate() {
        let open = judgement.rule.checked_sub(1).and_then(|at| rules.get(at));
        let Some(open) = open else {
            continue;
        };
        for (place, label) in judgement.places.iter_mut().enumerate() {
            let shown = label.place.checked_sub(1);
            let Some(shown) = shown.and_then(|at| open.look.shown.get(at)) else {
                continue;
            };
            if label.verdict != Verdict::Breaks {
                continue;
            }
            // Counts as a break only once it is confirmed.
            label.verdict = Verdict::Unclear;
            // It was written with this break in mind.
            judgement.summary.clear();
            claims.push((at, place));
            let _ = writeln!(
                user,
                "\nClaim {}. Rule: {}\n{}\nPlace: {}\nSaid to break it, because: {}\n{}",
                claims.len(),
                open.rule.claim.text,
                origin(open.rule),
                show_line(&shown.place.path),
                tidy(&label.reason, MAX_NOTE_CHARS),
                shown.text,
            );
        }
    }
    if claims.is_empty() {
        return Ok(judged);
    }
    let answer = asker.ask_leniently::<Doubts>(Step::Doubt, &user).await;
    let doubts = match answer {
        Ok((doubts, usage)) => {
            judged.usage += usage;
            doubts
        }
        // The rules without a break are done.
        Err(error) if is_limit(&error) => {
            let unfinished = claims.iter().map(|(at, _)| judged.rules[*at].rule);
            judged.unfinished = unfinished.collect();
            judged.stopped_by = Some(error);
            return Ok(judged);
        }
        Err(error) => return Err(error),
    };
    for (number, (at, place)) in (1..).zip(claims) {
        let Some(doubt) = doubts.claims.iter().find(|own| own.claim == number) else {
            continue;
        };
        let judgement = &mut judged.rules[at];
        if doubt.verdict == Verdict::Breaks && judgement.summary.is_empty() {
            judgement.summary.clone_from(&doubt.reason);
        }
        let label = &mut judgement.places[place];
        label.verdict = doubt.verdict;
        label.line = doubt.line;
    }
    Ok(judged)
}

async fn label(asker: Asker<'_>, rules: &[Open<'_>]) -> Result<(Judgements, Usage), LlmError> {
    let mut user = String::from("Rules:\n");
    for (number, open) in (1..).zip(rules) {
        let _ = writeln!(
            user,
            "\nRule {number}. {}\n{}",
            open.rule.claim.text,
            origin(open.rule),
        );
        for (number, shown) in (1..).zip(&open.look.shown) {
            let Place { path, line } = &shown.place;
            let _ = writeln!(
                user,
                "\nPlace {number}: {}, found at line {line}\n{}",
                show_line(path),
                shown.text
            );
        }
    }
    asker.ask_leniently(Step::Judge, &user).await
}

/// A ban is kept when nobody does what it forbids.
fn nothing_found(open: &Open<'_>) -> Evidence {
    let look = &open.look;
    let outcome = if look.files > 0 && !look.has_searched {
        return Evidence::unchecked("No search for it worked.");
    } else if look.files > 0 && open.is_ban {
        Outcome::Agrees
    } else {
        Outcome::NoCode
    };
    Evidence {
        outcome,
        tally: Tally {
            files: open.look.files,
            ..Tally::default()
        },
        ..Evidence::unchecked("")
    }
}

/// Counts the labels. Places without one were not looked at properly, so they are unclear.
fn conclude(open: &Open<'_>, judgement: &Judgement) -> Evidence {
    let look = &open.look;
    let mut follow = Vec::new();
    let mut against = Vec::new();
    let mut unclear = 0;
    for (number, shown) in (1..).zip(&look.shown) {
        let label = judgement.places.iter().find(|own| own.place == number);
        let place = || {
            let (first, last) = shown.lines;
            let line = label.map(|own| own.line);
            let line = line.filter(|line| (first..=last).contains(line));
            Place {
                path: shown.place.path.clone(),
                line: line.unwrap_or(shown.place.line),
            }
        };
        match label.map_or(Verdict::Unclear, |own| own.verdict) {
            Verdict::Follows => follow.push(place()),
            Verdict::Breaks => against.push(place()),
            Verdict::Unclear => unclear += 1,
            Verdict::Unrelated => {}
        }
    }
    let count = |number: usize| u32::try_from(number).unwrap_or(u32::MAX);
    let tally = Tally {
        follow: count(follow.len()),
        against: count(against.len()),
        files: look.files,
        found: look.found,
        looked_at: count(look.shown.len()),
        unclear,
    };
    let note = tidy(&judgement.summary, MAX_NOTE_CHARS);
    let outcome = if !against.is_empty() {
        Outcome::Disagrees
    } else if unclear > count(follow.len()) * MAX_UNCLEAR_PER_FOLLOWING {
        return Evidence::unchecked(note);
    } else if !follow.is_empty() {
        Outcome::Agrees
    } else if tally.is_sample() {
        return Evidence::unchecked("The places that were looked at have nothing to do with it.");
    } else if open.is_ban {
        Outcome::Agrees
    } else {
        Outcome::NoCode
    };
    // Without a place that counts, the summary speaks of code that the rule is not about.
    let note = if tally.places() == 0 {
        String::new()
    } else {
        note
    };
    follow.truncate(KEPT_FOLLOWING);
    Evidence {
        outcome,
        tally,
        follow,
        is_outdated: judgement.outdated && against.len() > 1,
        against,
        note,
    }
}

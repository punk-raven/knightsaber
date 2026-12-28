//! Asks whether comments and docstrings still tell the truth about the code next to them.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::ops::Range;

use futures_util::future::join_all;
use knightsaber_core::diff::{FileDiff, LineKind};
use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_llm::{CallId, CallStep, LlmError};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::Semaphore;

use super::before::{after, before};
use super::language::Language;
use super::notes::{Note, worth_asking};
use super::{Drop, EDITED_PROMPT, Found, TOO_MANY};
use crate::crew::Crew;
use crate::knowledge::{Asker, PARALLEL_CALLS, Step, blocking, tidy};
use crate::redact::show_line;
use crate::related::{Codebase, is_test};
use crate::render::{ShownFile, ShownLine, write_part};
use crate::review::{ChangedFile, Harm};
use crate::vet::{FindingCalls, squash};

const CHARS_PER_CALL: usize = 24_000;
const TEXTS_PER_CALL: usize = 20;
const MAX_CALLS: usize = 3;
/// A larger file is generated.
const MAX_FILE_BYTES: usize = 300 * 1024;
/// A longer part is shown without the lines far from the change.
const MAX_SHOWN_LINES: usize = 110;
const MAX_TEXT_LINES: usize = 40;
const HEAD_LINES: usize = 10;
const LINES_AROUND: usize = 6;
const MAX_CLAIMS: usize = 10;
const DOUBT_CHARS: usize = 40_000;
const RELATED_CHARS: usize = 6_000;
/// Other places that a finding names.
const MAX_ALSO: usize = 3;
const MAX_FOUND_LINES: u32 = 10;
const MAX_TITLE_CHARS: usize = 120;
const MAX_SENTENCE_CHARS: usize = 400;

/// What a text is wrong about. Texts that are wrong in the same way become one finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Name,
    Parameter,
    ReturnValue,
    Error,
    Default,
    Unit,
    Behavior,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Mismatches {
    mismatches: Vec<Mismatch>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Mismatch {
    text: usize,
    words: String,
    proof: String,
    kind: Kind,
    title: String,
    explanation: String,
    example: String,
    harm: Harm,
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
    // Before the verdict, so that the model thinks first.
    proof: String,
    reason: String,
    verdict: Verdict,
    harm: Harm,
    same_as: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Misleads,
    Fits,
    Unclear,
    Old,
    Trivial,
}

/// A connected part of a file with the comments in it that are worth asking about.
#[derive(Debug)]
struct Part {
    path: String,
    notes: Vec<Note>,
    lines: Vec<Option<ShownLine>>,
    /// The lines as the model sees them.
    text: String,
}

/// A text that one model holds for false.
#[derive(Debug)]
struct Claim<'a> {
    part: &'a Part,
    kind: Kind,
    is_harmful: bool,
    finding: Finding,
    calls: FindingCalls,
}

/// Makes no call when no file has a comment that the change may have made wrong.
pub(super) async fn check(crew: &Crew, files: &[&ChangedFile], codebase: &Codebase) -> Found {
    let mut found = Found::default();
    let mut parts: Vec<Part> = Vec::new();
    for file in files {
        if language_of(file).is_none() {
            continue;
        }
        let own = (*file).clone();
        match blocking(move || parts_of(&own)).await {
            Ok(own) => parts.extend(own),
            Err(reason) => found.leave_out(&file.diff.path, reason),
        }
    }
    // Nobody may have noticed a text whose code alone changed, so it comes before new ones.
    parts.sort_by_key(|part| part.notes.iter().all(|note| note.is_new));
    let mut groups = group(parts);
    for part in groups.drain(MAX_CALLS.min(groups.len())..).flatten() {
        found.leave_out(&part.path, TOO_MANY);
    }
    if groups.is_empty() {
        return found;
    }

    let room = Semaphore::new(PARALLEL_CALLS as usize);
    let asker = |part| Asker {
        crew,
        room: &room,
        part,
        asked_again: None,
    };
    let calls = (1..).zip(&groups);
    let answers = join_all(calls.map(|(part, group)| ask(asker(part), group))).await;
    let mut claims = Vec::new();
    for (group, answer) in groups.iter().zip(answers) {
        match answer {
            Ok(answer) => {
                found.usage += answer.usage;
                found.gateways.insert(answer.gateway);
                let texts: Vec<_> = texts_of(group).collect();
                let (named, claimed) = (answer.output.mismatches.len(), claims.len());
                for mismatch in answer.output.mismatches {
                    let text = mismatch.text.checked_sub(1).and_then(|at| texts.get(at));
                    match text.and_then(|(part, note)| claim(part, note, &mismatch, answer.call)) {
                        Some(claim) => claims.push(claim),
                        None => found.ungrounded += 1,
                    }
                }
                let is_made_up = named > 0 && claims.len() == claimed;
                if is_made_up && crew.prompts.is_edited(CallStep::CheckComments) {
                    for part in group {
                        found.leave_out(&part.path, EDITED_PROMPT);
                    }
                }
            }
            Err(error) => {
                let paths = group.iter().map(|part| part.path.as_str());
                found.fail(paths, &error, crew, &[CallStep::CheckComments]);
            }
        }
    }
    if !claims.is_empty() {
        doubt(asker(1), claims, codebase, &mut found).await;
    }
    found
}

fn language_of(file: &ChangedFile) -> Option<&'static Language> {
    let path = &file.diff.path;
    Language::of(path).filter(|_| !is_test(path))
}

/// Tells the parts of a file to ask about, or why it cannot be looked at.
fn parts_of(file: &ChangedFile) -> Result<Vec<Part>, &'static str> {
    let path = file.diff.path.as_str();
    let Some(language) = language_of(file) else {
        return Ok(Vec::new());
    };
    let Some(content) = after(file) else {
        let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
        let lines = lines.filter(|line| line.kind != LineKind::Removed);
        let lines: Vec<&str> = lines.map(|line| line.text.as_str()).collect();
        // Without any comment near the change, nothing was missed.
        return if language.comments(&lines.join("\n")).is_empty() {
            Ok(Vec::new())
        } else {
            Err("its full text was not available")
        };
    };
    if content.len() > MAX_FILE_BYTES {
        return Err("the file is too large");
    }
    let Some(old) = before(&file.diff, &content) else {
        return Err("its earlier text could not be worked out");
    };
    let mut parts: Vec<(Range<usize>, Vec<Note>)> = Vec::new();
    for note in worth_asking(language, &old, &content) {
        let (comment, code) = (&note.comment.lines, &note.code);
        let range = comment.start.min(code.start)..comment.end.max(code.end);
        match parts.last_mut() {
            Some((last, notes)) if range.start < last.end => {
                last.start = last.start.min(range.start);
                last.end = last.end.max(range.end);
                notes.push(note);
            }
            _ => parts.push((range, vec![note])),
        }
    }
    if parts.is_empty() {
        return Ok(Vec::new());
    }
    let shown = ShownFile::new(&file.diff, &content);
    let parts = parts.into_iter().map(|(range, notes)| {
        let lines = shown.part(&wanted(&range, &notes, &file.diff));
        Part {
            path: path.to_owned(),
            text: write_part(&lines),
            lines,
            notes,
        }
    });
    Ok(parts.collect())
}

/// The numbers of the lines to show. A long part keeps its texts, the beginning of their code and
/// what is near a change.
fn wanted(range: &Range<usize>, notes: &[Note], diff: &FileDiff) -> BTreeSet<u32> {
    let number = |line: usize| u32::try_from(line + 1).unwrap_or(u32::MAX);
    if range.len() <= MAX_SHOWN_LINES {
        return range.clone().map(number).collect();
    }
    let texts = notes
        .iter()
        .flat_map(|note| note.comment.lines.clone().take(MAX_TEXT_LINES));
    let heads = notes
        .iter()
        .flat_map(|note| note.code.clone().take(HEAD_LINES));
    let changed = diff.hunks.iter().flat_map(|hunk| {
        // A removed line stands where the next line is now.
        let mut next = hunk
            .lines
            .iter()
            .find_map(|line| line.new_line)
            .unwrap_or(1);
        let places = hunk.lines.iter().filter_map(move |line| {
            let place = next;
            next = line.new_line.map_or(next, |own| own.saturating_add(1));
            (line.kind != LineKind::Context).then_some(place)
        });
        places.collect::<Vec<_>>()
    });
    let around = changed.flat_map(|line| {
        let line = usize::try_from(line)
            .unwrap_or(usize::MAX)
            .saturating_sub(1);
        line.saturating_sub(LINES_AROUND)..line.saturating_add(LINES_AROUND + 1)
    });
    let mut wanted = BTreeSet::new();
    for line in texts.chain(heads).chain(around) {
        if wanted.len() == MAX_SHOWN_LINES {
            break;
        }
        if range.contains(&line) {
            wanted.insert(number(line));
        }
    }
    wanted
}

/// Puts parts into one request until it is full.
fn group(parts: Vec<Part>) -> Vec<Vec<Part>> {
    let mut groups: Vec<Vec<Part>> = Vec::new();
    let mut size = 0;
    let mut texts = 0;
    for part in parts {
        size += part.text.len();
        texts += part.notes.len();
        match groups.last_mut() {
            Some(group) if size <= CHARS_PER_CALL && texts <= TEXTS_PER_CALL => group.push(part),
            _ => {
                size = part.text.len();
                texts = part.notes.len();
                groups.push(vec![part]);
            }
        }
    }
    groups
}

fn texts_of(group: &[Part]) -> impl Iterator<Item = (&Part, &Note)> {
    let parts = group.iter();
    parts.flat_map(|part| part.notes.iter().map(move |note| (part, note)))
}

async fn ask(
    asker: Asker<'_>,
    group: &[Part],
) -> Result<knightsaber_llm::Completion<Mismatches>, LlmError> {
    let mut user = String::new();
    let mut number = 0;
    for part in group {
        let _ = writeln!(user, "=== {} ===", show_line(&part.path));
        for note in &part.notes {
            number += 1;
            let change = if note.is_new {
                "The text is new or was changed"
            } else {
                "Only its code changed"
            };
            let _ = writeln!(
                user,
                "Text {number}: {}, about {}. {change}.",
                lines_named(&note.comment.lines),
                lines_named(&note.code),
            );
        }
        user.push_str(&part.text);
        user.push('\n');
    }
    asker.ask(Step::CheckComments, &user).await
}

fn lines_named(lines: &Range<usize>) -> String {
    if lines.len() == 1 {
        format!("line {}", lines.end)
    } else {
        format!("lines {} to {}", lines.start + 1, lines.end)
    }
}

/// Returns `None` when the text does not say this, or when the code that proves it is not there.
fn claim<'a>(
    part: &'a Part,
    note: &Note,
    mismatch: &Mismatch,
    found_by: Option<CallId>,
) -> Option<Claim<'a>> {
    let in_text = |line: &ShownLine| {
        let line = line.number.and_then(|line| usize::try_from(line).ok());
        line.is_some_and(|line| note.comment.lines.contains(&(line - 1)))
    };
    let shown = || part.lines.iter().flatten();
    let own: Vec<&ShownLine> = shown().filter(|line| in_text(line)).collect();
    let words = squash(&mismatch.words);
    let text: String = own.iter().map(|line| squash(&line.text)).collect();
    if words.is_empty() || !text.contains(&words) {
        return None;
    }
    let code = shown().filter(|line| line.number.is_some());
    let code = code.filter(|line| !(note.comment.is_alone && in_text(line)));
    let code: String = code.map(|line| squash(&line.text)).collect();
    let proof = mismatch.proof.lines().map(squash);
    let mut proof = proof.filter(|line| !line.is_empty()).peekable();
    let is_empty = proof.peek().is_none();
    if is_empty || !proof.all(|line| code.contains(&line) && !words.contains(&line)) {
        return None;
    }
    // Words that go on in the next line stand for the whole text.
    let one = own.iter().find(|line| squash(&line.text).contains(&words));
    let (first, last) = match one {
        Some(line) => (line.number?, line.number?),
        None => (own.first()?.number?, own.last()?.number?),
    };
    let last = last.min(first + MAX_FOUND_LINES - 1);
    let evidence: Vec<&str> = own
        .iter()
        .filter(|line| line.number.is_some_and(|own| (first..=last).contains(&own)))
        .map(|line| line.text.as_str())
        .collect();
    Some(Claim {
        part,
        kind: mismatch.kind,
        is_harmful: mismatch.harm != Harm::Other,
        finding: Finding {
            path: part.path.clone(),
            start_line: first,
            end_line: last,
            severity: Severity::Suggestion,
            category: Category::Documentation,
            title: tidy(&mismatch.title, MAX_TITLE_CHARS),
            explanation: tidy(&mismatch.explanation, MAX_SENTENCE_CHARS),
            example: tidy(&mismatch.example, MAX_SENTENCE_CHARS),
            evidence: evidence.join("\n"),
            replacement: None,
            rule: None,
        },
        calls: FindingCalls {
            found_by,
            ..FindingCalls::default()
        },
    })
}

/// Keeps only the claims that a second look cannot reject.
async fn doubt(
    asker: Asker<'_>,
    mut claims: Vec<Claim<'_>>,
    codebase: &Codebase,
    found: &mut Found,
) {
    claims.sort_by_key(|claim| Reverse(claim.is_harmful));
    let mut user = String::from("Claims:\n");
    let mut code = String::new();
    let mut shown: Vec<&Part> = Vec::new();
    let mut count = 0;
    for claim in &claims {
        if !shown.iter().any(|part| std::ptr::eq(*part, claim.part)) {
            if count > 0 && code.len() + claim.part.text.len() > DOUBT_CHARS {
                break;
            }
            let path = show_line(&claim.part.path);
            let _ = writeln!(code, "=== {path} ===\n{}", claim.part.text);
            shown.push(claim.part);
        }
        count += 1;
        let finding = &claim.finding;
        let _ = writeln!(
            user,
            "\nClaim {count}. {}, lines {} to {}\n{}\n{}\nThe text there: {}",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
            finding.title,
            finding.explanation,
            show_line(&finding.evidence),
        );
        if count == MAX_CLAIMS {
            break;
        }
    }
    for claim in claims.drain(count..) {
        found.drop(claim.finding, claim.calls, Drop::OverLimit);
    }
    let findings: Vec<Finding> = claims.iter().map(|claim| claim.finding.clone()).collect();
    let related = codebase.look_around(&findings, &code, RELATED_CHARS).await;
    let _ = write!(user, "\nCode:\n{code}\nRelated code:\n{related}");
    let answer = match asker.ask::<Doubts>(Step::DoubtComments, &user).await {
        Ok(answer) => answer,
        Err(error) => {
            let paths = claims.iter().map(|claim| claim.part.path.as_str());
            found.fail(paths, &error, asker.crew, &[CallStep::DoubtComments]);
            return;
        }
    };
    found.usage += answer.usage;
    found.gateways.insert(answer.gateway);
    let doubted = 1..=claims.len();
    let mut doubts = answer.output.claims.iter();
    let is_answered = doubts.any(|doubt| doubted.contains(&doubt.claim));
    if !is_answered && asker.crew.prompts.is_edited(CallStep::DoubtComments) {
        for claim in &claims {
            found.leave_out(&claim.part.path, EDITED_PROMPT);
        }
    }
    let visible = squash(&format!("{code}\n{related}"));
    let mut kept: Vec<Claim<'_>> = Vec::new();
    let mut kept_numbers = BTreeSet::new();
    for (number, mut claim) in (1..).zip(claims) {
        claim.calls.verified_by = answer.call;
        let mut doubts = answer.output.claims.iter();
        let Some(doubt) = doubts.find(|doubt| doubt.claim == number) else {
            let reason = "The second look gave no verdict.".to_owned();
            found.drop(claim.finding, claim.calls, Drop::Rejected(reason));
            continue;
        };
        let reason = tidy(&doubt.reason, MAX_SENTENCE_CHARS);
        let mut proof = doubt.proof.lines().map(squash);
        let is_proven = proof.all(|line| visible.contains(&line)) && !doubt.proof.trim().is_empty();
        if doubt.verdict != Verdict::Misleads || !is_proven {
            found.drop(claim.finding, claim.calls, Drop::Rejected(reason));
        } else if doubt
            .same_as
            .is_some_and(|other| kept_numbers.contains(&other))
        {
            found.drop(claim.finding, claim.calls, Drop::Repeat(reason));
        } else {
            claim.is_harmful &= doubt.harm != Harm::Other;
            kept_numbers.insert(number);
            kept.push(claim);
        }
    }
    kept.sort_by_key(|claim| Reverse(claim.is_harmful));
    found.findings.extend(one_per_kind(kept));
}

/// Lets the first text of each kind name the others.
fn one_per_kind(claims: Vec<Claim<'_>>) -> Vec<(Finding, FindingCalls)> {
    let mut order = Vec::new();
    let mut kinds: HashMap<Kind, Vec<Claim<'_>>> = HashMap::new();
    for claim in claims {
        let same = kinds.entry(claim.kind).or_default();
        if same.is_empty() {
            order.push(claim.kind);
        }
        same.push(claim);
    }
    let findings = order.iter().filter_map(|kind| {
        let mut same = kinds.remove(kind)?.into_iter();
        let mut first = same.next()?;
        let others: Vec<Finding> = same.map(|claim| claim.finding).collect();
        if !others.is_empty() {
            let named = others.iter().take(MAX_ALSO).map(|other| {
                let title = other.title.trim_end_matches('.');
                format!("{}:{} ({title})", show_line(&other.path), other.start_line)
            });
            let named: Vec<String> = named.collect();
            let _ = write!(first.finding.explanation, " Also in {}", named.join(", "));
            if others.len() > MAX_ALSO {
                let _ = write!(
                    first.finding.explanation,
                    " and {} more places",
                    others.len() - MAX_ALSO
                );
            }
            first.finding.explanation.push('.');
        }
        if first.is_harmful {
            first.finding.severity = Severity::MustFix;
        }
        Some((first.finding, first.calls))
    });
    findings.collect()
}

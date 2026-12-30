//! Decides what the evidence shows. This is the only place that can call a claim proven.

use serde::{Deserialize, Serialize};

use crate::clean::{clean_line, mentions, shows, with_other_numbers};
use crate::evidence::Evidence;
use crate::plan::Gap;
use crate::script::{Check, Item, Kind, Role};
use crate::wire::{Attempt, Downloaded, Moment, Problem, Side, SideReport, Stop};

/// How often something has to go wrong in the new version before it is reported.
const FAILURES: usize = 3;
/// How often a claim has to be missing in the old version.
const MISSES: usize = 2;
const OLD_RUNNER: &str = "The files for proofs in this repository are out of date and cannot look into \
     downloads yet. Proofs > Set up in the panel updates them.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// A claim that holds in the new version and did not in the old one, or an own proof that
    /// holds in the new one.
    Proven,
    /// A claim that does not hold.
    Failed,
    /// Worked before and does not any more.
    Regression,
    /// Works in both versions.
    Same,
    /// Did not work before either, so it does not count against the pull request.
    AlreadyBroken,
    NotChecked,
}

/// What became of one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Judged {
    pub item: Item,
    pub verdict: Verdict,
    /// One or two sentences for the reader.
    pub reason: String,
    /// What each version did, in a few words.
    pub before: String,
    pub after: String,
    /// When the shown attempts did their steps and were checked, for the times next to a video.
    pub old_times: Option<Times>,
    pub new_times: Option<Times>,
    /// Another script for the steps might reach what this one did not.
    pub can_be_repaired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Times {
    pub opened_ms: u32,
    pub checked_ms: u32,
    pub length_ms: u32,
}

/// The result of the whole proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Every claim is proven, and nothing that was looked at got worse.
    Matches,
    Failed,
    Regression,
    NotChecked,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProofResult {
    pub items: Vec<Judged>,
    /// Claims that nobody could test.
    pub gaps: Vec<Gap>,
    pub old: Option<SideReport>,
    pub new: Option<SideReport>,
    pub out_of_time: bool,
    /// The app could have changed its own results.
    pub is_weak: bool,
    /// Why there is no result at all.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub proven: usize,
    pub failed: usize,
    pub worse: usize,
    pub not_checked: usize,
}

impl ProofResult {
    #[must_use]
    pub fn failed(problem: impl Into<String>) -> Self {
        Self {
            problem: Some(problem.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn counts(&self) -> Counts {
        let count = |verdict| {
            let items = self.items.iter();
            items.filter(|judged| judged.verdict == verdict).count()
        };
        Counts {
            proven: count(Verdict::Proven),
            failed: count(Verdict::Failed),
            worse: count(Verdict::Regression),
            not_checked: count(Verdict::NotChecked) + self.gaps.len(),
        }
    }

    /// Worked out anew each time, so that it can never say more than the items do.
    #[must_use]
    pub fn outcome(&self) -> Outcome {
        let Counts {
            failed,
            worse,
            not_checked,
            ..
        } = self.counts();
        // An own proof says nothing about what the pull request says.
        let is_proven = |one: &Judged| one.verdict == Verdict::Proven;
        let has_claim = self
            .items
            .iter()
            .any(|one| one.item.kind == Kind::Claim && is_proven(one));
        let has_working_flow = self.items.iter().any(|one| one.verdict == Verdict::Same);
        if worse > 0 {
            Outcome::Regression
        } else if failed > 0 {
            Outcome::Failed
        } else if self.problem.is_none()
            && !self.out_of_time
            && not_checked == 0
            && has_claim
            && has_working_flow
        {
            Outcome::Matches
        } else {
            Outcome::NotChecked
        }
    }
}

/// What one attempt shows, after the words of the runner were compared with the page it sent along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen<'a> {
    Holds,
    /// This check does not hold.
    Fails(&'a Check),
    /// An element that a step needs is not on the page.
    Missing(usize),
    /// The page reported an error, which only counts for things that should go on working.
    Errors,
    /// Nothing can be said.
    Unclear,
}

pub fn judge(items: &[Item], evidence: &Evidence) -> Vec<Judged> {
    let report = &evidence.report;
    let old = report.old.as_ref();
    let is_old_fine = old.is_some_and(|old| old.problem.is_none());
    let new_on_time = report.new.as_ref().filter(|side| !side.late);
    let new_problem = new_on_time.and_then(|side| side.problem);
    let mut judged = Vec::new();
    if let (true, Some(problem)) = (is_old_fine, new_problem) {
        judged.extend(does_not_start(problem));
    }
    let blocked = match (&report.old, &report.new) {
        (Some(old), Some(new)) => blocked("old", old).or_else(|| blocked("new", new)),
        (Some(old), None) if old.problem.is_some() => blocked("old", old),
        _ => Some("It was not tried, because the time ran out.".to_owned()),
    };
    judged.extend(items.iter().map(|item| match &blocked {
        Some(reason) => Judged {
            reason: reason.clone(),
            ..not_checked(item)
        },
        None => judge_item(item, evidence),
    }));
    judged
}

/// Why a version could not be tried, if so.
fn blocked(name: &str, side: &SideReport) -> Option<String> {
    let what = match side.problem? {
        _ if side.late => "was not ready before the time limit",
        Problem::Install => "could not be installed",
        Problem::Start => "did not start",
        Problem::SignIn => "did not let the test user sign in",
        Problem::Busy => "could not be tried, because something else answered at its address",
    };
    Some(format!("The {name} version {what}."))
}

/// An app that no longer starts is worse than any broken page.
fn does_not_start(problem: Problem) -> Option<Judged> {
    let (title, after) = match problem {
        Problem::Install => ("The app can be installed", "Fails"),
        Problem::Start => ("The app starts", "Does not start"),
        Problem::SignIn => ("The test user can sign in", "Cannot sign in"),
        Problem::Busy => return None,
    };
    let item = Item {
        id: "start".into(),
        kind: Kind::Flow,
        title: title.into(),
        steps: Vec::new(),
        checks: Vec::new(),
        own: None,
    };
    Some(Judged {
        verdict: Verdict::Regression,
        reason: "This worked with the old version and failed twice with the new one. If the pull \
                 request changes how the app is started, PROOF.md has to change as well."
            .into(),
        before: "Works".into(),
        after: after.into(),
        ..not_checked(&item)
    })
}

fn not_checked(item: &Item) -> Judged {
    Judged {
        item: item.clone(),
        verdict: Verdict::NotChecked,
        reason: String::new(),
        before: "-".into(),
        after: "-".into(),
        old_times: None,
        new_times: None,
        can_be_repaired: false,
    }
}

fn judge_item(item: &Item, evidence: &Evidence) -> Judged {
    let see = |side| -> Vec<Seen<'_>> {
        let attempts = evidence.attempts(&item.id, side).iter();
        attempts
            .map(|attempt| look_at(item, attempt, side))
            .collect()
    };
    let (old, new) = (see(Side::Old), see(Side::New));
    let (verdict, reason) = match item.kind {
        // Without this, "all of them hold" would be true of none.
        _ if old.is_empty() || new.is_empty() => {
            open("It was not tried, because the time ran out.")
        }
        _ if needs_newer_runner(item, evidence) => open(OLD_RUNNER),
        Kind::Claim => judge_claim(item, &old, &new),
        Kind::Flow => judge_flow(item, &old, &new),
        Kind::Own => judge_own(item, &old, &new),
    };
    let has_pictures = [Side::Old, Side::New]
        .into_iter()
        .all(|side| evidence.has(&item.id, side, Some(Moment::End)));
    let has_video = evidence.has(&item.id, Side::New, None);
    let is_shown = has_pictures && has_video;
    let (verdict, reason) = if verdict == Verdict::Proven && !is_shown {
        let reason = "It held, but the recording is missing or damaged.";
        (Verdict::NotChecked, reason.to_owned())
    } else {
        (verdict, reason)
    };
    let reason = match shown_instead(&new, evidence.attempts(&item.id, Side::New)) {
        Some(line) if matches!(verdict, Verdict::Failed | Verdict::Regression) => {
            format!("{reason} The page shows \"{line}\" instead.")
        }
        _ => reason,
    };
    let missed_a_step = match item.kind {
        Kind::Claim | Kind::Own => new.last(),
        Kind::Flow => old.last(),
    };
    Judged {
        can_be_repaired: verdict != Verdict::Failed
            && matches!(missed_a_step, Some(Seen::Missing(_))),
        verdict,
        reason,
        before: in_words(item, old.last()),
        after: in_words(item, new.last()),
        old_times: evidence.shown(&item.id, Side::Old).and_then(times),
        new_times: evidence.shown(&item.id, Side::New).and_then(times),
        item: item.clone(),
    }
}

/// What stood in the place of a missing text, when every try has shown the same.
fn shown_instead(seen: &[Seen<'_>], attempts: &[Attempt]) -> Option<String> {
    let mut lines = seen.iter().zip(attempts).map(|(seen, attempt)| match seen {
        Seen::Fails(Check::Text { text }) => with_other_numbers(&attempt.text, text),
        _ => None,
    });
    let line = lines.next()??;
    lines
        .all(|other| other == Some(line))
        .then(|| clean_line(line, 160))
}

fn judge_claim(item: &Item, old: &[Seen<'_>], new: &[Seen<'_>]) -> (Verdict, String) {
    let is_miss = |seen: &Seen<'_>| matches!(seen, Seen::Fails(_) | Seen::Missing(_));
    let holds = |seen: &Seen<'_>| *seen == Seen::Holds;
    if new.iter().all(holds) {
        return if old.iter().all(holds) {
            open("The old version already did this, so the test does not show a change.")
        } else if old.len() >= MISSES && old.iter().all(is_miss) && old.windows(2).all(is_same) {
            let shown = item.checks.iter().map(ToString::to_string);
            let shown = shown.collect::<Vec<_>>().join(". ");
            (
                Verdict::Proven,
                format!("{shown}. The old version did not."),
            )
        } else {
            open("It holds in the new version, but the old one did not give a clear answer.")
        };
    }
    if new.len() >= FAILURES
        && new.iter().all(|seen| matches!(seen, Seen::Fails(_)))
        && let Some(Seen::Fails(check)) = new.last()
    {
        let missing = check.when_missing();
        return (
            Verdict::Failed,
            format!("{missing}, in {FAILURES} of {FAILURES} tries."),
        );
    }
    if let Some(Seen::Missing(step)) = new.last() {
        return open(&cannot_reach(item, *step));
    }
    if new.iter().any(holds) {
        return open("It held in some tries and not in others.");
    }
    open("The new version did not give a clear answer.")
}

/// An own proof says how the app has to be, so only the new version decides whether it holds. The old
/// one decides whether a failure counts against the pull request.
fn judge_own(item: &Item, old: &[Seen<'_>], new: &[Seen<'_>]) -> (Verdict, String) {
    if new.iter().all(|seen| *seen == Seen::Holds) {
        let shown = item.checks.iter().map(ToString::to_string);
        let shown = shown.collect::<Vec<_>>().join(". ");
        return (Verdict::Proven, format!("{shown}."));
    }
    judge_flow(item, old, new)
}

fn judge_flow(item: &Item, old: &[Seen<'_>], new: &[Seen<'_>]) -> (Verdict, String) {
    let holds = |seen: &Seen<'_>| *seen == Seen::Holds;
    let breaks = |seen: &Seen<'_>| matches!(seen, Seen::Fails(_) | Seen::Missing(_) | Seen::Errors);
    let worked = old.iter().all(holds);
    if worked && new.iter().all(holds) {
        return (Verdict::Same, "It works in both versions.".into());
    }
    if worked && new.len() >= FAILURES && new.iter().all(breaks) {
        let what = in_words(item, new.last());
        let reason = format!("It worked before. Now: {what}, in {FAILURES} of {FAILURES} tries.");
        return (Verdict::Regression, reason);
    }
    if old.len() >= MISSES && old.iter().all(breaks) && new.iter().all(breaks) {
        // A test that never fits looks the same as a page that is broken.
        return if let Some(Seen::Missing(step)) = old.last() {
            open(&cannot_reach(item, *step))
        } else {
            let reason = "It fails in both versions, so it does not count against this change.";
            (Verdict::AlreadyBroken, reason.into())
        };
    }
    if new.iter().any(holds) && new.iter().any(breaks) {
        return open("It worked in some tries and not in others.");
    }
    open("The two versions did not give a clear answer.")
}

fn open(reason: &str) -> (Verdict, String) {
    (Verdict::NotChecked, reason.to_owned())
}

/// Two tries at the old version have to end at the same place.
fn is_same(pair: &[Seen<'_>]) -> bool {
    pair.first() == pair.last()
}

fn cannot_reach(item: &Item, step: usize) -> String {
    let step = item.steps.get(step).map(ToString::to_string);
    format!(
        "The test got stuck at this step: {}.",
        step.unwrap_or_default()
    )
}

fn in_words(item: &Item, seen: Option<&Seen<'_>>) -> String {
    let words = match seen {
        None => "-".to_owned(),
        Some(Seen::Holds) => match item.kind {
            Kind::Claim | Kind::Own => item
                .checks
                .first()
                .map(ToString::to_string)
                .unwrap_or_default(),
            Kind::Flow => "Works".to_owned(),
        },
        Some(Seen::Fails(check)) => check.when_missing(),
        Some(Seen::Missing(step)) => {
            let step = item.steps.get(*step).map(ToString::to_string);
            format!("Cannot do this: {}", step.unwrap_or_default())
        }
        Some(Seen::Errors) => "The page reports an error".to_owned(),
        Some(Seen::Unclear) => "No clear answer".to_owned(),
    };
    clean_line(&words, 160)
}

fn times(attempt: &Attempt) -> Option<Times> {
    let checked_ms = attempt.checked_ms?;
    Some(Times {
        opened_ms: *attempt.steps_ms.first()?,
        checked_ms,
        length_ms: attempt.length_ms.max(checked_ms),
    })
}

fn needs_newer_runner(item: &Item, evidence: &Evidence) -> bool {
    let sides = [Side::Old, Side::New].into_iter();
    let mut attempts = sides.flat_map(|side| evidence.attempts(&item.id, side));
    let has_file = |check: &Check| matches!(check, Check::File { .. });
    item.checks.iter().any(has_file) && attempts.any(|attempt| attempt.files.is_none())
}

fn look_at<'a>(item: &'a Item, attempt: &Attempt, side: Side) -> Seen<'a> {
    if let Some(stopped) = attempt.stopped {
        // An app whose first page does not open says nothing about a claim.
        return if stopped.step > 0 && stopped.why == Stop::NotFound {
            Seen::Missing(stopped.step)
        } else {
            Seen::Unclear
        };
    }
    if attempt.checks.len() != item.checks.len() || attempt.address.is_empty() {
        return Seen::Unclear;
    }
    let mut failed = None;
    for (check, says_it_holds) in item.checks.iter().zip(&attempt.checks) {
        if misses_a_file(check, attempt) {
            return Seen::Unclear;
        }
        // Only for the old version: in the new one, the field could go by another name.
        let may_lack_field = item.kind == Kind::Claim && side == Side::Old;
        let is_clear_miss = !says_it_holds
            && (holds_something_else(check, &attempt.outline)
                || may_lack_field && lacks_field(check, attempt));
        if agrees(check, attempt) != *says_it_holds && !is_clear_miss {
            return Seen::Unclear;
        }
        if !says_it_holds {
            failed.get_or_insert(check);
        }
    }
    if let Some(check) = failed {
        return Seen::Fails(check);
    }
    let has_errors = !attempt.page_errors.is_empty() || !attempt.server_errors.is_empty();
    if item.kind == Kind::Flow && has_errors {
        return Seen::Errors;
    }
    Seen::Holds
}

/// Whether the text and the outline of the page say the same as the check.
fn agrees(check: &Check, attempt: &Attempt) -> bool {
    let Attempt { text, outline, .. } = attempt;
    let has_element = |role: Role, name: &str| {
        outline.lines().any(|line| {
            let line = line.trim_start_matches([' ', '-', '\'', '"']);
            let rest = line.strip_prefix(role.name());
            rest.is_some_and(|rest| rest.starts_with(' ') && shows(rest, name))
        })
    };
    match check {
        Check::Text { text: wanted } => shows(text, wanted) || shows(outline, wanted),
        Check::NoText { text: wanted } => !mentions(text, wanted) && !mentions(outline, wanted),
        Check::Element { role, name } => has_element(*role, name),
        Check::NoElement { role, name } => !has_element(*role, name),
        Check::Field { value, .. } => value.is_empty() || shows(outline, value),
        Check::Address { path } => attempt.address == *path,
        Check::File { name, text: wanted } => files_named(attempt, name)
            .any(|file| file.text.as_ref().is_some_and(|text| shows(text, wanted))),
    }
}

fn files_named<'a>(attempt: &'a Attempt, name: &'a str) -> impl Iterator<Item = &'a Downloaded> {
    let files = attempt.files.iter().flatten();
    files.filter(move |file| mentions(&file.name, name))
}

/// Whether a file came that nobody could read, so that nothing can be said about what it holds.
fn misses_a_file(check: &Check, attempt: &Attempt) -> bool {
    let Check::File { name, .. } = check else {
        return false;
    };
    !agrees(check, attempt) && files_named(attempt, name).any(|file| file.text.is_none())
}

/// Whether the page does not even mention the name of the field.
fn lacks_field(check: &Check, attempt: &Attempt) -> bool {
    let Check::Field { label, .. } = check else {
        return false;
    };
    !mentions(&attempt.text, label) && !mentions(&attempt.outline, label)
}

/// Whether the outline shows something else in the field of a check. With several fields of that name,
/// all of them have to. Anything that is not sure counts as no.
fn holds_something_else(check: &Check, outline: &str) -> bool {
    let Check::Field { label, value } = check else {
        return false;
    };
    let lines: Vec<&str> = outline.lines().collect();
    let fields = lines.iter().enumerate().filter_map(|(at, line)| {
        let (role, name, rest) = read_line(line)?;
        let is_field = matches!(role, "textbox" | "searchbox" | "spinbutton" | "combobox");
        if !is_field || !mentions(&name, label) {
            return None;
        }
        let depth = indent(line);
        let inside = lines[at + 1..].iter().copied();
        let inside = inside.take_while(move |line| indent(line) > depth);
        Some(if role == "combobox" {
            is_other_option(inside, value)
        } else {
            is_other_text(&rest, inside, value)
        })
    });
    let mut fields = fields.peekable();
    fields.peek().is_some() && fields.all(|is_other| is_other)
}

/// The wanted option has to be there without being chosen. Otherwise it could go by another name.
fn is_other_option<'a>(inside: impl Iterator<Item = &'a str>, wanted: &str) -> bool {
    let options = inside.filter_map(read_line);
    let options = options.filter(|(role, ..)| *role == "option");
    let (chosen, others): (Vec<_>, Vec<_>) =
        options.partition(|(.., rest)| rest.contains("[selected]"));
    let has_wanted =
        |options: &[(&str, String, String)]| options.iter().any(|(_, name, _)| shows(name, wanted));
    !chosen.is_empty() && !has_wanted(&chosen) && (wanted.is_empty() || has_wanted(&others))
}

fn is_other_text<'a>(rest: &str, inside: impl Iterator<Item = &'a str>, wanted: &str) -> bool {
    let mut text = rest.split_once(": ").map_or("", |(_, text)| text);
    for line in inside {
        let line = line.trim_start();
        if let Some(inner) = line.strip_prefix("- text: ") {
            text = inner;
        } else if !line.starts_with("- /") {
            return false;
        }
    }
    let text = serde_json::from_str(text).unwrap_or_else(|_| text.to_owned());
    if wanted.is_empty() {
        !text.trim().is_empty()
    } else {
        !shows(&text, wanted)
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Role, name and the rest of a line such as `- textbox "Name" [disabled]: Ann`.
fn read_line(line: &str) -> Option<(&str, String, String)> {
    let line = line.trim_start().strip_prefix("- ")?;
    // YAML puts a line with special characters in quotes and doubles those inside.
    let (line, is_quoted) = match line.strip_prefix('\'') {
        Some(line) => (line, true),
        None => (line, false),
    };
    let (role, rest) = line.split_once(' ')?;
    let rest = if is_quoted {
        rest.replace("''", "'")
    } else {
        rest.to_owned()
    };
    let mut names = serde_json::Deserializer::from_str(&rest).into_iter::<String>();
    let name = names.next()?.ok()?;
    let rest = rest[names.byte_offset()..].to_owned();
    Some((role, name, rest))
}

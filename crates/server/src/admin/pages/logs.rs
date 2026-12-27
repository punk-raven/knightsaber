//! What ran and what it took: a list, and for each run a timeline down to each call to a model.

use std::collections::{BTreeMap, BTreeSet};

use knightsaber_llm::CallStep;
use knightsaber_ui::components::{
    Badge, BadgeVariant, ButtonColor, ButtonSize, ButtonVariant, TableCell, TableRow,
};
use knightsaber_ui::parts::{
    ButtonLink, CodeText, Column, EmptyState, FramedTable, PhoneLabel, StatTile, StatTone,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use time::OffsetDateTime;

use super::calls::{
    backed_up, call_cost, call_models, call_name, call_tokens, has_parts, share_problem,
    share_provider, share_text,
};
use super::list::{DAYS, FilterSelect, KINDS, ListQuery, Pager, RESULTS, ResultBadge, RunAssets};
use super::review::{ApplyButton, Tab, unrecorded_cost};
use super::reviews::still_open;
use super::scans::{ScanSteps, steps as scan_steps};
use super::settings::provider_name;
use super::words::{self, NOT_REPORTED, Record, count, name, number};
use super::{age, dollars, upper_first};
use crate::calls::Work;
use crate::runs::{Call, RepoRuns, Run, RunResult, Totals};
use crate::scans::{Scan, ScanState, Scanner, Scans};
use crate::steps;

const PATH: &str = "/logs";

pub(in crate::admin) struct LogsPage {
    pub query: ListQuery,
    pub runs: Vec<Run>,
    pub has_older: bool,
    pub totals: Totals,
    pub repos: Vec<RepoRuns>,
    /// False on a server where nothing has run yet.
    pub has_any: bool,
}

impl<L: DataLoader> WebRenderSync<L> for LogsPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            query,
            runs,
            has_older,
            totals,
            repos,
            has_any,
        } = self;
        let older = runs.last().filter(|_| has_older);
        let older = older.map(|last| query.link(PATH, Some(last.position())));
        html_sync! {
            {RunAssets}
            <div class="pb-stack">
                <h1 class="pb-title">"Logs"</h1>
                <p class="pb-lead">
                    "What ran, how many tokens it used and how long it took. Never code or prompt text."
                </p>
            </div>
            {if has_any {
                html_sync! {
                    {Stats { totals: &totals }}
                    {Filters { query: &query, repos: &repos }}
                    <div id="runs" class="rv-column" data-swap>
                        {if runs.is_empty() {
                            html_sync! { <p class="rv-empty pb-cut">"Nothing matches these filters."</p> }
                                .render(cx)?;
                        } else {
                            LogTable { runs: &runs }.render(cx)?;
                        }}
                        {Pager {
                            what: "runs",
                            newest: query.after.map(|_| query.link(PATH, None)),
                            older,
                        }}
                    </div>
                }.render(cx)?;
            } else {
                EmptyState::<()> {
                    title: "Nothing has run yet",
                    description: "Reviews and rule readings appear here.",
                    action: None,
                }.render(cx)?;
            }}
            <p class="pb-lead">
                "A " <b>"rule reading"</b>
                " is when Knightsaber reads files such as AGENTS.md and compares their rules with your code, or looks for rules that nobody wrote down."
            </p>
        }
        .render(cx)
    }
}

struct Stats<'a> {
    totals: &'a Totals,
}

impl<L: DataLoader> WebRenderSync<L> for Stats<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Totals {
            runs,
            failed,
            tokens,
            cost_usd,
        } = self.totals;
        let tone = if *failed > 0 {
            StatTone::Bad
        } else {
            StatTone::Plain
        };
        html_sync! {
            <dl class="pb-stats" id="totals" data-swap>
                {for (label, value, tone) in [
                    ("Runs", number(*runs), StatTone::Plain),
                    ("Tokens", number(*tokens), StatTone::Plain),
                    ("Cost", dollars(*cost_usd), StatTone::Plain),
                    ("Failed", number(*failed), tone),
                ] {
                    StatTile { label, value: &value, note: None, tone }.render(cx)?;
                }}
            </dl>
        }
        .render(cx)
    }
}

struct Filters<'a> {
    query: &'a ListQuery,
    repos: &'a [RepoRuns],
}

impl<L: DataLoader> WebRenderSync<L> for Filters<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { query, repos } = self;
        let ids: Vec<_> = repos.iter().map(|repo| repo.repo_id.to_string()).collect();
        let names: Vec<_> = repos.iter().map(|repo| name(&repo.repo)).collect();
        let mut options = vec![("", "All repositories")];
        options.extend(
            ids.iter()
                .zip(&names)
                .map(|(id, name)| (id.as_str(), &**name)),
        );
        let picked = query.filter.repo_ids.first();
        let picked = picked.map(i64::to_string).unwrap_or_default();
        html_sync! {
            <form class="rv-filters" method="get" action={PATH} data-filters>
                {FilterSelect { name: "type", label: "Type", value: query.kind(), options: KINDS }}
                {FilterSelect { name: "repo", label: "Repository", value: &picked, options: &options }}
                {FilterSelect { name: "result", label: "Result", value: query.result(), options: RESULTS }}
                {FilterSelect { name: "days", label: "Time", value: query.days(), options: DAYS }}
                {ApplyButton("Show")}
            </form>
        }
        .render(cx)
    }
}

fn log_path(work: Work) -> String {
    match work {
        Work::Review(id) => format!("/logs/review/{id}"),
        Work::Reading(id) => format!("/logs/reading/{id}"),
    }
}

/// What a run is about, in one line.
fn subject(run: &Run) -> String {
    match (run.work(), &run.title) {
        (Work::Reading(_), _) if run.is_search => "Unwritten rules".to_owned(),
        (Work::Reading(_), _) => "Rules of the repository".to_owned(),
        (Work::Review(_), Some(title)) => name(title).into_owned(),
        (Work::Review(_), None) => "Pull request".to_owned(),
    }
}

fn heading(run: &Run) -> String {
    let repo = name(&run.repo);
    match run.number {
        Some(number) => format!("{repo} #{number}"),
        None => repo.into_owned(),
    }
}

/// Counts what came out of it, if it has a result.
fn found(run: &Run) -> Option<String> {
    if !matches!(run.result, RunResult::Done | RunResult::Partial) {
        return None;
    }
    Some(match run.work() {
        Work::Review(_) => match run.must_fix + run.should_fix + run.minor {
            0 if run.still_open > 0 => still_open(run.still_open),
            0 => "No findings".to_owned(),
            findings => count(findings, "finding", "findings"),
        },
        Work::Reading(_) => run.rule_count.map_or_else(
            || NOT_REPORTED.to_owned(),
            |rules| count(rules.into(), "rule", "rules"),
        ),
    })
}

fn run_cost(run: &Run) -> String {
    if Record::of(&run.spent) == Record::Nothing {
        "-".to_owned()
    } else {
        dollars(run.spent.cost_usd)
    }
}

struct LogTable<'a> {
    runs: &'a [Run],
}

impl<L: DataLoader> WebRenderSync<L> for LogTable<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let column = |label| Column {
            label,
            at_end: false,
        };
        let end = |label| Column {
            label,
            at_end: true,
        };
        html_sync! {
            <div class="rv-table">
                {FramedTable {
                    columns: &[
                        column("Run"),
                        column("Type"),
                        column("Result"),
                        column("Found"),
                        end("Tokens"),
                        end("Cost"),
                        end("Time"),
                        end("When"),
                        column(""),
                    ],
                    rows: LogRows(self.runs),
                }}
            </div>
        }
        .render(cx)
    }
}

struct LogRows<'a>(&'a [Run]);

impl<L: DataLoader> WebRenderSync<L> for LogRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let now = OffsetDateTime::now_utc();
        for run in self.0 {
            let (kind, type_name) = match run.work() {
                Work::Review(_) => (BadgeVariant::Default, "Review"),
                Work::Reading(_) => (BadgeVariant::Outline, "Rule reading"),
            };
            let heading = heading(run);
            let subject = subject(run);
            let label = format!("View log of {heading}, {}", CodeText(&subject).plain());
            let found = found(run);
            let reason = run.reason();
            let time = Record::of(&run.spent).of_calls(|| words::took(run.spent.worked_ms));
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! {
                            <b>{heading.as_str()}</b>
                            <small>{CodeText(&subject)}</small>
                        }),
                        ..TableCell::default()
                    }}
                    {TableCell {
                        class: Some("is-short"),
                        children: Some(Badge { variant: kind, children: Some(type_name), ..Badge::default() }),
                    }}
                    {TableCell {
                        class: None,
                        children: Some(html_sync! {
                            {ResultBadge(run.result)}
                            {reason.as_ref().map(|reason| html_sync! {
                                <small class="rv-reason">{CodeText(reason)}</small>
                            })}
                        }),
                    }}
                    {TableCell {
                        class: Some(if found.is_some() { "is-short" } else { "is-short is-empty" }),
                        children: Some(found.as_deref().unwrap_or("-")),
                    }}
                    {TableCell {
                        class: Some("is-number"),
                        children: Some(html_sync! { {PhoneLabel("Tokens")} {run.spent.tokens_text()} }),
                    }}
                    {TableCell {
                        class: Some("is-number"),
                        children: Some(html_sync! { {PhoneLabel("Cost")} {run_cost(run)} }),
                    }}
                    {TableCell {
                        class: Some("is-number"),
                        children: Some(html_sync! { {PhoneLabel("Time")} {time} }),
                    }}
                    {TableCell {
                        class: Some("is-number"),
                        children: Some(age(now - run.created_at)),
                    }}
                    {TableCell {
                        class: Some("is-action"),
                        children: Some(ButtonLink {
                            id: None,
                            href: &log_path(run.work()),
                            size: Some(ButtonSize::Sm),
                            color: Some(ButtonColor::Primary),
                            variant: Some(ButtonVariant::Outline),
                            aria_label: Some(&label),
                            children: "View log",
                        }),
                    }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// One run from its pull request down to each call.
pub(in crate::admin) struct LogDetail {
    pub run: Run,
    pub calls: Vec<Call>,
    pub scans: Option<Scans>,
    /// The call whose details are open.
    pub picked: Option<i64>,
}

impl<L: DataLoader> WebRenderSync<L> for LogDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            run,
            calls,
            scans,
            picked,
        } = self;
        let scans = scans.as_ref();
        let spent = &run.spent;
        let record = Record::of(spent);
        let subject = subject(&run);
        let reason = run.reason();
        let now = OffsetDateTime::now_utc();
        let picked = calls
            .iter()
            .find(|call| Some(call.id) == picked)
            .or_else(|| calls.iter().find(|call| call.problem.is_some()))
            .or_else(|| calls.first());
        let missing = unrecorded_cost(spent.cost_usd, calls.iter());
        html_sync! {
            {RunAssets}
            <a class="rv-back" href="/logs">"Back to logs"</a>
            <div class="pb-stack">
                <h1 class="pb-title rv-title">{heading(&run)} " " {ResultBadge(run.result)}</h1>
                <p class="pb-lead">{CodeText(&subject)}</p>
                {reason.as_ref().map(|reason| html_sync! {
                    <p class="pb-lead pb-reason">{CodeText(reason)}</p>
                })}
            </div>
            <div class="rv-facts">
                {if record != Record::Nothing {
                    html_sync! {
                        <span>"Tokens " <b>{spent.tokens_text()}</b></span>
                        <span>"Cost " <b>{dollars(spent.cost_usd)}</b></span>
                        <span>"Time " <b>{record.of_calls(|| words::took(spent.worked_ms))}</b></span>
                    }.render(cx)?;
                }}
                {found(&run).map(|found| html_sync! { <span>{found}</span> })}
                <span>{age(now - run.created_at)}</span>
                {if let Work::Review(id) = run.work() {
                    html_sync! { <a href={Tab::Overview.path(id)}>"View review"</a> }.render(cx)?;
                }}
            </div>
            {match (record, picked) {
                (Record::Calls, Some(picked)) => {
                    let path = log_path(run.work());
                    Trace { calls: &calls, scans, picked, path: &path, work: run.work() }.render(cx)?;
                }
                (Record::OnlyTotals, _) => html_sync! {
                    <p class="rv-empty pb-cut">"This ran before single calls were recorded, so only its totals are known."</p>
                }.render(cx)?,
                _ => html_sync! {
                    {ScanSteps(scans)}
                    <p class="rv-empty pb-cut">"No model was asked in this run."</p>
                }.render(cx)?,
            }}
            {missing.map(|text| html_sync! { <p class="rv-hint">{text}</p> })}
        }
        .render(cx)
    }
}

#[derive(Debug)]
pub(super) enum Step<'a> {
    /// What happened before the first call.
    Prepare,
    Group(String),
    Scan(Scanner, &'a Scan),
    Call(&'a Call),
}

/// A row of the timeline.
#[derive(Debug)]
pub(super) struct Entry<'a> {
    pub step: Step<'a>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub depth: u8,
    pub is_in_group: bool,
}

/// Orders the calls by time and puts those of one part or one step together. The scanners come first
/// in the attempt that they belong to.
fn entries<'a>(calls: &'a [Call], scans: Option<&'a Scans>, work: Work) -> Vec<Entry<'a>> {
    let all: Vec<_> = calls.iter().collect();
    let mut attempts: BTreeMap<i32, Vec<&Call>> = BTreeMap::new();
    for call in calls {
        attempts.entry(call.claim).or_default().push(call);
    }
    if let Some(scans) = scans {
        attempts.entry(scans.claim).or_default();
    }
    let count = attempts.len();
    let mut entries = Vec::new();
    for (at, (claim, calls)) in attempts.into_iter().enumerate() {
        let start = calls.iter().map(|call| call.offset_ms).min();
        let start = start.unwrap_or_default();
        let depth = u8::from(count > 1);
        let own_scans = scans.filter(|scans| scans.claim == claim);
        let scanned: Vec<_> = scan_steps(own_scans, depth).collect();
        if count > 1 {
            let title = format!("Attempt {} of {count}", at + 1);
            let mut attempt = group(title, &calls, 0, true);
            let ends = scanned.iter().map(|entry| entry.end_ms);
            attempt.end_ms = ends.fold(attempt.end_ms, i64::max);
            entries.push(attempt);
        }
        entries.extend(scanned);
        if start >= 1_000 {
            entries.push(Entry {
                step: Step::Prepare,
                start_ms: 0,
                end_ms: start,
                depth,
                is_in_group: false,
            });
        }
        // A part of a review is searched and then checked. A reading does all parts of one step
        // before the next step.
        let key = |call: &Call| {
            // A custom prompt looks at parts of its own.
            if call.prompt_id.is_some() || !has_parts(call, &all) {
                return None;
            }
            Some(match work {
                Work::Review(_) => (None, call.part),
                Work::Reading(_) => (Some(call.step.0), None),
            })
        };
        let mut done: Vec<(Option<CallStep>, Option<i32>)> = Vec::new();
        for call in &calls {
            let Some(key_here) = key(call) else {
                entries.push(single(call, depth));
                continue;
            };
            if done.contains(&key_here) {
                continue;
            }
            done.push(key_here);
            let same: Vec<_> = calls
                .iter()
                .filter(|other| key(other) == Some(key_here))
                .copied()
                .collect();
            let title = match key_here {
                (Some(step), _) => {
                    let parts: BTreeSet<_> = same.iter().map(|call| call.part).collect();
                    format!("{}, {} parts", steps::name(step), parts.len())
                }
                (None, part) => {
                    let shared = calls.iter().filter(|call| call.prompt_id.is_none());
                    let parts = shared.filter_map(|call| call.part).max();
                    let number = Option::unwrap_or_default;
                    format!("Part {} of {}", number(part), number(parts))
                }
            };
            entries.push(group(title, &same, depth, false));
            entries.extend(same.into_iter().map(|call| Entry {
                is_in_group: true,
                ..single(call, depth + 1)
            }));
        }
    }
    entries
}

fn end_ms(call: &Call) -> i64 {
    call.offset_ms.saturating_add(call.duration_ms)
}

fn single(call: &Call, depth: u8) -> Entry<'_> {
    Entry {
        step: Step::Call(call),
        start_ms: call.offset_ms,
        end_ms: end_ms(call),
        depth,
        is_in_group: false,
    }
}

fn group<'a>(title: String, calls: &[&Call], depth: u8, from_start: bool) -> Entry<'a> {
    let start = calls.iter().map(|call| call.offset_ms).min();
    let end = calls.iter().map(|call| end_ms(call)).max();
    Entry {
        step: Step::Group(title),
        start_ms: if from_start {
            0
        } else {
            start.unwrap_or_default()
        },
        end_ms: end.unwrap_or_default(),
        depth,
        is_in_group: false,
    }
}

struct Trace<'a> {
    calls: &'a [Call],
    scans: Option<&'a Scans>,
    picked: &'a Call,
    path: &'a str,
    work: Work,
}

impl<L: DataLoader> WebRenderSync<L> for Trace<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            calls,
            scans,
            picked,
            path,
            work,
        } = self;
        let all: Vec<_> = calls.iter().collect();
        let entries = entries(calls, scans, work);
        let total = entries.iter().map(|entry| entry.end_ms).max();
        let total = total.unwrap_or_default().max(1);
        html_sync! {
            <div class="rv-trace" id="trace" data-trace>
                <ol class="rv-steps-list pb-cut">
                    {for entry in &entries {
                        let is_picked = matches!(entry.step, Step::Call(call) if call.id == picked.id);
                        html_sync! {
                            <li data-depth={entry.depth}>
                                {EntryRow { entry, among: &all, total, is_picked, path, work }}
                                {is_picked.then(|| html_sync! {
                                    <div class="rv-step-details is-phone">{CallFacts { call: picked }}</div>
                                })}
                            </li>
                        }.render(cx)?;
                    }}
                </ol>
                <aside class="rv-box rv-step-details" aria-live="polite">
                    <h2>{call_name(picked, &all)}</h2>
                    {CallFacts { call: picked }}
                </aside>
            </div>
        }
        .render(cx)
    }
}

pub(super) struct EntryRow<'a> {
    entry: &'a Entry<'a>,
    /// All calls of the run.
    among: &'a [&'a Call],
    total: i64,
    is_picked: bool,
    path: &'a str,
    work: Work,
}

impl<'a> EntryRow<'a> {
    /// A row that is not among the calls of a run.
    pub fn alone(entry: &'a Entry<'a>, total: i64) -> Self {
        Self {
            entry,
            among: &[],
            total,
            is_picked: false,
            path: "",
            work: Work::Review(0),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for EntryRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            entry,
            among,
            total,
            is_picked,
            path,
            work,
        } = self;
        let percent = |ms: i64| ms as f64 * 100.0 / total as f64;
        let start = percent(entry.start_ms).min(99.0);
        let width = percent(entry.end_ms - entry.start_ms).clamp(1.0, 100.0 - start);
        let (title, about, tone) = match &entry.step {
            Step::Prepare => (
                "Prepare".to_owned(),
                Some("Before the first question to a model".to_owned()),
                "quiet",
            ),
            Step::Group(title) => (title.clone(), None, "line"),
            Step::Scan(scanner, scan) => (
                scanner.name().to_owned(),
                Some(scan.result()),
                if scan.state == ScanState::Failed {
                    "bad"
                } else {
                    "call"
                },
            ),
            Step::Call(call) => (
                match (work, call.part) {
                    // The row above already names the step.
                    (Work::Reading(_), Some(part)) if entry.is_in_group => format!("Part {part}"),
                    _ if call.prompt_id.is_some() => call_name(call, among),
                    _ => steps::name(call.step.0).to_owned(),
                },
                Some(if call.input_tokens == 0 && call.output_tokens == 0 {
                    format!("{} · tokens not reported", call_models(call))
                } else {
                    format!(
                        "{} · {} in · {} out",
                        call_models(call),
                        call_tokens(call, call.input_tokens),
                        call_tokens(call, call.output_tokens),
                    )
                }),
                if call.problem.is_some() {
                    "bad"
                } else {
                    "call"
                },
            ),
        };
        let turns = match entry.step {
            Step::Call(call) if call.turns > 1 => Some(count(call.turns.into(), "turn", "turns")),
            _ => None,
        };
        let (start, width) = (format!("{start:.2}%"), format!("{width:.2}%"));
        let content = html_sync! {
            <span class="rv-step-name">
                <b>
                    {title.as_str()}
                    {turns.as_ref().map(|_| " ")}
                    {turns.map(|turns| html_sync! { <em>{turns}</em> })}
                </b>
                {about.map(|about| html_sync! { <small>{about}</small> })}
            </span>
            <svg class="rv-track" aria-hidden="true" data-tone={tone}>
                <line x1="25%" x2="25%" y1="0" y2="100%"></line>
                <line x1="50%" x2="50%" y1="0" y2="100%"></line>
                <line x1="75%" x2="75%" y1="0" y2="100%"></line>
                <rect
                    x={start}
                    width={width}
                    y={if tone == "line" { "8" } else { "5" }}
                    height={if tone == "line" { "2" } else { "8" }}
                ></rect>
            </svg>
            <span class="rv-step-time">{words::took(entry.end_ms - entry.start_ms)}</span>
        };
        match entry.step {
            Step::Call(call) => {
                let id = format!("step-{}", call.id);
                let href = format!("{path}?step={}#{id}", call.id);
                html_sync! {
                    <a
                        class="rv-step"
                        id={id}
                        href={href}
                        aria-current={is_picked.then_some("true")}
                        data-pick
                    >
                        {content}
                    </a>
                }
                .render(cx)
            }
            Step::Prepare | Step::Group(_) | Step::Scan(..) => {
                html_sync! { <div class="rv-step">{content}</div> }.render(cx)
            }
        }
    }
}

/// Everything that is recorded about one call.
struct CallFacts<'a> {
    call: &'a Call,
}

impl<L: DataLoader> WebRenderSync<L> for CallFacts<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let call = self.call;
        let mut facts = Vec::new();
        if let Some(problem) = &call.problem {
            facts.push((
                "Problem",
                upper_first(words::problem(problem.0)).into_owned(),
            ));
        }
        if let Some(first) = &call.asked_again {
            facts.push((
                "Asked again",
                upper_first(words::problem(first.0)).into_owned(),
            ));
        }
        let shares = backed_up(call);
        if shares.is_empty() {
            facts.push(("Model", name(&call.model).into_owned()));
            facts.push(("Provider", name(provider_name(&call.gateway)).into_owned()));
        }
        if call.step.0 != CallStep::Custom {
            let version = if call.is_repo_prompt {
                "Only for this repository"
            } else {
                "Common"
            };
            facts.push(("Prompt", version.to_owned()));
        }
        facts.extend([
            ("Tokens in", call_tokens(call, call.input_tokens)),
            ("Tokens out", call_tokens(call, call.output_tokens)),
            (
                "Of that thinking",
                call.thinking_tokens.map_or_else(
                    || NOT_REPORTED.to_owned(),
                    |tokens| call_tokens(call, tokens),
                ),
            ),
            ("Cost", call_cost(call)),
            ("Started after", words::took(call.offset_ms)),
            ("Time", words::took(call.duration_ms)),
            ("Turns", call.turns.to_string()),
        ]);
        html_sync! {
            <dl class="rv-values">
                {for (label, value) in facts {
                    html_sync! { <div><dt>{label}</dt><dd>{value}</dd></div> }.render(cx)?;
                }}
                {for share in shares {
                    let model = name(&share.model);
                    let problem = share_problem(share);
                    html_sync! {
                        <div>
                            <dt>{share_provider(share)}</dt>
                            <dd>
                                {&*model} <br/> {share_text(share)}
                                {problem.map(|problem| html_sync! { <br/> {problem} })}
                            </dd>
                        </div>
                    }.render(cx)?;
                }}
            </dl>
        }
        .render(cx)
    }
}

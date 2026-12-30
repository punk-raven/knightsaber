//! The page of one review: its head, and all tabs but the changed files.

use std::collections::HashSet;

use knightsaber_engine::{Clarity, DropCause};
use knightsaber_ui::components::{Button, ButtonColor, ButtonType, ButtonVariant, Toaster};
use knightsaber_ui::parts::{CodeText, StatTile};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::answers::{Conversations, Decided};
use super::calls::{CallRow, CallSum, CallsTable, call_name};
use super::files::FilesTab;
use super::finding::{DroppedCard, FindingCard, MarkForm, MarkTarget, Shown, weight};
use super::list::{FilterSelect, ResultBadge, RunAssets};
use super::on_github::OnGitHub;
use super::scans::{ScanBox, ScanSteps};
use super::settings::PageAlert;
use super::tickets::TicketBox;
use super::words::{self, Record, number};
use super::{age, counted, dollars, main_button, upper_first};
use crate::queue::NewReview;
use crate::record::{StoredDrop, StoredList};
use crate::runs::{Call, Pause, ReviewPage, RunResult, Sibling, Weight};
use crate::summary::crossed;

/// More functions than this are only counted.
const MOST_UNCLEAR: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Tab {
    Overview,
    #[default]
    Findings,
    Files,
    Log,
    /// Not a tab, but only the marks, for a page that takes them over in place.
    Marks,
}

impl Tab {
    pub fn value(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Findings => "findings",
            Self::Files => "files",
            Self::Log => "log",
            Self::Marks => "marks",
        }
    }

    pub fn path(self, review: i64) -> String {
        match self {
            Self::Overview => format!("/reviews/{review}"),
            tab => format!("/reviews/{review}/{}", tab.value()),
        }
    }
}

/// One review with what its pages work out.
pub(in crate::admin) struct ReviewView {
    pub page: ReviewPage,
    /// All reviews of the pull request, the oldest first.
    siblings: Vec<Sibling>,
    pub(super) on_github: OnGitHub,
    /// What is new first, then by weight.
    pub(super) shown: Vec<Shown>,
    /// What people wrote about the findings, for the pages that show it.
    pub conversations: Conversations,
}

impl ReviewView {
    pub fn new(page: ReviewPage, siblings: Vec<Sibling>, on_github: OnGitHub) -> Self {
        let review = &page.review;
        let own_run = siblings.iter().position(|run| run.id == review.id);
        let earlier = &siblings[..own_run.unwrap_or(0)];
        let mut shown: Vec<_> = review.findings.iter().enumerate().collect();
        shown.sort_by_key(|(index, finding)| (finding.carried, weight(finding) as u8, *index));
        let shown = shown.into_iter().map(|(index, finding)| {
            let mut shown = Shown {
                index,
                weight: weight(finding),
                mark: finding.mark,
                target: review.is_finished.then_some(MarkTarget {
                    review: review.id,
                    claim: review.claim,
                    list: StoredList::Findings,
                    position: index,
                }),
                found_in: None,
            };
            if finding.carried {
                // Its mark counts where it was reported first.
                let first = earlier.iter().enumerate().rev().find_map(|(run, first)| {
                    let mut findings = first.findings.iter();
                    let position = findings.position(|other| {
                        !other.carried && other.fingerprint == finding.fingerprint
                    })?;
                    first.is_finished.then_some((run, first, position))
                });
                shown.found_in = first.map(|(run, ..)| run + 1);
                shown.mark = first.and_then(|(_, first, at)| first.findings[at].mark);
                shown.target = first.map(|(_, first, position)| MarkTarget {
                    review: first.id,
                    claim: first.claim,
                    list: StoredList::Findings,
                    position,
                });
            }
            shown
        });
        let shown = shown.collect();
        Self {
            page,
            siblings,
            on_github,
            shown,
            conversations: Conversations::default(),
        }
    }

    pub fn id(&self) -> i64 {
        self.page.review.id
    }

    /// What was reviewed, in the shape that asks for a review.
    pub fn subject(&self) -> NewReview {
        let ReviewPage { run, review, .. } = &self.page;
        NewReview {
            installation_id: review.installation_id,
            repo_id: review.repo_id,
            repo: run.repo.clone(),
            number: run.number.unwrap_or_default(),
            head_sha: review.head_sha.clone(),
            base_ref: review.base_ref.clone(),
        }
    }

    /// Whether a scanner that is on left something out.
    fn missed_something(&self) -> bool {
        let scans = self.page.review.scans.as_deref();
        scans.is_some_and(|scans| !scans.notes().is_empty())
    }

    /// Like `1 of 3`, for all findings on the page.
    pub(super) fn marked(&self) -> String {
        let marked = self.shown.iter().filter(|shown| shown.mark.is_some());
        format!("{} of {}", marked.count(), self.shown.len())
    }

    /// What became of the findings since the last review with a result, with its number.
    fn since(&self) -> Option<(usize, String)> {
        let review = &self.page.review;
        let own = self.siblings.iter().position(|run| run.id == review.id)?;
        if !self.siblings[own].is_done {
            return None;
        }
        let before = self.siblings[..own].iter().rposition(|run| run.is_done)?;
        let now: HashSet<_> = review.findings.iter().map(|f| &f.fingerprint).collect();
        let Json(earlier) = &self.siblings[before].findings;
        let gone = earlier.iter().filter(|f| !now.contains(&f.fingerprint));
        let new = review.findings.iter().filter(|f| !f.carried).count();
        let open = review.findings.len() - new;
        let text = format!("{new} new, {open} still open, {} gone", gone.count());
        Some((before + 1, text))
    }
}

/// What to tell after someone asked for a review or a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Asked {
    Queued,
    Same,
    /// Like [`Self::Same`], but that review did not get to everything.
    Partial,
    Closed,
    NoAnswer,
    NoAccess,
    ProofQueued,
}

impl Asked {
    /// What the list of reviews can tell. All others belong to a review.
    pub fn read(value: &str) -> Option<Self> {
        let told = [Self::Closed, Self::NoAnswer, Self::NoAccess];
        told.into_iter().find(|asked| asked.value() == value)
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Same => "same",
            Self::Partial => "partial",
            Self::Closed => "closed",
            Self::NoAnswer => "no_answer",
            Self::NoAccess => "no_access",
            Self::ProofQueued => "proof_queued",
        }
    }

    pub fn is_error(self) -> bool {
        !matches!(
            self,
            Self::Queued | Self::Same | Self::Partial | Self::ProofQueued
        )
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::Queued => "The new review is on its way.",
            Self::Same => {
                "The newest commit already has a review, so there is nothing new to look at. Push a commit to get another one."
            }
            Self::Partial => {
                "The newest commit already has a review, which did not get to everything. Push a commit to get another one. The next one also reads the files that this one left out."
            }
            Self::Closed => "This pull request is closed, so nothing was started.",
            Self::NoAnswer => {
                "GitHub did not answer, so nothing was started. Try again in a moment."
            }
            Self::NoAccess => {
                "knightsaber cannot read this pull request on GitHub, so nothing was started."
            }
            Self::ProofQueued => "The proof is on its way. Its result appears with the proofs.",
        }
    }
}

/// What the chosen tab shows.
pub(in crate::admin) enum Shows {
    Overview,
    /// All findings, or only those of one weight.
    Findings(Option<Weight>),
    Files(FilesTab),
    Log,
}

impl Shows {
    fn tab(&self) -> Tab {
        match self {
            Self::Overview => Tab::Overview,
            Self::Findings(_) => Tab::Findings,
            Self::Files(_) => Tab::Files,
            Self::Log => Tab::Log,
        }
    }
}

pub(in crate::admin) struct ReviewDetail {
    pub view: ReviewView,
    pub shows: Shows,
    /// Known once the changes are loaded.
    pub file_count: Option<usize>,
    pub asked: Option<Asked>,
}

impl<L: DataLoader> WebRenderSync<L> for ReviewDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            shows,
            file_count,
            asked,
        } = self;
        let tab = shows.tab();
        html_sync! {
            {RunAssets}
            {Head { view: &view, tab }}
            {if let Some(asked) = asked {
                PageAlert { text: asked.text(), is_error: asked.is_error() }.render(cx)?;
            }}
            {Tabs { view: &view, tab, file_count }}
            {match shows {
                Shows::Overview => Overview { view: &view }.render(cx)?,
                Shows::Findings(only) => Findings { view: &view, only }.render(cx)?,
                Shows::Files(files) => files.of(&view).render(cx)?,
                Shows::Log => Log { view: &view }.render(cx)?,
            }}
            {Toaster::new()}
        }
        .render(cx)
    }
}

struct Head<'a> {
    view: &'a ReviewView,
    tab: Tab,
}

impl<L: DataLoader> WebRenderSync<L> for Head<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { view, tab } = self;
        let ReviewPage { run, review, .. } = &view.page;
        let pull = run.number.unwrap_or_default();
        let title = run.title.as_deref().map(words::name);
        let title = title.unwrap_or_else(|| "Pull request".into());
        let repo = words::name(&run.repo);
        let base = words::name(&review.base_ref);
        let head = review.head_ref.as_deref().map(words::name);
        let author = run.author.as_deref().map(words::name);
        let sha: String = review.head_sha.chars().take(7).collect();
        let url = view.on_github.pull(&run.repo, pull);
        let now = OffsetDateTime::now_utc();
        let runs: Vec<_> = view
            .siblings
            .iter()
            .enumerate()
            .rev()
            .map(|(at, run)| {
                let label = format!("Run {}, {}", at + 1, age(now - run.created_at));
                (run.id.to_string(), label)
            })
            .collect();
        let options: Vec<_> = runs
            .iter()
            .map(|(value, label)| (value.as_str(), label.as_str()))
            .collect();
        let id = review.id.to_string();
        let again = format!("/reviews/{id}/again");
        let prove = format!("/reviews/{id}/prove");
        let waits = run.pause == Some(Pause::Waiting);
        let reason = run.reason();
        html_sync! {
            <header class="rv-head">
                <a class="rv-back" href="/reviews">"Back to reviews"</a>
                <div class="pb-head">
                    <h1 class="pb-title rv-title">
                        {CodeText(&title)} " " <em>"#" {pull}</em> " " {ResultBadge(run.result)}
                    </h1>
                    <div class="rv-acts">
                        <form method="get" action="/reviews/open" data-auto>
                            <input type="hidden" name="tab" value={tab.value()} />
                            {FilterSelect {
                                name: "review",
                                label: "Which review",
                                value: &id,
                                options: &options,
                            }}
                            {ApplyButton("Open")}
                        </form>
                        <form method="post" action={prove}>
                            {Button {
                                button_type: ButtonType::Submit,
                                color: Some(ButtonColor::Secondary),
                                variant: Some(ButtonVariant::Outline),
                                children: Some("Start a proof"),
                                ..Button::default()
                            }}
                        </form>
                        <form method="post" action={again}>
                            {main_button(if waits { "Start review" } else { "Review again" })}
                        </form>
                    </div>
                </div>
                <div class="rv-facts">
                    <span>{&*repo}</span>
                    <span>
                        {if let Some(head) = &head {
                            html_sync! { <code>{&**head}</code> " into " }.render(cx)?;
                        } else {
                            html_sync! { "Into " }.render(cx)?;
                        }}
                        <code>{&*base}</code>
                    </span>
                    <span>"Commit " <code>{sha}</code></span>
                    {author.as_ref().map(|author| html_sync! { <span>"By " <b>{&**author}</b></span> })}
                    <a href={url} rel="noreferrer">"Open on GitHub"</a>
                </div>
                {reason.as_ref().map(|reason| html_sync! {
                    <p class="pb-lead">{CodeText(reason)}</p>
                })}
            </header>
        }
        .render(cx)
    }
}

/// Sends a form whose choices apply at once with a script.
pub(super) struct ApplyButton<'a>(pub &'a str);

impl<L: DataLoader> WebRenderSync<L> for ApplyButton<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <button
                type="submit"
                class="rv-no-script"
                data-button
                data-color="secondary"
                data-variant="outline"
            >
                {self.0}
            </button>
        }
        .render(cx)
    }
}

struct Tabs<'a> {
    view: &'a ReviewView,
    tab: Tab,
    file_count: Option<usize>,
}

impl<L: DataLoader> WebRenderSync<L> for Tabs<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let id = self.view.id();
        let findings = Some(self.view.shown.len()).filter(|count| *count > 0);
        html_sync! {
            <nav class="rv-tabs" aria-label="Parts of this review">
                {for (tab, label, count) in [
                    (Tab::Overview, "Overview", None),
                    (Tab::Findings, "Findings", findings),
                    (Tab::Files, "Files changed", self.file_count),
                    (Tab::Log, "Model log", None),
                ] {
                    let current = (tab == self.tab).then_some("page");
                    let count = count.map(|count| count.to_string());
                    html_sync! {
                        <a href={tab.path(id)} aria-current={current}>
                            {label}
                            {count.as_ref().map(|_| " ")}
                            {count.map(|count| html_sync! { <i>{count}</i> })}
                        </a>
                    }.render(cx)?;
                }}
            </nav>
        }
        .render(cx)
    }
}

struct Overview<'a> {
    view: &'a ReviewView,
}

impl<L: DataLoader> WebRenderSync<L> for Overview<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let view = self.view;
        let ReviewPage { run, review, .. } = &view.page;
        html_sync! {
            <div class="rv-overview">
                <div class="rv-column">
                    {if let Some(Json(summary)) = &review.summary {
                        let overview = words::prose(&summary.overview);
                        html_sync! {
                            <section class="rv-box">
                                <h2>"What changes"</h2>
                                <p class="rv-text">{CodeText(&overview)}</p>
                            </section>
                            {(!summary.focus.is_empty()).then(|| html_sync! {
                                <section class="rv-box">
                                    <h2>"Look at this first"</h2>
                                    <ul>
                                        {for focus in &summary.focus {
                                            let focus = words::prose(focus);
                                            html_sync! { <li>{CodeText(&focus)}</li> }.render(cx)?;
                                        }}
                                    </ul>
                                </section>
                            })}
                            {(!summary.walkthrough.is_empty()).then(|| html_sync! {
                                <section class="rv-box">
                                    <h2>"File by file"</h2>
                                    <dl class="rv-files">
                                        {for group in &summary.walkthrough {
                                            let label = words::name(&group.label);
                                            let text = words::prose(&group.summary);
                                            html_sync! {
                                                <div>
                                                    <dt>
                                                        {if group.files.is_empty() {
                                                            html_sync! { <span>{CodeText(&label)}</span> }.render(cx)?;
                                                        }}
                                                        {for file in &group.files {
                                                            let file = words::name(file);
                                                            html_sync! { <span>{&*file}</span> }.render(cx)?;
                                                        }}
                                                    </dt>
                                                    <dd>{CodeText(&text)}</dd>
                                                </div>
                                            }.render(cx)?;
                                        }}
                                    </dl>
                                </section>
                            })}
                        }.render(cx)?;
                    } else {
                        let text = if run.result == RunResult::Running {
                            "The summary appears here when the review is done."
                        } else {
                            "This run has no summary."
                        };
                        html_sync! {
                            <section class="rv-box">
                                <h2>"What changes"</h2>
                                <p class="rv-text">{text}</p>
                            </section>
                        }.render(cx)?;
                    }}
                    {review.tickets.as_ref().map(|Json(check)| TicketBox { check, repo: &run.repo, on_github: &view.on_github })}
                    {(!review.notes.is_empty()).then(|| html_sync! {
                        <section class="rv-box">
                            <h2>"Good to know"</h2>
                            <ul>
                                {for note in &review.notes {
                                    let note = upper_first(note);
                                    let note = words::prose(&note);
                                    html_sync! { <li>{CodeText(&note)}</li> }.render(cx)?;
                                }}
                            </ul>
                        </section>
                    })}
                    {review.clarity.as_ref().map(|Json(clarity)| ClarityBox {
                        clarity,
                        on_github: &view.on_github,
                        repo: &run.repo,
                        commit: &review.head_sha,
                    })}
                    {(!review.memories.is_empty()).then(|| html_sync! {
                        <section class="rv-box">
                            <h2>"Earlier merged changes"</h2>
                            <p>"The search for bugs was told what these pull requests changed."</p>
                            <ul>
                                {for number in &review.memories {
                                    let page = format!("/agent-setup/knowledge/merged/{}/{number}?show=merged", review.repo_id);
                                    html_sync! {
                                        <li><a class="pb-link" href={page}>"Pull request #" {*number}</a></li>
                                    }.render(cx)?;
                                }}
                            </ul>
                        </section>
                    })}
                </div>
                <div class="rv-column">
                    <section class="rv-box">
                        <h2>"This review"</h2>
                        <dl class="rv-values">
                            {for (label, value) in facts(view) {
                                html_sync! {
                                    <div><dt>{label}</dt><dd>{value}</dd></div>
                                }.render(cx)?;
                            }}
                        </dl>
                    </section>
                    {ScanBox {
                        scans: review.scans.as_deref(),
                        is_running: run.result == RunResult::Running,
                    }}
                    {if let Some(text) = left_out(&view.page) {
                        let href = format!("{}#left-out", Tab::Findings.path(view.id()));
                        html_sync! {
                            <section class="rv-box">
                                <h2>"Left out"</h2>
                                <p class="rv-text">{text}</p>
                                <a class="rv-back" href={href}>
                                    "See them"
                                </a>
                            </section>
                        }.render(cx)?;
                    }}
                </div>
            </div>
        }
        .render(cx)
    }
}

/// What the summary on GitHub says in one line, with more of the functions.
struct ClarityBox<'a> {
    clarity: &'a Clarity,
    on_github: &'a OnGitHub,
    repo: &'a str,
    commit: &'a str,
}

/// A line of code with a link to it.
struct CodePlace<'a> {
    clarity: &'a ClarityBox<'a>,
    path: &'a str,
    line: usize,
}

impl<L: DataLoader> WebRenderSync<L> for CodePlace<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            clarity,
            path,
            line,
        } = self;
        let file = clarity.on_github.file(clarity.repo, clarity.commit, path);
        let url = format!("{file}#L{line}");
        let shown = format!("{}:{line}", words::name(path));
        html_sync! { <a href={&*url}><code class="pb-code">{&*shown}</code></a> }.render(cx)
    }
}

/// Ends a list of which only the first are shown.
fn and_more<T>(all: &[T]) -> Option<String> {
    match all.len().saturating_sub(MOST_UNCLEAR) {
        0 => None,
        // Nobody counted further.
        _ if all.len() >= Clarity::MAX => Some("And many more.".to_owned()),
        hidden => Some(format!("And {hidden} more.")),
    }
}

impl<L: DataLoader> WebRenderSync<L> for ClarityBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Clarity {
            harder,
            half_read,
            copies,
            switched_off,
            unused,
        } = self.clarity;
        if !harder.is_empty() {
            html_sync! {
                <section class="rv-box">
                    <h2>"Harder to follow"</h2>
                    <p>"These functions went over a limit with this change. It costs no points."</p>
                    <ul>
                        {for function in harder.iter().take(MOST_UNCLEAR) {
                            let name = words::name(&function.name);
                            let path = words::name(&function.path);
                            html_sync! {
                                <li>
                                    <code class="pb-code">{&*name}</code> " in "
                                    <code class="pb-code">{&*path}</code> ": " {crossed(function)}
                                </li>
                            }.render(cx)?;
                        }}
                        {and_more(harder).map(|text| html_sync! { <li>{text}</li> })}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        if !copies.is_empty() {
            html_sync! {
                <section class="rv-box">
                    <h2>"One more copy"</h2>
                    <p>"These new functions are built like at least two others. It costs no points."</p>
                    <ul>
                        {for own in copies.iter().take(MOST_UNCLEAR) {
                            let name = words::name(&own.name);
                            html_sync! {
                                <li>
                                    <code class="pb-code">{&*name}</code> " in "
                                    {CodePlace { clarity: &self, path: &own.path, line: own.line }}
                                    " is built like "
                                    {for (at, other) in own.others.iter().enumerate() {
                                        html_sync! {
                                            {if at > 0 { " and " } else { "" }}
                                            {CodePlace { clarity: &self, path: &other.path, line: other.line }}
                                        }.render(cx)?;
                                    }}
                                </li>
                            }.render(cx)?;
                        }}
                        {and_more(copies).map(|text| html_sync! { <li>{text}</li> })}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        if !switched_off.is_empty() {
            html_sync! {
                <section class="rv-box">
                    <h2>"Checks switched off"</h2>
                    <p>"This change adds marks that keep other tools quiet. It costs no points."</p>
                    <ul>
                        {for own in switched_off.iter().take(MOST_UNCLEAR) {
                            let mark = words::name(&own.mark);
                            html_sync! {
                                <li>
                                    <code class="pb-code">{&*mark}</code> " at "
                                    {CodePlace { clarity: &self, path: &own.path, line: own.line }}
                                </li>
                            }.render(cx)?;
                        }}
                        {and_more(switched_off).map(|text| html_sync! { <li>{text}</li> })}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        if !unused.is_empty() {
            html_sync! {
                <section class="rv-box">
                    <h2>"No other code uses this"</h2>
                    <p>"No other code in the repository names these functions and classes. It costs no points."</p>
                    <ul>
                        {for own in unused.iter().take(MOST_UNCLEAR) {
                            let name = words::name(&own.name);
                            html_sync! {
                                <li>
                                    <code class="pb-code">{&*name}</code> " at "
                                    {CodePlace { clarity: &self, path: &own.path, line: own.line }}
                                    {if own.was_used { " since this change" } else { "" }}
                                </li>
                            }.render(cx)?;
                        }}
                        {and_more(unused).map(|text| html_sync! { <li>{text}</li> })}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        if !half_read.is_empty() {
            html_sync! {
                <section class="rv-box">
                    <h2>"Not read fully"</h2>
                    <p>"These files have syntax errors, or syntax that knightsaber does not know. The models still reviewed them."</p>
                    <ul>
                        {for path in half_read.iter().take(MOST_UNCLEAR) {
                            let path = words::name(path);
                            html_sync! { <li><code class="pb-code">{&*path}</code></li> }.render(cx)?;
                        }}
                        {and_more(half_read).map(|text| html_sync! { <li>{text}</li> })}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        Ok(())
    }
}

fn facts(view: &ReviewView) -> Vec<(String, String)> {
    let run = &view.page.run;
    let spent = &run.spent;
    let record = Record::of(spent);
    let mut facts = Vec::new();
    if matches!(run.result, RunResult::Done | RunResult::Partial) {
        let findings = weights(run.must_fix, run.should_fix, run.minor);
        let findings: Vec<_> = findings
            .map(|(weight, count)| format!("{count} {}", words::weight(weight).to_lowercase()))
            .collect();
        let findings = if findings.is_empty() {
            let none = if run.still_open > 0 {
                "None new"
            } else {
                "None"
            };
            none.to_owned()
        } else {
            findings.join(", ")
        };
        facts.push(("Findings".to_owned(), findings));
        let all = run.must_fix + run.should_fix + run.minor;
        if all > 0 {
            facts.push(("Marked".to_owned(), format!("{} of {all}", run.marked)));
        }
    }
    if let Some((before, text)) = view.since() {
        facts.push((format!("Since run {before}"), text));
    }
    let time = || words::took(spent.worked_ms);
    facts.extend([
        ("Tokens".to_owned(), spent.tokens_text()),
        ("Of that thinking".to_owned(), spent.thinking_text()),
        ("Turns".to_owned(), record.of_calls(|| number(spent.turns))),
        ("Time".to_owned(), record.of_calls(time)),
        ("Cost".to_owned(), dollars(spent.cost_usd)),
    ]);
    let providers = view.page.review.providers.iter();
    let providers: Vec<_> = providers.map(|name| words::name(name)).collect();
    match providers.as_slice() {
        [] => {}
        [one] => facts.push(("Provider".to_owned(), one.clone().into_owned())),
        all => facts.push(("Providers".to_owned(), all.join(", "))),
    }
    facts
}

/// The weights that occur, the heaviest first.
pub(super) fn weights(
    must_fix: i64,
    should_fix: i64,
    minor: i64,
) -> impl Iterator<Item = (Weight, i64)> {
    [
        (Weight::MustFix, must_fix),
        (Weight::ShouldFix, should_fix),
        (Weight::Minor, minor),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
}

/// Says in one sentence per cause what was not reported.
fn left_out(page: &ReviewPage) -> Option<String> {
    let causes = [
        (DropCause::Verifier, "the second check could not confirm"),
        (DropCause::Repeat, "another finding already covers"),
        (DropCause::Answered, "somebody has already decided about"),
        (
            DropCause::TooSmall,
            "the comparison found too small to matter",
        ),
        (
            DropCause::OverLimit,
            "the limit of a review had no room for",
        ),
        (
            DropCause::Known,
            "an earlier review already told or left out",
        ),
        (
            DropCause::Late,
            "came up late, in code that did not change since the last review",
        ),
    ];
    let dropped = &page.review.dropped;
    let sentence = |matches: &dyn Fn(&StoredDrop) -> bool, why| {
        let dropped = dropped.iter().filter(|dropped| matches(dropped)).count();
        let problems = counted(dropped, "possible problem", "possible problems");
        (dropped > 0).then(|| format!("{problems} that {why}."))
    };
    let parts = causes.into_iter().filter_map(|(cause, why)| {
        let same =
            |of: &StoredDrop| !of.is_excused() && of.cause.unwrap_or(DropCause::Verifier) == cause;
        sentence(&same, why)
    });
    let why = "the secret check found in a test, in an example or beside an ignore comment";
    let excused = sentence(&StoredDrop::is_excused, why);
    let parts: Vec<_> = parts.chain(excused).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

struct Findings<'a> {
    view: &'a ReviewView,
    only: Option<Weight>,
}

impl<L: DataLoader> WebRenderSync<L> for Findings<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { view, only } = self;
        let path = Tab::Findings.path(view.id());
        let dropped = &view.page.review.dropped;
        let shown = view
            .shown
            .iter()
            .filter(|shown| only.is_none_or(|only| shown.weight == only));
        let shown: Vec<_> = shown.collect();
        let has = |weight| view.shown.iter().any(|shown| shown.weight == weight);
        html_sync! {
            {if view.shown.is_empty() {
                let text = match view.page.run.result {
                    RunResult::Running => "The findings appear here when the review is done.",
                    RunResult::Failed => "This run failed before it had a result.",
                    RunResult::Skipped => "Nothing was reviewed in this run.",
                    RunResult::Done | RunResult::Partial if view.missed_something() => {
                        "This review found no problems, but the security checks did not look at everything. The overview says what is missing."
                    }
                    RunResult::Done | RunResult::Partial => "This review found no problems.",
                };
                html_sync! { <p class="rv-empty pb-cut">{text}</p> }.render(cx)?;
            } else {
                html_sync! {
                    <div class="pb-head">
                        <nav class="rv-choice" aria-label="Severity">
                            {for choice in [None, Some(Weight::MustFix), Some(Weight::ShouldFix), Some(Weight::Minor)] {
                                if choice.is_some_and(|weight| !has(weight)) && choice != only {
                                    continue;
                                }
                                let href = choice.map_or_else(
                                    || path.clone(),
                                    |weight| format!("{path}?severity={}", super::list::weight_value(weight)),
                                );
                                html_sync! {
                                    <a href={href} aria-current={(choice == only).then_some("true")}>
                                        {choice.map_or("All", words::weight)}
                                    </a>
                                }.render(cx)?;
                            }}
                        </nav>
                        <span class="rv-hint">
                            <span id="marked" data-live>{view.marked()}</span> " marked"
                        </span>
                    </div>
                    {if shown.is_empty() {
                        html_sync! { <p class="rv-empty pb-cut">"No finding has this severity."</p> }.render(cx)?;
                    }}
                    <div class="rv-cards">
                        {for shown in &shown {
                            FindingCard { view, shown: **shown, tab: Tab::Findings }.render(cx)?;
                        }}
                    </div>
                }.render(cx)?;
            }}
            {only.is_none().then(|| Decided {
                conversations: &view.conversations,
                review: view.id(),
            })}
            {(!dropped.is_empty() && only.is_none()).then(|| html_sync! {
                <section class="pb-section" id="left-out" aria-labelledby="left-out-heading">
                    <h2 class="pb-heading" id="left-out-heading">"Left out"</h2>
                    <p class="pb-lead">
                        "Possible problems that were not reported, with the reason. A mark here tells you if that was right."
                    </p>
                    <div class="rv-cards">
                        {for (index, dropped) in dropped.iter().enumerate() {
                            DroppedCard { view, index, dropped }.render(cx)?;
                        }}
                    </div>
                </section>
            })}
        }
        .render(cx)
    }
}

/// All marks of a review and their counts, which a page takes over after a mark is saved.
pub(in crate::admin) struct Marks<'a> {
    pub view: &'a ReviewView,
}

impl<L: DataLoader> WebRenderSync<L> for Marks<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let review = &self.view.page.review;
        html_sync! {
            <!DOCTYPE html>
            <span id="marked" data-live>{self.view.marked()}</span>
            {for shown in &self.view.shown {
                let form = shown.target.map(|target| MarkForm {
                    review: review.id,
                    tab: Tab::Findings,
                    index: shown.index,
                    target,
                    mark: shown.mark,
                    title: "",
                });
                form.render(cx)?;
            }}
            {for (index, dropped) in review.dropped.iter().enumerate() {
                MarkForm::dropped(review, index, dropped.mark, "").render(cx)?;
            }}
        }
        .render(cx)
    }
}

struct Log<'a> {
    view: &'a ReviewView,
}

impl<L: DataLoader> WebRenderSync<L> for Log<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let page = &self.view.page;
        let spent = &page.run.spent;
        let record = Record::of(spent);
        let calls: Vec<&Call> = page.own_calls().collect();
        let attempts: HashSet<_> = calls.iter().map(|call| call.claim).collect();
        let mut attempts: Vec<_> = attempts.into_iter().collect();
        attempts.sort_unstable();
        let tokens = spent.tokens_text();
        let thinking = spent.thinking_text();
        let turns = record.of_calls(|| number(spent.turns));
        let cost = dollars(spent.cost_usd);
        let tile = |label, value| StatTile {
            label,
            value,
            ..StatTile::default()
        };
        let rows = calls.iter().map(|call| {
            let mut name = call_name(call, &calls);
            if attempts.len() > 1 {
                let attempt = attempts.iter().position(|claim| *claim == call.claim);
                name = format!("Attempt {}: {name}", attempt.unwrap_or_default() + 1);
            }
            CallRow {
                call,
                name,
                shared_by: None,
            }
        });
        let rows = rows.collect();
        html_sync! {
            <dl class="pb-stats">
                {tile("Tokens", &tokens)}
                {tile("Thinking", &thinking)}
                {tile("Turns", &turns)}
                {tile("Cost", &cost)}
            </dl>
            {ScanSteps(page.review.scans.as_deref())}
            {match record {
                Record::Calls => html_sync! {
                    <div class="rv-log pb-cut">{CallsTable { rows, sum: Some(total(page)) }}</div>
                    {unrecorded_cost(spent.cost_usd, page.own_calls())
                        .map(|text| html_sync! { <p class="rv-hint">{text}</p> })}
                    <p class="rv-hint">
                        "Read, Thinking and Answer are tokens. A turn is one question to the model and its answer. The log never holds code or prompt text."
                    </p>
                }.render(cx)?,
                Record::OnlyTotals => html_sync! {
                    <p class="rv-empty pb-cut">{words::ONLY_TOTALS}</p>
                }.render(cx)?,
                Record::Nothing => html_sync! {
                    <p class="rv-empty pb-cut">"No model was asked in this run."</p>
                }.render(cx)?,
            }}
        }
        .render(cx)
    }
}

fn total(page: &ReviewPage) -> CallSum {
    let spent = &page.run.spent;
    let answer = match (spent.output_tokens, spent.thinking_tokens) {
        (Some(output), Some(thinking)) if !spent.hides_thinking => number(output - thinking),
        (Some(output), _) => format!("{} with thinking", number(output)),
        (None, _) => words::NOT_REPORTED.to_owned(),
    };
    CallSum {
        title: "Total",
        read: words::known(spent.input_tokens),
        thinking: spent.thinking_text(),
        answer,
        turns: number(spent.turns),
        // Calls run side by side, so this is less than their sum.
        time: words::took(spent.worked_ms),
        cost: words::small_dollars(spent.cost_usd),
    }
}

/// A call that was interrupted leaves no record, but may have to be paid.
pub(super) fn unrecorded_cost<'a>(
    total: f64,
    calls: impl Iterator<Item = &'a Call>,
) -> Option<String> {
    let missing = total - calls.map(|call| call.cost_usd).sum::<f64>();
    (missing >= 0.0005).then(|| {
        format!(
            "The cost includes about {} for calls that were interrupted and left no record.",
            words::small_dollars(missing)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_was_cut_does_not_claim_a_number() {
        let end = |count: usize| and_more(&vec![(); count]);
        assert_eq!(end(MOST_UNCLEAR), None);
        assert_eq!(end(MOST_UNCLEAR + 2).as_deref(), Some("And 2 more."));
        assert_eq!(end(Clarity::MAX).as_deref(), Some("And many more."));
    }
}

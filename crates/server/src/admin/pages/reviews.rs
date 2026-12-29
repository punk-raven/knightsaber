//! The list of reviews.

use knightsaber_ui::components::{ButtonColor, ButtonSize, ButtonVariant, TableCell, TableRow};
use knightsaber_ui::parts::{
    ButtonLink, CodeText, Column, EmptyState, Fold, FoldLook, FramedTable, FullRow, PhoneLabel,
    TextField,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use time::OffsetDateTime;

use super::list::{
    DAYS, FilterSelect, ListQuery, Pager, RESULTS, ResultBadge, RunAssets, WEIGHTS, WeightTag,
};
use super::logs::run_cost;
use super::review::{ApplyButton, Asked, Tab, weights};
use super::settings::PageAlert;
use super::words::{self, Record, name};
use super::{age, main_button};
use crate::calls::Work;
use crate::queue::MarkTotal;
use crate::repos::KnownRepo;
use crate::runs::{RepoRuns, Run, RunResult};

const PATH: &str = "/reviews";
const MARKS_PATH: &str = "/reviews/marks";
const MARKS_TITLE: &str = "Marks for each finder model and security check";

/// What the database holds for the page.
pub(in crate::admin) struct ReviewsPage {
    pub query: ListQuery,
    pub reviews: Vec<Run>,
    pub has_older: bool,
    /// The repositories with a review in the chosen time.
    pub repos: Vec<RepoRuns>,
    pub authors: Vec<String>,
    /// False on a server that has not reviewed anything yet.
    pub has_any: bool,
    /// Where a review can be started.
    pub known: Vec<KnownRepo>,
    /// Why none was started.
    pub asked: Option<Asked>,
    pub has_no_address: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ReviewsPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            query,
            reviews,
            has_older,
            repos,
            authors,
            has_any,
            known,
            asked,
            has_no_address,
        } = self;
        let older = reviews.last().filter(|_| has_older);
        let older = older.map(|last| query.link(PATH, Some(last.position())));
        html_sync! {
            {RunAssets}
            <div class="pb-stack">
                <h1 class="pb-title">"Reviews"</h1>
                <p class="pb-lead">"Every pull request knightsaber has looked at."</p>
            </div>
            {asked.map(|asked| PageAlert { text: asked.text(), is_error: asked.is_error() })}
            {(!known.is_empty()).then(|| StartReview { known: &known })}
            {if has_any {
                html_sync! {
                    {RepoSwitch { query: &query, repos: &repos }}
                    {Filters { query: &query, authors: &authors }}
                    <div id="runs" class="rv-column" data-swap>
                        {if reviews.is_empty() {
                            html_sync! { <p class="rv-empty pb-cut">"No review matches these filters."</p> }
                                .render(cx)?;
                        } else {
                            ReviewTable { reviews: &reviews }.render(cx)?;
                        }}
                        {Pager {
                            what: "reviews",
                            newest: query.after.map(|_| query.link(PATH, None)),
                            older,
                        }}
                    </div>
                    {MarksFold}
                }.render(cx)?;
            } else {
                NoReviews { has_no_address }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

/// Stands where the reviews will be.
pub(super) struct NoReviews {
    pub has_no_address: bool,
}

impl<L: DataLoader> WebRenderSync<L> for NoReviews {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        EmptyState {
            title: "No reviews yet",
            description: if self.has_no_address {
                "They appear here up to an hour after a pull request is opened."
            } else {
                "They appear here when a pull request is opened."
            },
        }
        .render(cx)
    }
}

/// Asks for a review of a pull request that may not be in the list yet.
struct StartReview<'a> {
    known: &'a [KnownRepo],
}

impl<L: DataLoader> WebRenderSync<L> for StartReview<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let repos: Vec<_> = self
            .known
            .iter()
            .map(|repo| (repo.repo_id.to_string(), name(&repo.repo)))
            .collect();
        let options: Vec<_> = repos
            .iter()
            .map(|(value, label)| (value.as_str(), &**label))
            .collect();
        html_sync! {
            <form class="rv-start pb-cut" method="post" action="/reviews/start" aria-label="Start a review">
                <b>"Review a pull request"</b>
                {FilterSelect {
                    name: "repo",
                    label: "Repository",
                    value: options.first().map_or("", |(value, _)| value),
                    options: &options,
                }}
                {TextField {
                    name: Some("number"),
                    placeholder: Some("#number"),
                    aria_label: Some("Number of the pull request"),
                    max_length: Some(12),
                    required: true,
                    ..TextField::default()
                }}
                {main_button("Start review")}
            </form>
        }
        .render(cx)
    }
}

struct RepoSwitch<'a> {
    query: &'a ListQuery,
    repos: &'a [RepoRuns],
}

impl<L: DataLoader> WebRenderSync<L> for RepoSwitch<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { query, repos } = self;
        let picked = &query.filter.repo_ids;
        let all: i64 = repos.iter().map(|repo| repo.runs).sum();
        html_sync! {
            <nav
                class="rv-repos"
                id="repos"
                aria-label="Repositories, pick one or more"
                data-swap
            >
                <a
                    class="pb-cut"
                    href={query.without_repos().link(PATH, None)}
                    aria-current={picked.is_empty().then_some("true")}
                >
                    "All repositories " <i>{all}</i>
                </a>
                {for repo in repos {
                    let is_picked = picked.contains(&repo.repo_id);
                    let href = query.with_repo_toggled(repo.repo_id).link(PATH, None);
                    let shown = name(&repo.repo);
                    html_sync! {
                        <a class="pb-cut" href={href} aria-current={is_picked.then_some("true")}>
                            {&*shown} " " <i>{repo.runs}</i>
                        </a>
                    }.render(cx)?;
                }}
            </nav>
        }
        .render(cx)
    }
}

struct Filters<'a> {
    query: &'a ListQuery,
    authors: &'a [String],
}

impl<L: DataLoader> WebRenderSync<L> for Filters<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { query, authors } = self;
        let filter = &query.filter;
        let author = filter.author.as_deref().unwrap_or_default();
        let mut options = vec![("", "All authors")];
        options.extend(
            authors
                .iter()
                .map(|author| (author.as_str(), author.as_str())),
        );
        if !options.iter().any(|(value, _)| *value == author) {
            options.push((author, author));
        }
        html_sync! {
            <form class="rv-filters" method="get" action={PATH} role="search" data-filters>
                {for repo in &filter.repo_ids {
                    html_sync! { <input type="hidden" name="repo" value={*repo} /> }.render(cx)?;
                }}
                {TextField {
                    name: Some("q"),
                    value: Some(&filter.search),
                    placeholder: Some("Search title or #number"),
                    aria_label: Some("Search reviews"),
                    max_length: Some(200),
                    ..TextField::default()
                }}
                {FilterSelect { name: "result", label: "Result", value: query.result(), options: RESULTS }}
                {FilterSelect { name: "severity", label: "Severity", value: query.weight(), options: WEIGHTS }}
                {FilterSelect { name: "author", label: "Author", value: author, options: &options }}
                {FilterSelect { name: "days", label: "Time", value: query.days(), options: DAYS }}
                {ApplyButton("Show")}
            </form>
        }
        .render(cx)
    }
}

/// Reviews as rows of a table, each with a link to its page. The page around it needs
/// [`RunAssets`] once.
pub(in crate::admin) struct ReviewTable<'a> {
    pub reviews: &'a [Run],
}

impl<L: DataLoader> WebRenderSync<L> for ReviewTable<'_> {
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
                        column("Pull request"),
                        column("Result"),
                        column("Findings"),
                        column("Marked"),
                        end("Cost"),
                        end("Time"),
                        end("When"),
                        column(""),
                    ],
                    rows: Rows(self.reviews),
                }}
            </div>
        }
        .render(cx)
    }
}

struct Rows<'a>(&'a [Run]);

impl<L: DataLoader> WebRenderSync<L> for Rows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let now = OffsetDateTime::now_utc();
        for run in self.0 {
            ReviewRow { run, now }.render(cx)?;
        }
        Ok(())
    }
}

struct ReviewRow<'a> {
    run: &'a Run,
    now: OffsetDateTime,
}

impl<L: DataLoader> WebRenderSync<L> for ReviewRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { run, now } = self;
        let (Work::Review(id), number) = (run.work(), run.number.unwrap_or_default()) else {
            return Ok(());
        };
        let title = run.title.as_deref();
        let title = title.filter(|title| !title.trim().is_empty());
        let title = title.map_or_else(|| format!("Pull request {number}").into(), name);
        let repo = name(&run.repo);
        let author = run.author.as_deref().map(name);
        let all = run.must_fix + run.should_fix + run.minor;
        let has_result = matches!(run.result, RunResult::Done | RunResult::Partial);
        let has_marks = has_result && all > 0;
        let time = Record::of(&run.spent).of_calls(|| words::took(run.spent.worked_ms));
        let label = format!("View review of {repo} #{number}");
        // The page of a review that is not done has no findings to show next to the changes.
        let tab = if has_result {
            Tab::Files
        } else {
            Tab::Overview
        };
        let path = tab.path(id);
        html_sync! {
            {TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! {
                            <b>{CodeText(&title)}</b>
                            <small>
                                {&*repo} " " <span class="rv-number">"#" {number}</span>
                                {author.as_ref().map(|author| html_sync! { " by " {&**author} })}
                            </small>
                        }),
                        ..TableCell::default()
                    }}
                    {TableCell { class: Some("is-short"), children: Some(ResultBadge(run.result)) }}
                    {TableCell {
                        class: None,
                        children: Some(FindingCounts { run }),
                    }}
                    {TableCell {
                        class: Some("is-short is-marked"),
                        children: Some(if has_marks {
                            format!("{} of {all}", run.marked)
                        } else {
                            "-".to_owned()
                        }),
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
                        children: (run.result != RunResult::Running).then(|| ButtonLink {
                            id: None,
                            href: &path,
                            size: Some(ButtonSize::Sm),
                            color: Some(ButtonColor::Primary),
                            variant: Some(ButtonVariant::Outline),
                            aria_label: Some(&label),
                            children: "View review",
                        }),
                    }}
                }),
            }}
        }
        .render(cx)
    }
}

struct FindingCounts<'a> {
    run: &'a Run,
}

impl<L: DataLoader> WebRenderSync<L> for FindingCounts<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let run = self.run;
        if !matches!(run.result, RunResult::Done | RunResult::Partial) {
            let reason = run.reason();
            let reason = reason.as_deref().unwrap_or("Not ready yet");
            return html_sync! { <span class="rv-reason">{CodeText(reason)}</span> }.render(cx);
        }
        let mut weights = weights(run.must_fix, run.should_fix, run.minor).peekable();
        if weights.peek().is_none() && run.still_open == 0 {
            return "No findings".render(cx);
        }
        html_sync! {
            <span class="rv-tags">
                {for (weight, count) in weights {
                    let text = format!("{count} {}", words::weight(weight).to_lowercase());
                    WeightTag { weight, text: &text }.render(cx)?;
                }}
                {(run.still_open > 0).then(|| html_sync! {
                    <span class="rv-reason">{still_open(run.still_open)}</span>
                })}
            </span>
        }
        .render(cx)
    }
}

/// Counts the findings of earlier reviews that nobody has repaired yet.
pub(super) fn still_open(findings: i64) -> String {
    format!("{findings} still open")
}

/// Counting the marks reads every stored review, so a script loads them when the box is opened.
struct MarksFold;

impl<L: DataLoader> WebRenderSync<L> for MarksFold {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Fold {
            id: Some("marks"),
            look: FoldLook::Box,
            title: MARKS_TITLE,
            children: html_sync! {
                {MarksLead}
                <div id="mark-totals">
                    <a class="pb-link" href={MARKS_PATH}>"Show the marks"</a>
                </div>
            },
        }
        .render(cx)
    }
}

struct MarksLead;

impl<L: DataLoader> WebRenderSync<L> for MarksLead {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <p class="pb-lead">
                "What you think of the findings. Marks stay on this server and are deleted with their review."
            </p>
        }
        .render(cx)
    }
}

/// What people thought of the findings of each model.
pub(in crate::admin) struct MarksPage {
    pub totals: Vec<MarkTotal>,
}

impl<L: DataLoader> WebRenderSync<L> for MarksPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let text = |label| Column {
            label,
            at_end: false,
        };
        let number = |label| Column {
            label,
            at_end: true,
        };
        html_sync! {
            {RunAssets}
            <a class="rv-back" href={PATH}>"Back to reviews"</a>
            <div class="pb-stack">
                <h1 class="pb-title">{MARKS_TITLE}</h1>
                {MarksLead}
            </div>
            <div id="mark-totals">
                {FramedTable {
                    columns: &[
                        text("Found by"),
                        text("Findings"),
                        number("Useful"),
                        number("Trivial"),
                        number("Wrong"),
                        number("Not marked"),
                    ],
                    rows: TotalRows { totals: &self.totals },
                }}
            </div>
        }
        .render(cx)
    }
}

struct TotalRows<'a> {
    totals: &'a [MarkTotal],
}

impl<L: DataLoader> WebRenderSync<L> for TotalRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.totals.is_empty() {
            return FullRow {
                columns: 6,
                children: "Nothing to mark yet.",
            }
            .render(cx);
        }
        for total in self.totals {
            let place = match total.place {
                1 => "Comments",
                2 => "Minor",
                _ => "Left out",
            };
            let counts = [
                ("Useful", total.useful),
                ("Trivial", total.trivial),
                ("Wrong", total.wrong),
                ("Not marked", total.unmarked),
            ];
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! { <b>{finder_label(&total.finder)}</b> }),
                        ..TableCell::default()
                    }}
                    {TableCell { class: Some("is-wide"), children: Some(place) }}
                    {for (label, count) in counts {
                        TableCell {
                            class: Some("is-number"),
                            children: Some(html_sync! {
                                {PhoneLabel(label)}
                                <span data-count={label}>{count}</span>
                            }),
                        }.render(cx)?;
                    }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// Reviews from before the model was recorded have none.
fn finder_label(models: &str) -> &str {
    if models.is_empty() { "Unknown" } else { models }
}

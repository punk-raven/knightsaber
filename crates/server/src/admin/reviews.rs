//! The pages of reviews: the list, and everything about one of them.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use knightsaber_engine::Fingerprint;
use knightsaber_github::{GitHubError, PullRequestInfo};
use knightsaber_llm::{CallStep, Usage};
use proa::{WebContext, WebRenderSync};
use serde::Deserialize;

use super::pages::answers::Conversations;
use super::pages::files::{FilesTab, Layout, LinesFragment, MAX_GAP, PartFragment};
use super::pages::list::{ListQuery, weight};
use super::pages::review::{Asked, Marks, ReviewDetail, ReviewView, Shows, Tab};
use super::pages::reviews::{MarksPage, ReviewsPage};
use super::pages::{Nav, Page};
use super::{Admin, PageError};
use crate::answers::{Decisions, Trial, reopen};
use crate::diffs::{Diff, DiffState, Gap};
use crate::queue::{NewReview, PullId};
use crate::record::{Mark, StoredList};
use crate::runs::{RunFilter, RunKind};
use crate::settings::{Mode, Settings};

const PER_PAGE: usize = 50;
/// GitHub mostly answers within this. The page then comes with the changes at once.
const FIRST_WAIT: Duration = Duration::from_secs(2);
/// For a request that a script makes while the reader goes on reading.
const PATIENT_WAIT: Duration = Duration::from_secs(20);
/// Loads the page again after this many seconds while GitHub has not answered.
const RETRY_SECONDS: u8 = 2;

/// About what one answer reads and writes.
const USUAL: Usage = Usage {
    input_tokens: 6_000,
    cached_tokens: 0,
    cache_write_tokens: 0,
    output_tokens: 1_500,
    thinking_tokens: None,
    cost_usd: 0.0,
    unpriced_calls: 0,
};

pub(super) type Pairs = Query<Vec<(String, String)>>;

/// Cuts a list that was asked for with one more row than a page has.
pub(super) fn cut<T>(rows: &mut Vec<T>) -> bool {
    let has_older = rows.len() > PER_PAGE;
    rows.truncate(PER_PAGE);
    has_older
}

pub(super) const LIMIT: i64 = PER_PAGE as i64 + 1;

pub(super) async fn show_list(
    State(admin): State<Admin>,
    Query(pairs): Pairs,
) -> Result<Response, PageError> {
    let asked = pairs.iter().find(|(key, _)| key == "asked");
    let asked = asked.and_then(|(_, value)| Asked::read(value));
    let mut query = ListQuery::read(pairs);
    query.filter.kind = Some(RunKind::Review);
    let time = RunFilter {
        kind: query.filter.kind,
        days: query.filter.days,
        ..RunFilter::default()
    };
    let mut reviews = admin.runs.list(&query.filter, query.after, LIMIT).await?;
    let has_older = cut(&mut reviews);
    let mut repos = admin.runs.repos(&time).await?;
    let all = RunFilter {
        kind: query.filter.kind,
        ..RunFilter::default()
    };
    let known: HashSet<_> = repos.iter().map(|repo| repo.repo_id).collect();
    let is_missing = |id: &i64| !known.contains(id);
    let mut has_any = !repos.is_empty();
    // A chosen repository stays on the page, also when nothing happened there lately.
    if !has_any || query.filter.repo_ids.iter().any(is_missing) {
        let stored = admin.runs.repos(&all).await?;
        has_any = !stored.is_empty();
        for mut repo in stored {
            if query.filter.repo_ids.contains(&repo.repo_id) && is_missing(&repo.repo_id) {
                repo.runs = 0;
                repos.push(repo);
            }
        }
    }
    let settings = admin.settings.load().await?;
    Page {
        nav: Nav::Reviews,
        refresh_seconds: None,
        starts: admin.starts(&settings).await?,
        content: ReviewsPage {
            reviews,
            has_older,
            repos,
            authors: admin.runs.authors(&time).await?,
            has_any,
            known: admin.knowledge.repos().await?,
            asked,
            has_no_address: admin.github.has_no_address(),
            query,
        },
    }
    .respond()
}

/// Counts the marks of all reviews.
pub(super) async fn show_mark_totals(State(admin): State<Admin>) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    Page {
        nav: Nav::Reviews,
        refresh_seconds: None,
        starts: admin.starts(&settings).await?,
        content: MarksPage {
            totals: admin.queue.mark_totals().await?,
        },
    }
    .respond()
}

fn not_found() -> Response {
    let text = "This review does not exist, or it was deleted because of its age.";
    (StatusCode::NOT_FOUND, text).into_response()
}

fn fragment(content: impl WebRenderSync) -> Result<Response, PageError> {
    let mut cx = WebContext::new();
    content.render(&mut cx)?;
    Ok(Html(cx.into_output().into_string()).into_response())
}

impl Admin {
    async fn review(&self, id: i64) -> sqlx::Result<Option<ReviewView>> {
        let Some(page) = self.runs.review(id).await? else {
            return Ok(None);
        };
        let siblings = self.runs.siblings(id).await?;
        Ok(Some(ReviewView::new(page, siblings, self.on_github())))
    }

    /// Shows one tab. The changes begin to load with the first one, so that they are often there
    /// before someone asks for them. Only the tab that shows them waits.
    async fn review_page(
        &self,
        id: i64,
        asked: Option<Asked>,
        shows: impl AsyncFnOnce(&ReviewView) -> Shows,
    ) -> Result<Response, PageError> {
        let Some(mut view) = self.review(id).await? else {
            return Ok(not_found());
        };
        let settings = self.settings.load().await?;
        view.conversations = self.conversations(&view, &settings).await?;
        let state = self.diffs.open(id, &view.subject());
        let shows = shows(&view).await;
        let state = match &shows {
            Shows::Files(files) => files.state.clone(),
            _ => state,
        };
        let is_loading =
            matches!(&shows, Shows::Files(files) if matches!(files.state, DiffState::Loading));
        Page {
            nav: Nav::Reviews,
            refresh_seconds: is_loading.then_some(RETRY_SECONDS),
            starts: self.starts(&settings).await?,
            content: ReviewDetail {
                file_count: match &state {
                    DiffState::Ready(diff) => Some(diff.files.len()),
                    DiffState::Loading | DiffState::Missing(_) => None,
                },
                view,
                shows,
                asked,
            },
        }
        .respond()
    }

    async fn conversations(
        &self,
        view: &ReviewView,
        settings: &Settings,
    ) -> Result<Conversations, PageError> {
        let pull = pull_of(&view.subject());
        let gateways = settings.gateways(CallStep::AnswerComment, &self.providers.list().await?);
        let price = gateways
            .ok()
            .and_then(|usable| usable.into_iter().next()?.price);
        Ok(Conversations {
            answers: self.answers.of_pull(pull).await?,
            decisions: Decisions::load(self.answers.pool(), pull).await?,
            can_try: settings.is_on(CallStep::AnswerComment) && view.page.review.is_finished,
            usual_usd: price.map(|price| price.cost_of(&USUAL)),
        })
    }

    /// Waits for the changes of a review for something that needs them.
    async fn changes(&self, id: i64) -> Result<Option<(ReviewView, Arc<Diff>)>, PageError> {
        let Some(view) = self.review(id).await? else {
            return Ok(None);
        };
        let state = self.diffs.wait(id, &view.subject(), PATIENT_WAIT).await;
        Ok(match state {
            DiffState::Ready(diff) => Some((view, diff)),
            DiffState::Loading | DiffState::Missing(_) => None,
        })
    }
}

#[derive(Deserialize)]
pub(super) struct OverviewQuery {
    asked: Option<Asked>,
}

pub(super) async fn show_overview(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(OverviewQuery { asked }): Query<OverviewQuery>,
) -> Result<Response, PageError> {
    let shows = async |_: &ReviewView| Shows::Overview;
    admin.review_page(id, asked, shows).await
}

#[derive(Deserialize)]
pub(super) struct FindingsQuery {
    #[serde(default)]
    severity: String,
}

pub(super) async fn show_findings(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(FindingsQuery { severity }): Query<FindingsQuery>,
) -> Result<Response, PageError> {
    let shows = async |_: &ReviewView| Shows::Findings(weight(&severity));
    admin.review_page(id, None, shows).await
}

#[derive(Deserialize)]
pub(super) struct FilesQuery {
    #[serde(default)]
    layout: Layout,
    #[serde(default)]
    file: usize,
    #[serde(default)]
    part: usize,
}

pub(super) async fn show_files(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(FilesQuery { layout, file, part }): Query<FilesQuery>,
) -> Result<Response, PageError> {
    let shows = async |view: &ReviewView| {
        Shows::Files(FilesTab {
            state: admin.diffs.wait(id, &view.subject(), FIRST_WAIT).await,
            layout,
            start: (file, part),
        })
    };
    admin.review_page(id, None, shows).await
}

pub(super) async fn show_log(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    admin
        .review_page(id, None, async |_: &ReviewView| Shows::Log)
        .await
}

/// Answers with the marks alone, for a page that takes them over in place.
pub(super) async fn show_marks(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    match admin.review(id).await? {
        Some(view) => fragment(Marks { view: &view }),
        None => Ok(not_found()),
    }
}

#[derive(Deserialize)]
pub(super) struct PartQuery {
    #[serde(default)]
    layout: Layout,
}

fn no_changes() -> Response {
    let text = "The changes are not there at the moment.";
    (StatusCode::SERVICE_UNAVAILABLE, text).into_response()
}

pub(super) async fn show_part(
    State(admin): State<Admin>,
    Path((id, file, part)): Path<(i64, usize, usize)>,
    Query(PartQuery { layout }): Query<PartQuery>,
) -> Result<Response, PageError> {
    let Some((view, diff)) = admin.changes(id).await? else {
        return Ok(no_changes());
    };
    fragment(PartFragment {
        view,
        diff,
        layout,
        file,
        // More would overflow below.
        part: part.min(1_000_000),
    })
}

#[derive(Deserialize)]
pub(super) struct LinesQuery {
    #[serde(default)]
    layout: Layout,
    old: u32,
    new: u32,
    length: u32,
}

pub(super) async fn show_lines(
    State(admin): State<Admin>,
    Path((id, file)): Path<(i64, usize)>,
    Query(query): Query<LinesQuery>,
) -> Result<Response, PageError> {
    let Some((view, diff)) = admin.changes(id).await? else {
        return Ok(no_changes());
    };
    let text = match diff.files.get(file) {
        Some(file) => admin.diffs.text(id, &view.subject(), file).await,
        None => None,
    };
    fragment(LinesFragment {
        view,
        diff,
        layout: query.layout,
        file,
        gap: Gap {
            old_start: query.old,
            new_start: query.new,
            length: query.length.clamp(1, u32::MAX - MAX_GAP),
        },
        text,
    })
}

#[derive(Deserialize)]
pub(super) struct OpenQuery {
    review: i64,
    #[serde(default)]
    tab: Tab,
}

/// Leads from the choice of a run to its page.
pub(super) async fn open(Query(OpenQuery { review, tab }): Query<OpenQuery>) -> Redirect {
    Redirect::to(&tab.path(review))
}

/// Asks for a review of the newest commit.
pub(super) async fn again(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    let Some(view) = admin.review(id).await? else {
        return Ok(not_found());
    };
    let (new, asked) = admin.start_review(view.subject()).await?;
    Ok(answer(new.unwrap_or(id), asked))
}

/// Tries the newest commit in the real app, like the comment `/prove`.
pub(super) async fn prove(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    let Some(view) = admin.review(id).await? else {
        return Ok(not_found());
    };
    let old = view.subject();
    let asked = match admin.newest(&old).await {
        Err(asked) => asked,
        Ok(pull) => {
            let new = NewReview {
                head_sha: pull.head_sha,
                ..old
            };
            admin.proofs.ask_in_panel(&new, &pull.title).await?;
            tracing::info!(
                repo = new.repo,
                number = new.number,
                "proof started in the panel"
            );
            Asked::ProofQueued
        }
    };
    Ok(answer(id, asked))
}

#[derive(Deserialize)]
pub(super) struct StartForm {
    repo: i64,
    number: String,
}

/// Asks for a review of any open pull request.
pub(super) async fn start(
    State(admin): State<Admin>,
    Form(StartForm { repo, number }): Form<StartForm>,
) -> Result<Response, PageError> {
    let known = admin.knowledge.repos().await?;
    let known = known.into_iter().find(|known| known.repo_id == repo);
    let number = number.trim();
    let number = number.strip_prefix('#').unwrap_or(number).parse::<i64>();
    let (Some(known), Ok(number @ 1..)) = (known, number) else {
        return Ok(answer_in_list(Asked::NoAccess));
    };
    let wanted = NewReview {
        installation_id: known.installation_id,
        repo_id: repo,
        repo: known.repo,
        number,
        head_sha: String::new(),
        base_ref: String::new(),
    };
    Ok(match admin.start_review(wanted).await? {
        (Some(id), asked) => answer(id, asked),
        (None, asked) => answer_in_list(asked),
    })
}

fn answer(id: i64, asked: Asked) -> Response {
    let page = format!("{}?asked={}", Tab::Overview.path(id), asked.value());
    Redirect::to(&page).into_response()
}

fn answer_in_list(asked: Asked) -> Response {
    Redirect::to(&format!("/reviews?asked={}", asked.value())).into_response()
}

impl Admin {
    /// Queues the newest commit of a pull request, and returns its review.
    async fn start_review(&self, wanted: NewReview) -> Result<(Option<i64>, Asked), PageError> {
        let pull = match self.newest(&wanted).await {
            Ok(pull) => pull,
            Err(asked) => return Ok((None, asked)),
        };
        let new = NewReview {
            head_sha: pull.head_sha,
            base_ref: pull.base_ref,
            ..wanted
        };
        self.queue.push_approved(&new).await?;
        Ok(match self.runs.of_commit(&new).await? {
            Some((id, false, _)) => (Some(id), Asked::Queued),
            Some((id, true, false)) => (Some(id), Asked::Same),
            Some((id, true, true)) => (Some(id), Asked::Partial),
            None => (None, Asked::NoAnswer),
        })
    }

    /// Reads a pull request that has to be open, or says why nothing can be started for it.
    async fn newest(&self, review: &NewReview) -> Result<PullRequestInfo, Asked> {
        let read = async {
            let repo = self
                .github
                .repo(review.installation_id, review.repo.parse()?);
            let repo = repo.await?;
            anyhow::Ok(repo.pull_request(review.number).await?)
        };
        let answer = tokio::time::timeout(PATIENT_WAIT, read).await;
        match answer.map_err(anyhow::Error::from).flatten() {
            Ok(pull) if pull.is_open => Ok(pull),
            Ok(_) => Err(Asked::Closed),
            Err(error) => {
                let is_gone = matches!(
                    error.downcast_ref::<GitHubError>(),
                    Some(GitHubError::Rejected { status, .. }) if status.is_client_error()
                );
                let error = format!("{error:#}");
                tracing::warn!(
                    error,
                    repo = review.repo,
                    number = review.number,
                    "could not read a pull request to start something for it"
                );
                Err(if is_gone {
                    Asked::NoAccess
                } else {
                    Asked::NoAnswer
                })
            }
        }
    }
}

fn pull_of(review: &NewReview) -> PullId {
    PullId {
        repo_id: review.repo_id,
        number: review.number,
    }
}

#[derive(Deserialize)]
pub(super) struct TryForm {
    text: String,
}

/// Queues a text that is answered like a reply on GitHub, but only here.
pub(super) async fn try_answer(
    State(admin): State<Admin>,
    Path((id, index)): Path<(i64, usize)>,
    Form(TryForm { text }): Form<TryForm>,
) -> Result<Response, PageError> {
    let Some(view) = admin.review(id).await? else {
        return Ok(not_found());
    };
    let Some(finding) = view.page.review.findings.get(index) else {
        return Ok(not_found());
    };
    let settings = admin.settings.load().await?;
    let text = text.trim();
    if settings.is_on(CallStep::AnswerComment) && !text.is_empty() {
        let trial = Trial {
            review_id: id,
            fingerprint: &finding.fingerprint,
            question: text,
        };
        admin.answers.try_out(trial).await?;
    }
    let page = format!("{}#try-{index}", Tab::Findings.path(id));
    Ok(Redirect::to(&page).into_response())
}

#[derive(Deserialize)]
pub(super) struct ReopenForm {
    finding: String,
}

/// Lets a finding count again that people have decided about.
pub(super) async fn bring_back(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(ReopenForm { finding }): Form<ReopenForm>,
) -> Result<Response, PageError> {
    let Some(view) = admin.review(id).await? else {
        return Ok(not_found());
    };
    let is_changed = reopen(
        pull_of(&view.subject()),
        &Fingerprint::from(finding),
        admin.answers.pool(),
    )
    .await?;
    if is_changed && let Err(error) = admin.rewrite_summary(&view.subject()).await {
        // The next review writes the summary anyway.
        let error = format!("{error:#}");
        tracing::warn!(error, "could not write the summary again");
    }
    Ok(Redirect::to(&Tab::Findings.path(id)).into_response())
}

impl Admin {
    async fn rewrite_summary(&self, review: &NewReview) -> anyhow::Result<()> {
        if self.settings.load().await?.mode == Mode::Silent {
            return Ok(());
        }
        let write = async {
            let repo = self
                .github
                .repo(review.installation_id, review.repo.parse()?);
            let repo = repo.await?;
            self.reviewer.rewrite_summary(pull_of(review), &repo).await
        };
        tokio::time::timeout(PATIENT_WAIT, write).await?
    }
}

#[derive(Deserialize)]
pub(super) struct MarkForm {
    review: i64,
    claim: i32,
    list: StoredList,
    position: u16,
    mark: MarkChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MarkChoice {
    Useful,
    Trivial,
    Wrong,
    Clear,
}

/// Where to go after a mark is saved. An open finding can be marked on the page of a later review.
#[derive(Deserialize)]
pub(super) struct MarkQuery {
    review: i64,
    #[serde(default)]
    tab: Tab,
    #[serde(default)]
    item: String,
}

pub(super) async fn save_mark(
    State(admin): State<Admin>,
    Query(MarkQuery { review, tab, item }): Query<MarkQuery>,
    Form(form): Form<MarkForm>,
) -> Result<Response, PageError> {
    let mark = match form.mark {
        MarkChoice::Useful => Some(Mark::Useful),
        MarkChoice::Trivial => Some(Mark::Trivial),
        MarkChoice::Wrong => Some(Mark::Wrong),
        MarkChoice::Clear => None,
    };
    let is_saved = admin
        .queue
        .mark(form.review, form.claim, form.list, form.position, mark)
        .await?;
    if !is_saved {
        let message = "This review has changed. Reload the page.";
        return Ok((StatusCode::CONFLICT, message).into_response());
    }
    let mut page = tab.path(review);
    // Only the name of a finding on the page can stand here.
    let name = item.split_once('-').and_then(|(list, index)| {
        let list = match list {
            "findings" => "finding",
            "dropped" => "dropped",
            _ => return None,
        };
        Some((list, index.parse::<u16>().ok()?))
    });
    if let Some((list, index)) = name {
        page.push_str(&format!("#{list}-{index}"));
    }
    Ok(Redirect::to(&page).into_response())
}

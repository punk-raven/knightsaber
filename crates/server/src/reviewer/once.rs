//! Reviews a pull request in a single run, without a database. All it knows about earlier runs is what
//! their comments on the pull request say.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knightsaber_engine::knowledge::RuleBook;
use knightsaber_engine::{
    Crew, FinderMemory, Fingerprint, ReviewError, ReviewOptions, is_test, review,
};
use knightsaber_github::{GitHubError, LineComment, PullRequestInfo, RepoClient};
use knightsaber_llm::{Budget, CallStep, GatewayConfig, HttpClient, ModelClient};
use knightsaber_scan::Coverage;

use super::models::{Change, Missing, Read, complete, read};
use super::post_findings;
use crate::answers::Decisions;
use crate::look::Look;
use crate::prompts::PromptNames;
use crate::publish::{
    COMMENT_MARKER, Draft, finding_of, links, review_marker, told_in, told_marker,
};
use crate::queue::History;
use crate::record;
use crate::settings::Settings;
use crate::spending::SHARE_FOR_FINDING;
use crate::summary::{Links, Report, SUMMARY_MARKER};
use crate::unread::{OwnList, Unread};

/// Longer than any review.
const NO_TIME_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

/// The models of a single review, each with its backups.
#[derive(Debug, Clone)]
pub struct ReviewModels {
    pub finder: Vec<GatewayConfig>,
    pub verifier: Vec<GatewayConfig>,
    pub summarizer: Vec<GatewayConfig>,
}

impl ReviewModels {
    /// Lets them spend at most `limit_usd` together, which the budget has to watch.
    #[must_use]
    pub fn crew(self, http: &HttpClient, budget: &Arc<dyn Budget>, limit_usd: f64) -> Crew {
        let client =
            |gateways| ModelClient::new(http.clone(), gateways).with_budget(Arc::clone(budget));
        // As on the server, so that the findings can still be checked and sorted.
        let sorter = client(self.finder);
        let (finder, _) = sorter.sharing(limit_usd * SHARE_FOR_FINDING, NO_TIME_LIMIT);
        Crew::new(finder, client(self.verifier), client(self.summarizer))
            .with_model(CallStep::Sort, sorter)
            .sparing(limit_usd)
    }
}

/// How a single review ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewedOnce {
    /// The summary lists this many findings. `new` are worth a comment and were not told before.
    Posted { findings: usize, new: usize },
    /// No model has to read any of the files.
    NothingToReview,
    /// The pull request has another commit or base branch by now, so nothing was posted.
    Replaced,
    /// It was closed or became a draft in the meantime, so nothing was posted.
    Closed,
}

/// Reviews a pull request as it is in `info`, and writes the result on it. `run_id` tells this review
/// apart from others of the same commit. With `coverage`, the summary says which new lines no test ran.
///
/// The caller decides who may spend money.
///
/// # Errors
///
/// Fails when GitHub or a model cannot be used. The comments stay as they were unless GitHub fails
/// while they are written.
pub async fn review_once(
    repo: &RepoClient,
    crew: &Crew,
    number: i64,
    info: PullRequestInfo,
    run_id: i64,
    coverage: Option<&Coverage>,
) -> Result<ReviewedOnce> {
    let settings = Settings::default();
    let (head_sha, base_ref) = (info.head_sha.clone(), info.base_ref.clone());
    let changed_files = info.changed_files;
    let listed = repo.changed_files(number).await?;
    let unlisted = changed_files.saturating_sub(listed.len());
    let change = Change::new(
        info,
        listed,
        unlisted,
        History::default(),
        &OwnList::default(),
    )?;
    let unread = Unread::of(&change.skipped);
    for note in unread.notes() {
        tracing::info!(?note);
    }
    // Before the whole repository is downloaded for nothing.
    if change.files.is_empty() {
        return Ok(ReviewedOnce::NothingToReview);
    }
    let mut notes = Vec::new();
    let Read {
        pull_request,
        instructions,
    } = Box::pin(read(
        repo,
        change.info,
        change.files,
        change.skipped,
        &settings,
        |_| false,
        &mut notes,
    ))
    .await?;
    let options = ReviewOptions {
        instructions,
        rules: RuleBook::of_packs(&settings.packs, &settings.pack_rules_off),
        docs: settings.docs,
        shows_callers: settings.shows_callers,
        finds_copies: settings.finds_copies,
        looks_up: settings.looks_up,
        weighs_findings: settings.is_on(CallStep::WeighFindings),
        doubt_must_fix: settings.is_on(CallStep::DoubtMustFix),
        summarize: settings.is_on(CallStep::Summarize),
        ..ReviewOptions::default()
    };
    let memory = FinderMemory::default();
    let mut review = match Box::pin(review(crew, &options, &pull_request, &memory)).await {
        Err(ReviewError::NothingToReview) => return Ok(ReviewedOnce::NothingToReview),
        review => review?,
    };
    let Missing {
        unsearched,
        gaps,
        without,
    } = complete(&mut review, unlisted, &settings, &mut notes);
    for note in notes {
        // Quoted, because it can name a file, and a workflow obeys some lines of its log.
        tracing::info!(?note);
    }
    // The models take minutes to answer.
    let now = repo.pull_request(number).await?;
    if !now.is_open || now.is_draft {
        return Ok(ReviewedOnce::Closed);
    }
    if now.head_sha != head_sha || now.base_ref != base_ref {
        return Ok(ReviewedOnce::Replaced);
    }

    let own = pull_request
        .files
        .iter()
        .filter(|file| !is_test(&file.diff.path));
    let diffs: Vec<_> = own.map(|file| file.diff.clone()).collect();
    let comments = repo.marked_line_comments(number, COMMENT_MARKER).await?;
    let told = told(repo, number, &comments).await?;
    let report = Report::new(&review, &head_sha, changed_files)
        .with_unread(unread)
        .with_unsearched(unsearched)
        .with_prompt_gaps(gaps)
        .with_unanswered(without)
        .with_untested(coverage.map(|own| own.untested(&diffs)));
    let files = &pull_request.files;
    let rules = &options.rules;
    let mut open = record::findings(&review, files, rules, &PromptNames::new(), Vec::new());
    // The summary goes on listing them, and nothing else tells them again.
    for finding in &mut open {
        finding.carried = told.contains(&finding.fingerprint);
    }
    review
        .findings
        .retain(|own| !told.contains(&own.fingerprint));
    let marker = told_marker(review.findings.iter().map(|own| &own.fingerprint));
    let marker = marker + &review_marker(run_id, &head_sha);
    let draft = Draft::new(&review, report, open, &Look::default());

    write_summary(repo, number, &draft, &links(&comments)).await?;
    if let Some(findings) = &draft.findings {
        post_findings(repo, (number, &head_sha), &marker, findings, true).await?;
        let comments = repo.marked_line_comments(number, COMMENT_MARKER).await?;
        write_summary(repo, number, &draft, &links(&comments)).await?;
    }
    Ok(ReviewedOnce::Posted {
        findings: draft.open.len(),
        new: review.findings.len(),
    })
}

/// Finds out what earlier runs have told, from the comments and reviews that they posted.
async fn told(
    repo: &RepoClient,
    number: i64,
    comments: &[LineComment],
) -> Result<HashSet<Fingerprint>, GitHubError> {
    let reviews = repo.own_reviews(number).await?;
    let in_reviews = reviews.iter().flat_map(|review| told_in(review));
    let on_lines = comments
        .iter()
        .filter_map(|comment| finding_of(&comment.body));
    Ok(on_lines.chain(in_reviews).collect())
}

/// Replaces the summary comment, or posts the first one.
async fn write_summary(
    repo: &RepoClient,
    number: i64,
    draft: &Draft,
    links: &Links,
) -> Result<(), GitHubError> {
    let Draft { report, open, .. } = draft;
    let text = report.render(open, &Decisions::default(), links, &Look::default());
    if let Some(known) = repo.marked_comment(number, SUMMARY_MARKER).await?
        && repo.edit_comment(known, &text).await?
    {
        return Ok(());
    }
    repo.post_comment(number, &text).await?;
    Ok(())
}

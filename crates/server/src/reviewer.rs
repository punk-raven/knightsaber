use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use futures_util::future::OptionFuture;
use knightsaber_core::diff::FileDiff;
use knightsaber_engine::{Clarity, FinderMemory, Review, ReviewError};
use knightsaber_github::{
    ArchiveLimits, Author, CheckConclusion, CheckRunId, CommentId, GitHubError, LineComment,
    PullRequestInfo, RepoClient, RepoName, ReviewComment,
};
use knightsaber_llm::{CallStep, HttpClient, LimitPeriod, LlmError};
use sqlx::PgPool;
use sqlx::types::Json;
use time::{OffsetDateTime, Time};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::accounts::AllowedAccounts;
use crate::admin::OnGitHub;
use crate::answers::Decisions;
use crate::github_app::GitHubLink;
use crate::knowledge::KnowledgeStore;
use crate::memory::Memories;
use crate::prompts::EditedPrompts;
use crate::providers::Providers;
use crate::publish::{COMMENT_MARKER, Draft, DraftFindings, links, outdated_note, review_marker};
use crate::queue::{
    Failure, FileVersions, History, Job, Kept, NewReview, PullId, Queue, ReviewStatus,
    SummaryComment, Unsettled,
};
use crate::record::{self, StoredFinding};
use crate::scans::{Scanners, Scans, Subject};
use crate::settings::{MissingModel, Mode, Settings, SettingsStore};
use crate::spending::Spending;
use crate::summary::{Links, Report, SUMMARY_MARKER};
use crate::tickets::{self, TicketCheck};
use crate::unread::{OwnList, Unread};
use models::Change;

mod models;
mod once;

pub(crate) use models::fetch_codebase;
pub use once::{ReviewModels, ReviewedOnce, review_once};

pub(crate) const LEASE: Duration = Duration::from_secs(120);
const LEASE_CHECK: Duration = Duration::from_secs(15);
/// Seconds to wait after each failed attempt. Together they outlast an outage of an hour.
const RETRY_WAITS: [u64; 7] = [30, 60, 120, 240, 480, 960, LONGEST_WAIT];
/// Used every time while credit is missing, because someone has to notice and pay first.
const LONGEST_WAIT: u64 = 1_800;
/// A longer pause that a model provider asks for can only be a mistake.
const MAX_MODEL_WAIT: Duration = Duration::from_secs(60 * 60);
pub(crate) const MAX_ATTEMPTS: i32 = RETRY_WAITS.len() as i32 + 1;
/// The text of all changed files of one review. The rest is reviewed from the patches alone.
const DOWNLOADED_BYTES: usize = 16 << 20;
pub(crate) const CODEBASE_LIMITS: ArchiveLimits = ArchiveLimits {
    compressed_bytes: 128 << 20,
    unpacked_bytes: 512 << 20,
    file_bytes: 1 << 20,
    files: 20_000,
    kept_bytes: 32 << 20,
};
/// The most code that one review, answer or reading holds, and all of them together. Each waits for
/// its share before it downloads anything, and then gives back what it does not need.
pub(crate) const REVIEW_MIB: u32 = ((CODEBASE_LIMITS.kept_bytes + DOWNLOADED_BYTES) >> 20) as u32;
const SHARED_MIB: usize = 4 * REVIEW_MIB as usize;

/// Keeps only as much of a share as `held` bytes of code need.
pub(crate) fn give_back(room: &mut OwnedSemaphorePermit, held: usize) {
    let unused = room.num_permits().saturating_sub(held.div_ceil(1 << 20));
    drop(room.split(unused));
}

/// Resolves when the work was cancelled, replaced or taken over by another worker.
pub(crate) async fn lose_lease<F>(every: Duration, renew: impl Fn() -> F)
where
    F: Future<Output = sqlx::Result<bool>>,
{
    let mut check = tokio::time::interval(every);
    loop {
        check.tick().await;
        match renew().await {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => tracing::warn!(%error, "could not renew the lease"),
        }
    }
}

/// Turns a queued job into a finished review.
pub(crate) struct Reviewer {
    pub pool: PgPool,
    pub queue: Queue,
    pub settings: SettingsStore,
    pub providers: Providers,
    pub github: GitHubLink,
    pub http: HttpClient,
    /// Hands unfinished reviews back to the queue when the server stops.
    pub interrupt: CancellationToken,
    pub spending: Spending,
    pub accounts: Arc<AllowedAccounts>,
    /// Whether pull requests of bots are reviewed without being asked.
    pub review_bots: bool,
    pub knowledge: KnowledgeStore,
    pub memories: Memories,
    pub scanners: Scanners,
    /// Counts free MiB for code.
    pub memory: Arc<Semaphore>,
}

/// The account is no longer allowed, but a review of it was still waiting.
#[derive(Debug, thiserror::Error)]
#[error("{0} is not an allowed account. Allow it in Settings under GitHub")]
pub(crate) struct AccountNotAllowed(pub String);

/// Why a worker had to let go of a review.
#[derive(Debug, Clone, Copy)]
enum Interruption {
    Replaced,
    Stopping,
}

impl Reviewer {
    pub fn shared_memory() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(SHARED_MIB))
    }

    #[tracing::instrument(skip_all, fields(id = job.id, repo = job.repo, number = job.number))]
    pub async fn work(&self, job: &Job) {
        tracing::info!(commit = job.head_sha, "review started");
        let stored = match self.process(job).await {
            Ok(Some(status)) => {
                tracing::info!(?status, "review finished");
                self.queue.finish(job, status).await
            }
            Ok(None) => Ok(()),
            Err(error) => {
                let message = format!("{error:#}");
                tracing::warn!(error = message, "review failed");
                let was_refused = error
                    .downcast_ref::<GitHubError>()
                    .is_some_and(GitHubError::is_refusal);
                let failure = Failure {
                    error: &message,
                    retry_in: retry_wait(&error, job.attempts),
                    was_refused,
                    over_limit: limit_wait(&error).is_some(),
                };
                self.queue.fail(job, failure).await
            }
        };
        if let Err(error) = stored {
            tracing::error!(%error, "could not store the outcome of a review");
        }
    }

    /// Returns `None` when this worker no longer holds the review.
    async fn process(&self, job: &Job) -> Result<Option<ReviewStatus>> {
        let name: RepoName = job.repo.parse()?;
        if !self.accounts.allows_repo(&name) {
            return Err(AccountNotAllowed(name.owner().to_owned()).into());
        }
        let found = self.queue.found(job).await?;
        let result = self.attempt(job, name, &found).await;
        let has_ended = matches!(result, Ok(Some(_)));
        if !has_ended
            && !found.is_empty()
            && let Err(error) = self.queue.keep_found(job, &found).await
        {
            tracing::warn!(%error, "could not keep what the finder answered");
        }
        result
    }

    async fn attempt(
        &self,
        job: &Job,
        name: RepoName,
        found: &FinderMemory,
    ) -> Result<Option<ReviewStatus>> {
        let settings = self.settings.load_for(job.repo_id).await?;
        let repo = self.github.repo(job.installation_id, name).await?;
        if settings.mode == Mode::Silent {
            let work = self.review_silently(job, &repo, &settings, found);
            let result = self.while_leased(job, work).await;
            return result.unwrap_or_else(|_| Ok(None));
        }
        let check = OnceLock::new();
        let work = async {
            let result = self.review_live(job, &repo, &settings, &check, found).await;
            let is_over = match &result {
                Ok(_) => true,
                Err(error) => retry_wait(error, job.attempts).is_none(),
            };
            // Until then the check stays open, and the next attempt goes on with it.
            if is_over {
                self.close_check(job, &repo, &check, &result).await;
            } else if let (Some(check), Err(error)) = (check.get(), &result)
                && let Some((title, text)) = reason_to_wait(error)
                && let Err(error) = repo.explain_check(*check, title, text).await
            {
                tracing::warn!(%error, "could not explain on the check why the review waits");
            }
            result.map(Some)
        };
        match self.while_leased(job, work).await {
            Ok(result) => result,
            Err(Interruption::Replaced) => {
                let result = Ok(ReviewStatus::Superseded);
                self.close_check(job, &repo, &check, &result).await;
                Ok(None)
            }
            // The next worker takes over the open check.
            Err(Interruption::Stopping) => Ok(None),
        }
    }

    /// Stops the work as soon as a newer commit replaces this one or the server stops.
    async fn while_leased<T>(
        &self,
        job: &Job,
        work: impl Future<Output = T>,
    ) -> Result<T, Interruption> {
        // Both make progress together, because the work can hold a lock that the lease waits for.
        tokio::select! {
            result = work => Ok(result),
            reason = self.keep_lease(job) => {
                tracing::info!(?reason, "review interrupted");
                Err(reason)
            }
        }
    }

    async fn keep_lease(&self, job: &Job) -> Interruption {
        let mut check = tokio::time::interval(LEASE_CHECK);
        let mut may_release = true;
        loop {
            tokio::select! {
                _ = check.tick() => match self.queue.renew(job, LEASE).await {
                    Ok(true) => {}
                    Ok(false) => return Interruption::Replaced,
                    Err(error) => tracing::warn!(%error, "could not renew the lease"),
                },
                () = self.interrupt.cancelled(), if may_release => {
                    match self.queue.release(job).await {
                        Ok(true) => return Interruption::Stopping,
                        Ok(false) => {}
                        Err(error) => tracing::warn!(%error, "could not release a review"),
                    }
                    may_release = false;
                }
            }
        }
    }

    async fn start_check(
        &self,
        job: &Job,
        repo: &RepoClient,
        check: &OnceLock<CheckRunId>,
    ) -> Result<()> {
        // An earlier worker may have started the check without living to finish it.
        let unfinished = if job.claim > 1 {
            repo.unfinished_check(&job.head_sha, &check_id(job)).await?
        } else {
            None
        };
        self.queue.set_check_open(job, true).await?;
        let started = match unfinished {
            Some(started) => started,
            None => repo.start_check(&job.head_sha, &check_id(job)).await?,
        };
        check.get_or_init(|| started);
        Ok(())
    }

    /// The check only reports progress, so it must not fail or repeat the review.
    async fn close_check(
        &self,
        job: &Job,
        repo: &RepoClient,
        check: &OnceLock<CheckRunId>,
        result: &Result<ReviewStatus>,
    ) {
        let Some(check) = check.get() else { return };
        let (conclusion, title, summary) = match result {
            Err(error) => failed_check(error),
            Ok(status) => check_result(Some(status)),
        };
        let closed = async {
            repo.finish_check(*check, conclusion, title, summary)
                .await?;
            self.queue.set_check_open(job, false).await?;
            anyhow::Ok(())
        };
        if let Err(error) = closed.await {
            let error = format!("{error:#}");
            tracing::warn!(error, "could not close the check, trying again later");
        }
    }

    /// Finds out what GitHub accepted from a review that ended badly, and closes its check.
    #[tracing::instrument(skip_all, fields(id = review.job.id, repo = review.job.repo, number = review.job.number))]
    pub async fn settle(&self, review: &Unsettled) {
        let Err(error) = self.try_to_settle(review).await else {
            return;
        };
        let is_final = error
            .downcast_ref::<GitHubError>()
            .is_some_and(|error| !error.is_transient());
        let error = format!("{error:#}");
        tracing::warn!(error, is_final, "could not settle an ended review");
        if is_final && let Err(error) = self.queue.give_up_settling(&review.job).await {
            tracing::error!(%error, "could not give up on an ended review");
        }
    }

    async fn try_to_settle(&self, review: &Unsettled) -> Result<()> {
        let job = &review.job;
        let repo = self.github.repo(job.installation_id, job.repo.parse()?);
        let repo = repo.await?;
        self.resolve_postings(job, &repo).await?;
        if !review.check_open {
            return Ok(());
        }
        if let Some(check) = repo.unfinished_check(&job.head_sha, &check_id(job)).await? {
            let status = self.queue.status(job).await?;
            let ended_well = (status != ReviewStatus::Failed).then_some(&status);
            let (conclusion, title, summary) = check_result(ended_well);
            repo.finish_check(check, conclusion, title, summary).await?;
        }
        self.queue.set_check_open(job, false).await?;
        Ok(())
    }

    /// Asks GitHub about reviews whose posting was cut off. Returns whether this one arrived.
    async fn resolve_postings(&self, job: &Job, repo: &RepoClient) -> Result<bool> {
        let mut is_posted = false;
        for (id, head_sha) in self.queue.maybe_posted(job).await? {
            let was_posted = repo
                .has_marked_review(job.number, &review_marker(id, &head_sha))
                .await?;
            self.queue.resolve_posting(id, was_posted).await?;
            is_posted |= was_posted && id == job.id;
        }
        Ok(is_posted)
    }

    async fn review_silently(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        found: &FinderMemory,
    ) -> Result<Option<ReviewStatus>> {
        let history = self.queue.history(job.pull(), ReviewStatus::Saved).await?;
        match Box::pin(self.review(job, repo, settings, history, found)).await? {
            Reviewed::Done(..) => Ok(Some(ReviewStatus::Saved)),
            Reviewed::Unchanged(unchanged) => {
                self.queue.note(job, &unchanged.notes).await?;
                Ok(Some(ReviewStatus::Skipped))
            }
            Reviewed::Ended(status) => Ok(Some(status)),
        }
    }

    async fn review_live(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        check: &OnceLock<CheckRunId>,
        found: &FinderMemory,
    ) -> Result<ReviewStatus> {
        self.start_check(job, repo, check).await?;
        if self.resolve_postings(job, repo).await? {
            return Ok(ReviewStatus::Posted);
        }
        let history = self.queue.history(job.pull(), ReviewStatus::Posted).await?;
        let draft = match self.queue.draft(job).await? {
            Some(draft) => draft,
            None => match Box::pin(self.review(job, repo, settings, history, found)).await? {
                Reviewed::Done(draft) => *draft,
                Reviewed::Unchanged(unchanged) => {
                    self.queue.note(job, &unchanged.notes).await?;
                    self.refresh_summary(job, repo, *unchanged).await?;
                    return Ok(ReviewStatus::Skipped);
                }
                Reviewed::Ended(status) => return Ok(status),
            },
        };
        // A push can arrive without an event, and the model takes minutes to answer.
        if let Current::No(status) = self.look_up(job, repo).await? {
            return Ok(status);
        }
        if !self
            .queue
            .start_publishing(job, draft.findings.is_some())
            .await?
        {
            return Ok(ReviewStatus::Superseded);
        }
        self.publish(job, repo, &draft).await?;
        Ok(ReviewStatus::Posted)
    }

    /// Checks that this commit and its base branch are still the ones to review.
    async fn look_up(&self, job: &Job, repo: &RepoClient) -> Result<Current> {
        let info = repo.pull_request(job.number).await?;
        let is_current = info.head_sha == job.head_sha && info.base_ref == job.base_ref;
        if is_current {
            self.queue.describe(job, &info).await?;
        }
        if !info.is_open || info.is_draft {
            return Ok(Current::No(ReviewStatus::Closed));
        }
        if is_current {
            return Ok(Current::Yes(Box::new(info)));
        }
        // Webhooks can arrive late or not at all, so make sure the current commit is queued.
        self.queue
            .push(&NewReview {
                installation_id: job.installation_id,
                repo_id: job.repo_id,
                repo: job.repo.clone(),
                number: job.number,
                head_sha: info.head_sha,
                base_ref: info.base_ref,
            })
            .await?;
        Ok(Current::No(ReviewStatus::Superseded))
    }

    /// Whether this may cost money without anyone asking for it.
    async fn is_trusted(&self, repo: &RepoClient, author: Option<&Author>) -> Result<bool> {
        let Some(author) = author else {
            return Ok(false);
        };
        if author.is_bot {
            return Ok(self.review_bots);
        }
        Ok(author.is_known_member || repo.can_write(&author.login).await?)
    }

    async fn review(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        history: History,
        found: &FinderMemory,
    ) -> Result<Reviewed> {
        let info = match self.look_up(job, repo).await? {
            Current::Yes(info) => *info,
            Current::No(status) => return Ok(Reviewed::Ended(status)),
        };
        if !job.approved && !self.is_trusted(repo, info.author.as_ref()).await? {
            return Ok(Reviewed::Ended(ReviewStatus::Waiting));
        }
        let (crew, start) = self.crew(job, settings).await?;
        let listed = repo.changed_files(job.number).await?;
        let unlisted = info.changed_files.saturating_sub(listed.len());
        let all_files: Vec<FileDiff> = listed.iter().map(|file| file.diff.clone()).collect();
        let (of_scanners, history) = history.split();
        let subject = Subject {
            job,
            repo,
            files: &all_files,
            is_cut_off: unlisted > 0,
            start,
        };
        let changed_files = info.changed_files;
        let own_list = OwnList::new(&settings.ignored_paths);
        let change = Change::new(info, listed, unlisted, history, &own_list)?;
        let asked = settings
            .is_on(CallStep::CheckTicket)
            .then(|| tickets::Subject {
                title: change.info.title.clone(),
                description: change.info.description.clone(),
                files: change.files.iter().map(|file| file.diff.clone()).collect(),
                skipped: change.skipped.clone(),
                is_cut_off: unlisted > 0,
            });
        let unread = Unread::of(&change.skipped);
        // The scanners never wait for a model, and what they found counts whatever the models say.
        let scan = async {
            let scan = self
                .scanners
                .run(subject, &settings.scans, &of_scanners.listed);
            let scanned = Box::pin(scan).await;
            let scans = scanned.scans.clone();
            let placed = scanned.place(&of_scanners.told(), &all_files);
            if let Err(error) = self.queue.record_scans(job, &scans, &placed).await {
                tracing::warn!(%error, "could not store yet what the scanners found");
            }
            (scans, placed)
        };
        let answer = self.ask_models(job, repo, settings, &crew, change, found);
        let tickets = OptionFuture::from(
            asked.map(|subject| tickets::check(&self.pool, job, repo, &crew, subject)),
        );
        // Together they are too large for the stack of a thread.
        let ((scans, mut placed), answer, tickets) =
            tokio::join!(Box::pin(scan), Box::pin(answer), Box::pin(tickets));
        let tickets = tickets.flatten();
        let mut answer = answer?;
        answer.notes.extend(unread.notes());
        if answer.review.is_none() && !placed.has_new {
            let mut open = placed.open;
            open.extend(answer.findings);
            let unchanged = Unchanged {
                covered: answer.covered,
                open,
                scans,
                tickets,
                unread,
                notes: answer.notes,
            };
            return Ok(Reviewed::Unchanged(Box::new(unchanged)));
        }
        let (mut review, report) = match answer.review {
            Some(review) => {
                let report = Report::new(&review, &job.head_sha, changed_files)
                    .with_unsearched(answer.unsearched)
                    .with_prompt_gaps(answer.gaps)
                    .with_unanswered(answer.without);
                (review, report)
            }
            // What the models said about the same code before is still true.
            None => (
                Review::default(),
                match self
                    .queue
                    .summary_comment(job.pull())
                    .await?
                    .map(|known| known.report)
                {
                    Some(Json(report)) if settings.mode == Mode::Live => {
                        report.at(&job.head_sha, changed_files)
                    }
                    _ => Report::new(&Review::default(), &job.head_sha, changed_files),
                },
            ),
        };
        let report = report
            .with_unread(unread)
            .with_scans(scans, placed.over_limit())
            .with_tickets(tickets);
        let clarity = self.clarity(job, settings, &review, &answer.covered);
        let clarity = clarity.await?;
        let github = OnGitHub::new(self.github.urls().web());
        let report = report
            .with_clarity(clarity.clone())
            .with_code_at(github.code(&job.repo, &job.head_sha));
        placed.take_repeats(&mut review, &mut answer.findings);
        let mut findings = placed.open;
        findings.extend(answer.findings);
        let mut dropped = placed.dropped;
        dropped.extend(record::dropped(&review));
        // In the same order as among the findings.
        review.findings.splice(0..0, placed.posted);
        let draft = Draft::new(&review, report, findings, &self.github.look());
        let kept = Kept {
            findings: &draft.open,
            dropped: &dropped,
            reviewed_files: &answer.covered,
            notes: &answer.notes,
            clarity: &clarity,
        };
        // Nothing is posted in silent mode, so nothing has to be kept for it.
        let to_post = (settings.mode == Mode::Live).then_some(&draft);
        self.queue.record(job, &review, kept, to_post).await?;
        Ok(Reviewed::Done(Box::new(draft)))
    }

    /// Says how easily all changed files can be read. Only new versions were compared for this
    /// `review`, so what the last one of the same kind said about the others is added.
    async fn clarity(
        &self,
        job: &Job,
        settings: &Settings,
        review: &Review,
        covered: &FileVersions,
    ) -> Result<Clarity> {
        let ended = match settings.mode {
            Mode::Live => ReviewStatus::Posted,
            Mode::Silent => ReviewStatus::Saved,
        };
        let last = self.queue.last_clarity(job.pull(), ended).await?;
        let reviewed: HashSet<&str> = review.reviewed.iter().map(String::as_str).collect();
        let is_same = |path: &str| covered.contains_key(path) && !reviewed.contains(path);
        let mut last = last.only(is_same);
        // Newer code can use it by now, and this review has looked at everything again.
        last.unused.clear();
        Ok(review.clarity.clone().and(last))
    }

    async fn publish(&self, job: &Job, repo: &RepoClient, draft: &Draft) -> Result<()> {
        let done = if let Some(findings) = &draft.findings {
            let summary = self.publish_summary(job, repo, draft, &Links::new()).await;
            if let Err(error) = &summary {
                let error = format!("{error:#}");
                tracing::warn!(error, "could not post the summary");
            }
            let marker = review_marker(job.id, &job.head_sha);
            let commit = (job.number, job.head_sha.as_str());
            post_findings(repo, commit, &marker, findings, summary.is_ok()).await?;
            self.follow_up(job, repo, draft).await
        } else {
            // No comment is added, so the summary can have its links at once.
            let comments = repo.marked_line_comments(job.number, COMMENT_MARKER).await;
            let links = comments.as_deref().map(links).unwrap_or_default();
            self.publish_summary(job, repo, draft, &links).await?;
            match comments {
                Ok(comments) => note_outdated(job, repo, &comments).await,
                Err(error) => Err(error.into()),
            }
        };
        // The review is already posted, so what goes wrong from here on must not mark it as failed.
        if let Err(error) = done {
            let error = format!("{error:#}");
            tracing::warn!(error, "could not link or mark the comments");
        }
        Ok(())
    }

    /// Does what needs the comments that are now on GitHub.
    async fn follow_up(&self, job: &Job, repo: &RepoClient, draft: &Draft) -> Result<()> {
        let comments = repo
            .marked_line_comments(job.number, COMMENT_MARKER)
            .await?;
        let links = links(&comments);
        let mut listed = draft.open.iter().map(|finding| &finding.fingerprint);
        let linked = if listed.any(|fingerprint| links.contains_key(fingerprint)) {
            self.publish_summary(job, repo, draft, &links).await
        } else {
            Ok(())
        };
        note_outdated(job, repo, &comments).await?;
        linked
    }

    /// Files can leave a pull request without anything new to review, and take findings with them.
    async fn refresh_summary(
        &self,
        job: &Job,
        repo: &RepoClient,
        unchanged: Unchanged,
    ) -> Result<()> {
        let Unchanged {
            covered,
            open,
            scans,
            tickets,
            unread,
            notes: _,
        } = unchanged;
        let pull = job.pull();
        if let Some(SummaryComment {
            comment_id,
            report: Json(report),
            ..
        }) = self.queue.summary_comment(pull).await?
        {
            let report = report
                .with_unread(unread)
                .with_scans(scans, 0)
                .with_tickets(tickets);
            self.queue
                .remember_summary_comment(
                    pull,
                    CommentId(comment_id),
                    &report.only_about(&covered),
                    &open,
                )
                .await?;
            self.write_summary(pull, repo, None).await?;
        }
        Ok(())
    }

    /// Writes the summary again after people have decided something.
    pub async fn rewrite_summary(&self, pull: PullId, repo: &RepoClient) -> Result<()> {
        self.queue.outdate_summary(pull).await?;
        self.write_summary(pull, repo, None).await?;
        Ok(())
    }

    /// Writes what is stored about the summary into its comment, until nobody has changed it in
    /// the meantime. So the last writer always leaves the newest state behind, without a lock that
    /// would have to last as long as GitHub does. Returns false when there is no such comment.
    async fn write_summary(
        &self,
        pull: PullId,
        repo: &RepoClient,
        known_links: Option<&Links>,
    ) -> Result<bool> {
        let found;
        let links = match known_links {
            Some(links) => links,
            None => {
                // Without an answer, the links that the comment has now would be lost.
                let comments = repo
                    .marked_line_comments(pull.number, COMMENT_MARKER)
                    .await?;
                found = links(&comments);
                &found
            }
        };
        loop {
            let Some(SummaryComment {
                comment_id,
                report: Json(report),
                open: Json(open),
                version,
            }) = self.queue.summary_comment(pull).await?
            else {
                return Ok(false);
            };
            let decisions = Decisions::load(&self.pool, pull).await?;
            let text = report.render(&open, &decisions, links, &self.github.look());
            if !repo.edit_comment(CommentId(comment_id), &text).await? {
                return Ok(false);
            }
            let now = self.queue.summary_comment(pull).await?;
            if now.is_none_or(|now| now.version == version) {
                return Ok(true);
            }
        }
    }

    async fn publish_summary(
        &self,
        job: &Job,
        repo: &RepoClient,
        draft: &Draft,
        links: &Links,
    ) -> Result<()> {
        let pull = job.pull();
        let Draft { report, open, .. } = draft;
        let known = match self.queue.summary_comment(pull).await? {
            Some(known) => Some(CommentId(known.comment_id)),
            // GitHub may have accepted a summary whose number never arrived here.
            None => repo.marked_comment(job.number, SUMMARY_MARKER).await?,
        };
        if let Some(comment) = known {
            self.queue
                .remember_summary_comment(pull, comment, report, open)
                .await?;
            if self.write_summary(pull, repo, Some(links)).await? {
                return Ok(());
            }
        }
        let decisions = Decisions::load(&self.pool, pull).await?;
        let text = report.render(open, &decisions, links, &self.github.look());
        let comment = repo.post_comment(job.number, &text).await?;
        self.queue
            .remember_summary_comment(pull, comment, report, open)
            .await?;
        Ok(())
    }
}

async fn note_outdated(job: &Job, repo: &RepoClient, comments: &[LineComment]) -> Result<()> {
    let note = outdated_note(&job.head_sha);
    repo.note_outdated_comments(comments, COMMENT_MARKER, &note)
        .await?;
    Ok(())
}

/// Posts a review of a pull request and its commit. The `marker` ends it.
async fn post_findings(
    repo: &RepoClient,
    (number, head_sha): (i64, &str),
    marker: &str,
    findings: &DraftFindings,
    has_summary: bool,
) -> Result<(), GitHubError> {
    let post = async |comments: &[ReviewComment], has_comments| {
        let body = findings.body(has_comments, has_summary, marker);
        repo.post_review(number, head_sha, &body, comments).await
    };
    let mut result = post(&findings.comments, true).await;
    // GitHub refuses the whole review over one comment, so fall back to plain text.
    if let Err(GitHubError::Rejected {
        status, message, ..
    }) = &result
        && status.as_u16() == 422
    {
        tracing::warn!(message, "GitHub refused the inline comments");
        result = post(&[], false).await;
    }
    let Err(error) = result else { return Ok(()) };
    if !error.is_refusal() && matches!(repo.has_marked_review(number, marker).await, Ok(true)) {
        return Ok(());
    }
    Err(error)
}

enum Reviewed {
    Done(Box<Draft>),
    /// Nothing new has to be reviewed.
    Unchanged(Box<Unchanged>),
    Ended(ReviewStatus),
}

/// What the summary says anew although there is nothing new to review.
struct Unchanged {
    covered: FileVersions,
    /// The findings that are still open.
    open: Vec<StoredFinding>,
    scans: Scans,
    tickets: Option<TicketCheck>,
    unread: Unread,
    /// For the panel.
    notes: Vec<String>,
}

fn check_id(job: &Job) -> String {
    format!("review-{}", job.id)
}

enum Current {
    Yes(Box<PullRequestInfo>),
    No(ReviewStatus),
}

/// Conclusion, title and text of a finished check.
type CheckResult = (CheckConclusion, &'static str, &'static str);

const WAITS_FOR_CREDIT: (&str, &str) = (
    "Waiting for credit",
    "The model provider account is out of credit. Once credit is added, the review goes on within 40 minutes.",
);
const WAITS_FOR_TOMORROW: (&str, &str) = (
    "Waiting, daily spending limit reached",
    "This server has reached its daily spending limit. The review goes on after midnight UTC, or as soon as the limit is raised.",
);
const WAITS_FOR_PROVIDER_DAY: (&str, &str) = (
    "Waiting, provider spending limit reached",
    "The model provider has reached its spending limit for today. The review goes on after midnight UTC, or as soon as the limit is raised.",
);
const WAITS_FOR_PROVIDER_MONTH: (&str, &str) = (
    "Waiting, provider spending limit reached",
    "The model provider has reached its spending limit for this month. The review goes on next month, or as soon as the limit is raised.",
);
const OVER_REVIEW_LIMIT: CheckResult = (
    CheckConclusion::Neutral,
    "Not reviewed, spending limit",
    "This change costs more than one review may cost on this server. This does not block the pull request.",
);
const NO_CREDIT: CheckResult = (
    CheckConclusion::Neutral,
    "Not reviewed, out of credit",
    "The model provider account stayed out of credit. This does not block the pull request.",
);

fn reason_to_wait(error: &anyhow::Error) -> Option<(&'static str, &'static str)> {
    match model_error(error)? {
        LlmError::OutOfCredit { .. } => Some(WAITS_FOR_CREDIT),
        LlmError::DailyLimit { .. } => Some(WAITS_FOR_TOMORROW),
        LlmError::ProviderLimit { period, .. } => Some(match period {
            LimitPeriod::Day => WAITS_FOR_PROVIDER_DAY,
            LimitPeriod::Month => WAITS_FOR_PROVIDER_MONTH,
        }),
        _ => None,
    }
}

const EDITED_PROMPT: CheckResult = (
    CheckConclusion::Neutral,
    "Not reviewed",
    "The model gave no usable answer. The prompt for this step was edited, which can be the reason. An admin can reset it under Prompts. This does not block the pull request.",
);

const KEEPS_DATA: CheckResult = (
    CheckConclusion::Neutral,
    "Not reviewed",
    "This server only sends code to providers that promise not to keep it, and none of the chosen models can promise that. An admin can change this under Settings > Providers. This does not block the pull request.",
);

fn failed_check(error: &anyhow::Error) -> CheckResult {
    let missing = error.downcast_ref::<MissingModel>();
    if missing.is_some_and(MissingModel::is_about_data) {
        return KEEPS_DATA;
    }
    if error.is::<EditedPrompts>() {
        return EDITED_PROMPT;
    }
    match model_error(error) {
        Some(LlmError::OutOfCredit { .. }) => NO_CREDIT,
        Some(LlmError::ReviewLimit { .. }) => OVER_REVIEW_LIMIT,
        Some(LlmError::NoZeroRetention { .. }) => KEEPS_DATA,
        _ => check_result(None),
    }
}

/// Takes `None` for a review that failed.
fn check_result(status: Option<&ReviewStatus>) -> CheckResult {
    match status {
        Some(ReviewStatus::Superseded) => (
            CheckConclusion::Cancelled,
            "Replaced by a newer commit",
            "A newer commit is being reviewed instead.",
        ),
        Some(ReviewStatus::Skipped) => (
            CheckConclusion::Success,
            "Nothing to review",
            "No reviewable code changed since the last review. Lock files, data, minified files, and code in folders such as vendor, dist and node_modules are not reviewed.",
        ),
        Some(ReviewStatus::Closed) => (
            CheckConclusion::Success,
            "Not reviewed yet",
            "The pull request is closed or a draft. It is reviewed once it is open and ready.",
        ),
        Some(ReviewStatus::Waiting) => (
            CheckConclusion::Neutral,
            "Waiting for /review",
            "The author has no write access to this repository. Someone who has can start the review with a comment that says /review on a line of its own. This does not block the pull request.",
        ),
        Some(_) => (
            CheckConclusion::Success,
            "Reviewed",
            "The findings are on the pull request.",
        ),
        None => (
            CheckConclusion::Neutral,
            "Not reviewed",
            "The review could not be completed. This does not block the pull request.",
        ),
    }
}

/// Returns `None` when trying again cannot help or was tried often enough.
pub(crate) fn retry_wait(error: &anyhow::Error, attempts: i32) -> Option<Duration> {
    if let Some(wait) = limit_wait(error) {
        return Some(wait);
    }
    let past = usize::try_from(attempts).ok()?.checked_sub(1)?;
    let usual = Duration::from_secs(*RETRY_WAITS.get(past)?);
    if let Some(missing) = error.downcast_ref::<MissingModel>() {
        return missing.can_recover().then_some(usual);
    }
    if error.is::<AccountNotAllowed>() {
        return None;
    }
    if error.is::<EditedPrompts>() {
        // Once more, because it can be chance. More often would only cost more.
        return (attempts < 2).then_some(usual);
    }
    if let Some(error) = error.downcast_ref::<GitHubError>() {
        return match error {
            GitHubError::RateLimited { wait } => Some(usual.max(*wait)),
            error => error.is_transient().then_some(usual),
        };
    }
    if let Some(error) = model_error(error) {
        let asked = error.retry_after().unwrap_or_default().min(MAX_MODEL_WAIT);
        let usual = match error {
            LlmError::OutOfCredit { .. } => Duration::from_secs(LONGEST_WAIT),
            _ => usual,
        };
        return error.can_recover().then_some(usual.max(asked));
    }
    Some(usual)
}

fn model_error(error: &anyhow::Error) -> Option<&LlmError> {
    match error.downcast_ref()? {
        ReviewError::Model(error) => Some(error),
        ReviewError::NothingToReview | ReviewError::EditedPrompt(_) => None,
    }
}

/// How long the work has to wait until a reached spending limit is reset.
pub(crate) fn limit_wait(error: &anyhow::Error) -> Option<Duration> {
    until_limit_resets(error, OffsetDateTime::now_utc())
}

/// How long a reached spending limit still lasts. Returns `None` for any other error.
fn until_limit_resets(error: &anyhow::Error, now: OffsetDateTime) -> Option<Duration> {
    let today = now.replace_time(Time::MIDNIGHT);
    let next = match model_error(error)? {
        LlmError::DailyLimit { .. }
        | LlmError::ProviderLimit {
            period: LimitPeriod::Day,
            ..
        } => today + time::Duration::DAY,
        LlmError::ProviderLimit {
            period: LimitPeriod::Month,
            ..
        } => {
            let days = now.month().length(now.year()) - now.day() + 1;
            today + time::Duration::days(days.into())
        }
        _ => return None,
    };
    Some((next - now).unsigned_abs())
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::GatewayKind;

    use super::*;

    fn total_wait(error: &anyhow::Error) -> Duration {
        (1..=MAX_ATTEMPTS)
            .filter_map(|attempt| retry_wait(error, attempt))
            .sum()
    }

    #[test]
    fn an_outage_of_an_hour_is_survived_and_a_lasting_problem_ends_at_once() {
        let limited = GitHubError::RateLimited {
            wait: Duration::ZERO,
        };
        let hour = Duration::from_secs(60 * 60);
        assert!(total_wait(&limited.into()) > hour);
        assert!(total_wait(&anyhow::anyhow!("the database is away")) > hour);
        let lasting = ReviewError::Model(LlmError::NoGateway);
        assert_eq!(total_wait(&lasting.into()), Duration::ZERO);
        let unpaid = ReviewError::Model(LlmError::OutOfCredit {
            gateway: GatewayKind::OpenRouter.into(),
            message: String::new(),
            retry_after: None,
        });
        assert!(total_wait(&unpaid.into()) > 3 * hour);
    }

    #[test]
    fn a_share_shrinks_to_the_code_that_is_held() {
        let full = REVIEW_MIB as usize;
        let cases = [
            (0, 0),
            (1, 1),
            (5 << 20, 5),
            ((5 << 20) + 1, 6),
            (full << 20, full),
            ((full + 1) << 20, full),
        ];
        for (held, kept) in cases {
            let memory = Reviewer::shared_memory();
            let room = Arc::clone(&memory).try_acquire_many_owned(REVIEW_MIB);
            let mut room = room.unwrap();
            give_back(&mut room, held);
            let free = memory.available_permits();
            assert_eq!((room.num_permits(), free), (kept, SHARED_MIB - kept));
        }
    }

    #[test]
    fn a_reached_daily_limit_waits_for_midnight_however_often_it_was_tried() {
        let wait = |error: LlmError, now| {
            until_limit_resets(&ReviewError::Model(error).into(), now).map(|wait| wait.as_secs())
        };
        let provider = |period| LlmError::ProviderLimit {
            gateway: GatewayKind::OpenRouter.into(),
            limit_usd: 1.0,
            period,
            may_use_backup: false,
        };
        // 90 seconds before 4 January, February 27 of a leap year, and New Year's Eve.
        let now = OffsetDateTime::UNIX_EPOCH + Duration::from_secs(86_400 * 3 - 90);
        assert_eq!(wait(LlmError::DailyLimit { limit_usd: 1.0 }, now), Some(90));
        assert_eq!(wait(provider(LimitPeriod::Day), now), Some(90));
        assert_eq!(
            wait(provider(LimitPeriod::Month), now),
            Some(28 * 86_400 + 90)
        );
        let now = time::macros::datetime!(2028-02-27 12:00 UTC);
        assert_eq!(wait(provider(LimitPeriod::Month), now), Some(5 * 43_200));
        let now = time::macros::datetime!(2026-12-31 23:59 UTC);
        assert_eq!(wait(provider(LimitPeriod::Month), now), Some(60));
        assert_eq!(wait(LlmError::NoGateway, now), None);
        let limit = || ReviewError::Model(LlmError::DailyLimit { limit_usd: 1.0 }).into();
        assert!(retry_wait(&limit(), MAX_ATTEMPTS).is_some());
        let own = ReviewError::Model(LlmError::ReviewLimit { limit_usd: 1.0 });
        assert_eq!(retry_wait(&own.into(), 1), None);
    }

    #[test]
    fn a_requested_wait_is_respected() {
        let limited = GitHubError::RateLimited {
            wait: Duration::from_secs(2_000),
        };
        let wait = retry_wait(&limited.into(), 1);
        assert_eq!(wait, Some(Duration::from_secs(2_000)));
    }
}

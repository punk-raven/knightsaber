use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use futures_util::{StreamExt, TryStreamExt, future, stream};
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::knowledge::Repository;
use knightsaber_engine::{
    ChangedFile, Codebase, Crew, CustomPrompt, FinderMemory, Fingerprint, NotReviewed, PromptGap,
    PullRequest, ReviewError, ReviewOptions, SkippedFile, SourceFile, review,
};
use knightsaber_github::{
    ArchiveError, ArchiveLimits, Author, BranchFile, CheckConclusion, CheckRunId, GitHubError,
    InstallationId, PatchFile, PullRequestInfo, RepoClient, RepoName, ReviewComment,
};
use knightsaber_llm::{
    CallStep, GatewayConfig, HttpClient, LimitPeriod, LlmError, ModelClient, PromptId,
};
use sqlx::PgPool;
use time::{OffsetDateTime, Time};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::accounts::AllowedAccounts;
use crate::calls::{AttemptLog, Work};
use crate::github_app::GitHubLink;
use crate::knowledge::{KnowledgeStore, rules_for_review};
use crate::open::{add_repeated, still_open};
use crate::prompts::PromptNames;
use crate::providers::{Provider, Providers};
use crate::publish::{
    COMMENT_MARKER, Draft, DraftFindings, links, outdated_note, remove_nul, review_marker,
};
use crate::queue::{
    Failure, FileVersions, History, Job, NewReview, Queue, ReviewStatus, Unsettled,
};
use crate::record::{self, StoredFinding};
use crate::settings::{MissingModel, Mode, Settings, SettingsStore};
use crate::spending::Spending;
use crate::summary::{Links, Report, SUMMARY_MARKER};

pub(crate) const LEASE: Duration = Duration::from_secs(120);
const LEASE_CHECK: Duration = Duration::from_secs(15);
/// Seconds to wait after each failed attempt. Together they outlast an outage of an hour.
const RETRY_WAITS: [u64; 7] = [30, 60, 120, 240, 480, 960, LONGEST_WAIT];
/// Used every time while credit is missing, because someone has to notice and pay first.
const LONGEST_WAIT: u64 = 1_800;
/// A longer pause that a model provider asks for can only be a mistake.
const MAX_MODEL_WAIT: Duration = Duration::from_secs(60 * 60);
pub(crate) const MAX_ATTEMPTS: i32 = RETRY_WAITS.len() as i32 + 1;
const PARALLEL_DOWNLOADS: usize = 8;
/// Keeps one huge pull request from using up the hourly GitHub quota. Other files show less context.
const MAX_DOWNLOADS: usize = 300;
/// Read from the base branch only, because a pull request must not decide how it is reviewed.
const INSTRUCTIONS_PATH: &str = ".knightsaber/instructions.md";
const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;
/// The text of all changed files of one review. The rest is reviewed from the patches alone.
const DOWNLOADED_BYTES: usize = 16 << 20;
pub(crate) const CODEBASE_LIMITS: ArchiveLimits = ArchiveLimits {
    compressed_bytes: 128 << 20,
    unpacked_bytes: 512 << 20,
    file_bytes: 1 << 20,
    files: 20_000,
    kept_bytes: 32 << 20,
};
/// The most code that one review holds, and all running reviews together. A review waits for its
/// share before it downloads anything, and gives back at once what it does not need.
pub(crate) const REVIEW_MIB: u32 = ((CODEBASE_LIMITS.kept_bytes + DOWNLOADED_BYTES) >> 20) as u32;
const SHARED_MIB: usize = 4 * REVIEW_MIB as usize;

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
                    over_limit: until_limit_resets(&error, OffsetDateTime::now_utc()).is_some(),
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
        let settings = self.settings.load().await?;
        let repo = self
            .github
            .client()?
            .repo(InstallationId(job.installation_id), name)
            .await?;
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
        let repo = self
            .github
            .client()?
            .repo(InstallationId(job.installation_id), job.repo.parse()?)
            .await?;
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
        let history = self.queue.history(job, ReviewStatus::Saved).await?;
        match self.review(job, repo, settings, history, found).await? {
            Reviewed::Done(..) => Ok(Some(ReviewStatus::Saved)),
            Reviewed::Unchanged(..) => Ok(Some(ReviewStatus::Skipped)),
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
        let history = self.queue.history(job, ReviewStatus::Posted).await?;
        let draft = match self.queue.draft(job).await? {
            Some(draft) => draft,
            None => match self.review(job, repo, settings, history, found).await? {
                Reviewed::Done(draft) => *draft,
                Reviewed::Unchanged(open) => {
                    self.refresh_summary(job, repo, &open).await?;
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
            return Ok(Current::Yes(info));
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
            Current::Yes(info) => info,
            Current::No(status) => return Ok(Reviewed::Ended(status)),
        };
        if !job.approved && !self.is_trusted(repo, info.author.as_ref()).await? {
            return Ok(Reviewed::Ended(ReviewStatus::Waiting));
        }
        let prompts = settings.prompts.active_in(job.repo_id);
        let names: PromptNames = prompts
            .map(|prompt| (PromptId(prompt.id), prompt.name.clone()))
            .collect();
        let log = AttemptLog::start(
            self.pool.clone(),
            self.providers.clone(),
            Work::Review(job.id),
            job.claim,
            names.clone(),
        );
        let providers = self.providers.list().await?;
        let client = |step, gateways| {
            let budget = self.spending.budget(job.id, settings.limits, step);
            let client = ModelClient::new(self.http.clone(), gateways);
            client.with_budget(budget).with_log(Arc::clone(&log))
        };
        let crew = crew(settings, job.repo_id, &providers, client)?;

        let filter = ReviewFilter::new(&[])?;
        let mut listed = repo.changed_files(job.number).await?;
        let unlisted = info.changed_files.saturating_sub(listed.len());
        let skipped: Vec<SkippedFile> = listed
            .extract_if(.., |file| !filter.keeps(&file.diff))
            .map(|file| file.diff.into())
            .collect();
        let versions: FileVersions = listed
            .iter()
            .filter(|file| !file.version.is_empty())
            .map(|file| (file.diff.path.clone(), file.version.clone()))
            .collect();
        let is_reviewed = |path: &String| {
            let version = versions.get(path);
            version.is_some() && history.reviewed_files.get(path) == version
        };
        if listed.iter().all(|file| is_reviewed(&file.diff.path)) {
            let open = still_open(history.listed, &[], is_reviewed);
            return Ok(Reviewed::Unchanged(open));
        }
        let mut room = Arc::clone(&self.memory)
            .acquire_many_owned(REVIEW_MIB)
            .await?;
        let mut notes = Vec::new();
        let docs = settings.docs;
        let changed = listed.iter().filter(|file| !is_reviewed(&file.diff.path));
        let whole = docs.needs_whole_repository(changed.map(|file| file.diff.path.as_str()));
        let (files, instructions, codebase, rules) = future::try_join4(
            download(repo, listed, |file| is_reviewed(&file.diff.path)),
            repo.branch_file(&job.base_ref, INSTRUCTIONS_PATH, MAX_INSTRUCTIONS_BYTES),
            async { Ok(fetch_codebase(repo, &job.head_sha, whole).await) },
            async { Ok(rules_for_review(&self.knowledge, repo, job).await) },
        )
        .await?;
        let codebase = codebase.unwrap_or_else(|error| {
            let error = format!("{:#}", anyhow::Error::from(error));
            tracing::warn!(error, "reviewing without the rest of the repository");
            notes.push(format!(
                "Reviewed without the rest of the repository: {error}."
            ));
            Codebase::default()
        });
        let instructions = match instructions {
            BranchFile::Text(text) => text.trim().to_owned(),
            BranchFile::Missing => String::new(),
            BranchFile::Unusable => {
                notes.push(format!(
                    "{INSTRUCTIONS_PATH} was ignored, because it is over {} KB or not text.",
                    MAX_INSTRUCTIONS_BYTES / 1024
                ));
                String::new()
            }
        };
        let texts = files.iter().filter_map(|file| file.content.as_ref());
        let held = codebase.size() + texts.map(String::len).sum::<usize>();
        drop(room.split(room.num_permits().saturating_sub(held.div_ceil(1 << 20))));
        let pull_request = PullRequest {
            title: info.title,
            description: info.description,
            files,
            skipped,
            codebase,
        };
        // A minor finding whose code has changed may be reported again.
        let mut open = still_open(history.listed, &pull_request.files, is_reviewed);
        let mut already_reported: HashSet<Fingerprint> = history.reported.keys().cloned().collect();
        already_reported.extend(open.iter().map(|finding| finding.fingerprint.clone()));
        let options = ReviewOptions {
            instructions,
            rules,
            already_reported,
            docs,
            summarize: settings.is_on(CallStep::Summarize),
            ..ReviewOptions::default()
        };
        let mut review = match review(&crew, &options, &pull_request, found).await {
            Ok(review) => review,
            Err(ReviewError::NothingToReview) => {
                return Ok(Reviewed::Unchanged(open));
            }
            Err(error) => return Err(error.into()),
        };
        remove_nul(&mut review);
        if unlisted > 0 {
            review.not_reviewed.push(NotReviewed {
                path: format!("{unlisted} more files"),
                reason: "GitHub does not list them",
            });
        }
        let unchecked = review.unchecked.iter();
        notes.extend(unchecked.map(|NotReviewed { path, reason }| {
            format!("{path} was not compared with the code: {reason}.")
        }));
        let gaps: Vec<String> = review
            .prompt_gaps
            .iter()
            .map(|gap| prompt_gap(gap, &names))
            .collect();
        notes.extend_from_slice(&gaps);
        let covered = versions
            .iter()
            .filter(|(path, _)| is_reviewed(path) || review.reviewed.contains(path))
            .map(|(path, version)| (path.clone(), version.clone()))
            .collect();
        let files = &pull_request.files;
        add_repeated(&mut open, history.reported, &review.repeated, files);
        let findings = record::findings(&review, files, &options.rules, &names, open);
        let unread_files = pull_request.skipped.len();
        let report = Report::new(&review, &job.head_sha, info.changed_files, unread_files)
            .with_prompt_gaps(gaps);
        let draft = Draft::new(&review, report, findings, &self.github.look());
        // Nothing is posted in silent mode, so nothing has to be kept for it.
        let to_post = (settings.mode == Mode::Live).then_some(&draft);
        self.queue
            .record(job, &review, &draft.open, &covered, &notes, to_post)
            .await?;
        Ok(Reviewed::Done(Box::new(draft)))
    }

    async fn publish(&self, job: &Job, repo: &RepoClient, draft: &Draft) -> Result<()> {
        let summary = self.publish_summary(job, repo, draft, &Links::new()).await;
        if let Some(findings) = &draft.findings {
            if let Err(error) = &summary {
                let error = format!("{error:#}");
                tracing::warn!(error, "could not post the summary");
            }
            post_findings(job, repo, findings, summary.is_ok()).await?;
        } else {
            summary?;
        }
        // The review is already posted, so what goes wrong from here on must not mark it as failed.
        if let Err(error) = self.follow_up(job, repo, draft).await {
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
        let note = outdated_note(&job.head_sha);
        repo.note_outdated_comments(&comments, COMMENT_MARKER, &note)
            .await?;
        linked
    }

    /// Files can leave a pull request without anything new to review, and take findings with them.
    async fn refresh_summary(
        &self,
        job: &Job,
        repo: &RepoClient,
        open: &[StoredFinding],
    ) -> Result<()> {
        if let Some((comment, Some(report))) = self.queue.summary_comment(job).await? {
            let comments = repo.marked_line_comments(job.number, COMMENT_MARKER).await;
            let links = comments
                .map(|comments| links(&comments))
                .unwrap_or_default();
            repo.edit_comment(comment, &report.render(open, &links, &self.github.look()))
                .await?;
        }
        Ok(())
    }

    async fn publish_summary(
        &self,
        job: &Job,
        repo: &RepoClient,
        draft: &Draft,
        links: &Links,
    ) -> Result<()> {
        let text = draft.report.render(&draft.open, links, &self.github.look());
        let known = match self.queue.summary_comment(job).await? {
            Some((comment, ..)) => Some(comment),
            // GitHub may have accepted a summary whose number never arrived here.
            None => repo.marked_comment(job.number, SUMMARY_MARKER).await?,
        };
        let comment = match known {
            Some(comment) if repo.edit_comment(comment, &text).await? => comment,
            _ => repo.post_comment(job.number, &text).await?,
        };
        self.queue
            .remember_summary_comment(job, comment, &draft.report)
            .await?;
        Ok(())
    }
}

async fn post_findings(
    job: &Job,
    repo: &RepoClient,
    findings: &DraftFindings,
    has_summary: bool,
) -> Result<(), GitHubError> {
    let marker = review_marker(job.id, &job.head_sha);
    let post = async |comments: &[ReviewComment], has_comments| {
        let body = findings.body(has_comments, has_summary, &marker);
        repo.post_review(job.number, &job.head_sha, &body, comments)
            .await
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
    if !error.is_refusal() && matches!(repo.has_marked_review(job.number, &marker).await, Ok(true))
    {
        return Ok(());
    }
    Err(error)
}

/// Finds out who does what. The search, the checks and the summary need a model. Everything else is
/// left out without one, and the review says so.
fn crew(
    settings: &Settings,
    repo_id: i64,
    providers: &[Provider],
    client: impl Fn(CallStep, Vec<GatewayConfig>) -> ModelClient,
) -> Result<Crew, MissingModel> {
    let needed = |step| {
        let gateways = settings.gateways(step, providers)?;
        Ok(client(step, gateways))
    };
    let left_out = |step| client(step, settings.models(step).usable(providers));
    let summarizer = if settings.is_on(CallStep::Summarize) {
        needed(CallStep::Summarize)?
    } else {
        left_out(CallStep::Summarize)
    };
    let mut crew = Crew::new(
        needed(CallStep::Find)?,
        needed(CallStep::Verify)?,
        summarizer,
    )
    .with_model(CallStep::Sort, needed(CallStep::Sort)?);
    for step in [
        CallStep::ExtractRules,
        CallStep::SearchRules,
        CallStep::JudgeRules,
        CallStep::DoubtBreaks,
        CallStep::WeighRules,
        CallStep::CheckComments,
        CallStep::DoubtComments,
    ] {
        crew = crew.with_model(step, left_out(step));
    }
    let custom = settings.prompts.active_in(repo_id).filter_map(|prompt| {
        Some(CustomPrompt {
            id: PromptId(prompt.id),
            text: prompt.text.clone(),
            files: prompt.files()?,
            model: client(CallStep::Custom, prompt.models.usable(providers)),
        })
    });
    Ok(crew
        .with_prompts(settings.prompts.texts())
        .with_custom(custom.collect()))
}

/// Says what a custom prompt did not look at.
fn prompt_gap(gap: &PromptGap, names: &PromptNames) -> String {
    let name = names.get(&gap.prompt).map_or("", String::as_str);
    let files = if gap.files == 1 { "file" } else { "files" };
    format!(
        "The prompt \"{name}\" did not look at {} {files}: {}.",
        gap.files, gap.reason
    )
}

fn check_id(job: &Job) -> String {
    format!("review-{}", job.id)
}

enum Current {
    Yes(PullRequestInfo),
    No(ReviewStatus),
}

enum Reviewed {
    Done(Box<Draft>),
    /// Nothing new has to be reviewed. These findings are still open.
    Unchanged(Vec<StoredFinding>),
    Ended(ReviewStatus),
}

/// Reads the code around the change, so that the review can look up definitions and callers.
/// Changed rules can be about the `whole` repository, but a review does not fail for them.
async fn fetch_codebase(
    repo: &RepoClient,
    commit: &str,
    whole: bool,
) -> Result<Codebase, ArchiveError> {
    let mut files = Err(ArchiveError::TooLarge);
    if whole && let Ok(filter) = ReviewFilter::new(&[]) {
        let is_wanted = move |path: &str| Codebase::reads(path) || Repository::reads(path, &filter);
        files = repo.source_files(commit, CODEBASE_LIMITS, is_wanted).await;
    }
    if matches!(files, Err(ArchiveError::TooLarge)) {
        let reading = repo.source_files(commit, CODEBASE_LIMITS, Codebase::reads);
        files = reading.await;
    }
    let files = files?;
    let files = files.into_iter().map(|file| SourceFile {
        path: file.path,
        content: file.content,
    });
    tokio::task::spawn_blocking(|| Codebase::new(files))
        .await
        .map_err(|error| ArchiveError::Unreadable(error.into()))
}

/// Fetches the full text of the files that need a review.
async fn download(
    repo: &RepoClient,
    files: Vec<PatchFile>,
    is_reviewed: impl Fn(&PatchFile) -> bool,
) -> Result<Vec<ChangedFile>, GitHubError> {
    let mut downloads_left = MAX_DOWNLOADS;
    let bytes_left = &AtomicUsize::new(DOWNLOADED_BYTES);
    stream::iter(files)
        .map(|file| {
            let already_reviewed = is_reviewed(&file);
            let wanted = !already_reviewed && !file.blob_sha.is_empty() && downloads_left > 0;
            downloads_left -= usize::from(wanted);
            async move {
                Ok(ChangedFile {
                    content: if wanted && bytes_left.load(Ordering::Relaxed) > 0 {
                        repo.file_content(&file.blob_sha).await?
                    } else {
                        None
                    },
                    diff: file.diff,
                    already_reviewed,
                })
            }
        })
        .buffered(PARALLEL_DOWNLOADS)
        // In the order of the list, so that a retry shows the model the same.
        .map_ok(|mut file| {
            let size = file.content.as_ref().map_or(0, String::len);
            let left = bytes_left.load(Ordering::Relaxed).checked_sub(size);
            bytes_left.store(left.unwrap_or_default(), Ordering::Relaxed);
            file.content = file.content.filter(|_| left.is_some());
            file
        })
        .try_collect()
        .await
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

fn failed_check(error: &anyhow::Error) -> CheckResult {
    match model_error(error) {
        Some(LlmError::OutOfCredit { .. }) => NO_CREDIT,
        Some(LlmError::ReviewLimit { .. }) => OVER_REVIEW_LIMIT,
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
            "No reviewable code changed since the last review.",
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
    if let Some(wait) = until_limit_resets(error, OffsetDateTime::now_utc()) {
        return Some(wait);
    }
    let past = usize::try_from(attempts).ok()?.checked_sub(1)?;
    let usual = Duration::from_secs(*RETRY_WAITS.get(past)?);
    if error.is::<MissingModel>() || error.is::<AccountNotAllowed>() {
        return None;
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
        ReviewError::NothingToReview => None,
    }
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
            gateway: GatewayKind::OpenRouter,
            message: String::new(),
            retry_after: None,
        });
        assert!(total_wait(&unpaid.into()) > 3 * hour);
    }

    #[test]
    fn a_reached_daily_limit_waits_for_midnight_however_often_it_was_tried() {
        let wait = |error: LlmError, now| {
            until_limit_resets(&ReviewError::Model(error).into(), now).map(|wait| wait.as_secs())
        };
        let provider = |period| LlmError::ProviderLimit {
            gateway: GatewayKind::OpenRouter,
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

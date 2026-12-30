use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::knowledge::{LeftOut, Repository, RuleFiles, Unwritten};
use knightsaber_engine::{Crew, SourceFile};
use knightsaber_github::RepoName;
use knightsaber_llm::{LlmError, ModelClient};
use tokio_util::sync::CancellationToken;

use super::guides::{GuideTexts, GuideVersions};
use super::store::{KnowledgeStore, Outline, ReadingJob, ReadingKind};
use crate::calls::{Payer, Work};
use crate::panics::without_message;
use crate::prompts::explained;
use crate::queue::Failure;
use crate::reviewer::{
    AccountNotAllowed, CODEBASE_LIMITS, LEASE, REVIEW_MIB, Reviewer, give_back, lose_lease,
    retry_wait,
};
use crate::settings::MissingModel;
use crate::spending::LeftBy;

/// Also how long a cancelled reading can go on.
const LEASE_CHECK: Duration = Duration::from_secs(5);

/// Reads the rules of one repository after the other, and looks for unwritten ones.
pub(crate) struct Reader {
    pub store: KnowledgeStore,
    /// Readings use the same accounts, limits and share of memory as reviews.
    pub reviewer: Arc<Reviewer>,
}

impl Reader {
    /// Works on one queued reading. Returns false when there is none.
    ///
    /// What is saved when the server stops is not read again, so nothing has to be waited for.
    pub async fn work_on_next(&self, stop: &CancellationToken) -> Result<bool> {
        let Some(job) = self.store.claim(LEASE).await? else {
            return Ok(false);
        };
        let left_by = LeftBy {
            reading: Some(job.id),
            ..LeftBy::default()
        };
        self.reviewer.spending.take_over(left_by).await;
        self.work(&job, stop).await?;
        Ok(true)
    }

    #[tracing::instrument(skip_all, fields(reading = job.id, repo = job.repo))]
    async fn work(&self, job: &ReadingJob, stop: &CancellationToken) -> sqlx::Result<()> {
        tracing::info!("reading the rules");
        let result = tokio::select! {
            result = self.read(job) => result,
            () = lose_lease(LEASE_CHECK, || self.store.renew(job, LEASE)) => {
                tracing::info!("the reading was cancelled");
                return Ok(());
            }
            () = stop.cancelled() => return self.store.release(job).await,
        };
        match result {
            Ok(()) => {
                tracing::info!("the rules were read");
                Ok(())
            }
            Err(error) => {
                let message = format!("{error:#}");
                tracing::warn!(error = message, "could not read the rules");
                let failure = Failure {
                    error: &message,
                    retry_in: retry_wait(&error, job.attempts),
                    was_refused: false,
                    over_limit: false,
                };
                self.store.fail(job, failure).await
            }
        }
    }

    async fn read(&self, job: &ReadingJob) -> Result<()> {
        let Reviewer {
            accounts,
            github,
            settings,
            providers,
            spending,
            http,
            memory,
            ..
        } = &*self.reviewer;
        let name: RepoName = job.repo.parse()?;
        if !accounts.allows_repo(&name) {
            return Err(AccountNotAllowed(name.owner().to_owned()).into());
        }
        // In this order, a model that was replaced meanwhile is never asked for at a provider that
        // is off by now.
        let providers_on = providers.list().await?;
        let settings = settings.load_for(job.repo_id).await?;
        let budget = spending.reading_budget(job.id, job.limit_usd, settings.limits);
        let payer = Payer::Work(Work::Reading(job.id));
        let log = self
            .reviewer
            .call_log(&providers_on, payer, job.claim, &settings);
        let client = |step| -> Result<ModelClient, MissingModel> {
            let gateways = settings.gateways(step, &providers_on)?;
            Ok(ModelClient::new(http.clone(), gateways)
                .with_budget(Arc::clone(&budget))
                .with_log(Arc::clone(&log)))
        };
        // The others do not run, so nothing is missing when they have no model.
        let steps = job.kind.steps();
        let mut crew = Crew::from(client(steps[0])?);
        for step in steps {
            crew = crew.with_model(*step, client(*step)?);
        }
        let crew = crew.with_prompts(settings.prompts.texts());

        let repo = github.repo(job.installation_id, name).await?;
        let Some(commit) = repo.default_commit().await? else {
            match job.kind {
                ReadingKind::Written => {
                    let nothing = RuleFiles::default();
                    let outline = Outline::default();
                    let guides = GuideVersions::default();
                    self.store.finish(job, &nothing, &outline, &guides).await?;
                }
                ReadingKind::Unwritten => {
                    let nothing = Unwritten::default();
                    self.store.finish_search(job, "", &nothing, None).await?;
                }
            }
            return Ok(());
        };
        let commit = self.store.pin_commit(job, &commit).await?;
        let mut room = Arc::clone(memory).acquire_many_owned(REVIEW_MIB).await?;
        let filter = ReviewFilter::new(&[])?;
        let files = repo
            .source_files(&commit, CODEBASE_LIMITS, move |path| {
                Repository::reads(path, &filter)
            })
            .await?;
        let files = files.into_iter().map(|file| SourceFile {
            path: file.path,
            content: file.content,
        });
        let files: Vec<SourceFile> = files.collect();
        let mut texts = GuideTexts::default();
        if job.kind == ReadingKind::Written {
            texts = self.store.guide_texts(job).await?;
        }
        let GuideTexts { versions, guides } = texts;
        let held = files.iter().map(|file| file.content.len()).sum::<usize>()
            + guides.iter().map(|guide| guide.text.len()).sum::<usize>();
        let read = || Repository::new(files).with_guides(guides);
        let repository = tokio::task::spawn_blocking(read)
            .await
            .map_err(|error| without_message(&error))
            .context("could not look through the repository")?;
        // Only now, because looking through it takes the most memory.
        give_back(&mut room, held);

        match job.kind {
            ReadingKind::Written => self.read_written(job, &crew, &repository, &versions).await,
            ReadingKind::Unwritten => self.find_unwritten(job, &crew, &repository, &commit).await,
        }
    }

    async fn find_unwritten(
        &self,
        job: &ReadingJob,
        crew: &Crew,
        repository: &Repository,
        commit: &str,
    ) -> Result<()> {
        let known = self.store.known_rules(job).await?;
        let found = repository.find_unwritten(crew, &known).await;
        let explained = |error| explained(&crew.prompts, job.kind.steps(), error);
        let mut found = found.map_err(explained)?;
        let failure = found.failed_by.take().map(explained);
        for (rule, reason) in &found.dropped {
            tracing::debug!(rule, reason, "an unwritten rule did not hold");
        }
        let failure = match failure {
            // Nothing is lost by trying again.
            Some(error) if found.rules.is_empty() => return Err(error),
            Some(error) => {
                let message = format!("{error:#}");
                tracing::warn!(error = message, "not every unwritten rule was checked");
                Some(message)
            }
            None => None,
        };
        let cut_short = found.stopped_by.as_ref().map(explain).or(failure);
        let cut_short = cut_short.as_deref();
        self.store
            .finish_search(job, commit, &found, cut_short)
            .await?;
        Ok(())
    }

    async fn read_written(
        &self,
        job: &ReadingJob,
        crew: &Crew,
        repository: &Repository,
        guides: &GuideVersions,
    ) -> Result<()> {
        let known = self.store.known_blocks(job).await?;
        let open = self.store.open_claims(job).await?;
        let mut outline = Outline::default();
        let mut parts = std::pin::pin!(repository.read(crew, &known, &open));
        let mut waiting = VecDeque::new();
        loop {
            let next = match waiting.pop_front() {
                Some(part) => Some(part),
                None => parts.next().await,
            };
            let Some(part) = next else { break };
            // Reviews and readings fail in the same ways, and wait in the same way.
            let part = part.map_err(|error| explained(&crew.prompts, job.kind.steps(), error))?;
            // The other parts go on meanwhile. One that stands still could hold the lock that every
            // model call of this server needs.
            let is_saved = {
                let mut save = std::pin::pin!(self.store.save_part(job, &part));
                loop {
                    tokio::select! {
                        saved = &mut save => break saved?,
                        Some(other) = parts.next() => waiting.push_back(other),
                    }
                }
            };
            if !is_saved {
                return Ok(());
            }
            outline
                .left_out
                .extend(part.unread.into_iter().map(|path| LeftOut {
                    path,
                    reason: "the spending limit was reached before it was read".into(),
                }));
            if let Some(limit) = part.stopped_by {
                outline.cut_short = Some(explain(&limit));
            }
        }
        self.store
            .finish(job, repository.rule_files(), &outline, guides)
            .await?;
        Ok(())
    }
}

fn explain(limit: &LlmError) -> String {
    match limit {
        LlmError::ReviewLimit { limit_usd } => format!(
            "The limit of ${limit_usd:.2} for one reading was reached, or is too low for a single \
             call."
        ),
        LlmError::DailyLimit { limit_usd } => {
            format!("The daily spending limit of ${limit_usd:.2} was reached.")
        }
        LlmError::ProviderLimit {
            gateway,
            limit_usd,
            period,
            ..
        } => format!("The limit of ${limit_usd:.2} a {period} for {gateway} was reached."),
        other => other.to_string(),
    }
}

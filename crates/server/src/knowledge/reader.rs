use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::knowledge::{LeftOut, Repository, RuleFiles};
use knightsaber_engine::{Crew, SourceFile};
use knightsaber_github::{InstallationId, RepoName};
use knightsaber_llm::{CallStep, LlmError, ModelClient};
use tokio_util::sync::CancellationToken;

use super::store::{KnowledgeStore, Outline, ReadingJob};
use crate::calls::{AttemptLog, Payer, Work};
use crate::panics::without_message;
use crate::prompts::explained;
use crate::queue::Failure;
use crate::reviewer::{
    AccountNotAllowed, CODEBASE_LIMITS, LEASE, REVIEW_MIB, Reviewer, retry_wait,
};
use crate::settings::MissingModel;
use crate::steps::StepGroup;

/// Also how long a cancelled reading can go on.
const LEASE_CHECK: Duration = Duration::from_secs(5);

/// Reads the rules of one repository after the other.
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
        self.work(&job, stop).await?;
        Ok(true)
    }

    #[tracing::instrument(skip_all, fields(reading = job.id, repo = job.repo))]
    async fn work(&self, job: &ReadingJob, stop: &CancellationToken) -> sqlx::Result<()> {
        tracing::info!("reading the rules");
        let result = tokio::select! {
            result = self.read(job) => result,
            () = self.lose_lease(job) => {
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

    /// Resolves when the reading was cancelled or taken over.
    async fn lose_lease(&self, job: &ReadingJob) {
        let mut check = tokio::time::interval(LEASE_CHECK);
        loop {
            check.tick().await;
            match self.store.renew(job, LEASE).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => tracing::warn!(%error, "could not renew the lease"),
            }
        }
    }

    async fn read(&self, job: &ReadingJob) -> Result<()> {
        let Reviewer {
            pool,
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
        let settings = settings.load_for(job.repo_id).await?;
        let providers_on = providers.list().await?;
        let budget = spending.reading_budget(job.id, job.limit_usd, settings.limits);
        let log = AttemptLog::start(
            pool.clone(),
            providers.clone(),
            Payer::Work(Work::Reading(job.id)),
            job.claim,
            settings.prompts.used(),
        );
        let client = |step| -> Result<ModelClient, MissingModel> {
            let gateways = settings.gateways(step, &providers_on)?;
            Ok(ModelClient::new(http.clone(), gateways)
                .with_budget(Arc::clone(&budget))
                .with_log(Arc::clone(&log)))
        };
        let mut crew = Crew::from(client(CallStep::ExtractRules)?);
        for step in StepGroup::Knowledge.steps() {
            crew = crew.with_model(*step, client(*step)?);
        }
        let crew = crew.with_prompts(settings.prompts.texts());

        let repo = github
            .client()?
            .repo(InstallationId(job.installation_id), name)
            .await?;
        let Some(commit) = repo.default_commit().await? else {
            let nothing = RuleFiles::default();
            self.store
                .finish(job, &nothing, &Outline::default())
                .await?;
            return Ok(());
        };
        let commit = self.store.pin_commit(job, &commit).await?;
        let _room = Arc::clone(memory).acquire_many_owned(REVIEW_MIB).await?;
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
        let files = files.collect();
        let repository = tokio::task::spawn_blocking(|| Repository::new(files))
            .await
            .map_err(|error| without_message(&error))
            .context("could not look through the repository")?;

        let known = self.store.known_blocks(job).await?;
        let open = self.store.open_claims(job).await?;
        let mut outline = Outline::default();
        let mut parts = std::pin::pin!(repository.read(&crew, &known, &open));
        while let Some(part) = parts.next().await {
            // Reviews and readings fail in the same ways, and wait in the same way.
            let part = part
                .map_err(|error| explained(&crew.prompts, StepGroup::Knowledge.steps(), error))?;
            if !self.store.save_part(job, &part).await? {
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
            .finish(job, repository.rule_files(), &outline)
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

//! Finds pull requests whose webhook never arrived, for example while the server was down.

use std::sync::Arc;

use knightsaber_github::{GitHubApp, GitHubError, Installation, InstalledRepo, REPLY_EVENT};
use time::{Duration, OffsetDateTime};

use crate::accounts::AllowedAccounts;
use crate::answers::{Answers, Reply};
use crate::missing::MissingRepos;
use crate::proofs::{ProofRequest, ProofStore, asks_for_proof};
use crate::queue::{NewReview, Queue, Sweep};
use crate::requests::{Requests, ReviewRequest, asks_for_review};

const NOT_YET_REVIEWED: &str = "It was already open when this server began to look at the repository. \
     It is reviewed when a new commit arrives or someone with write access comments /review.";

#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchLimits {
    pub retention_days: u32,
    /// How many open pull requests the first search of an account may queue.
    pub first_start_reviews: usize,
}

pub(crate) struct CatchUp<'a> {
    pub github: &'a Arc<GitHubApp>,
    /// Whether the App is new and was not found on any repository yet.
    pub waits_for_install: bool,
    pub queue: &'a Queue,
    pub missing: &'a MissingRepos,
    pub accounts: &'a AllowedAccounts,
    pub requests: &'a Requests,
    pub proofs: &'a ProofStore,
    pub answers: &'a Answers,
    pub limits: SearchLimits,
}

struct Missed {
    review: NewReview,
    created_at: OffsetDateTime,
}

impl CatchUp<'_> {
    /// Warns about events that the App does not get. Without them, the search still finds things.
    pub async fn check_events(&self) {
        match self.github.events().await {
            Ok(events) => {
                for needed in ["pull_request", "issue_comment", REPLY_EVENT] {
                    if !events.iter().any(|event| event == needed) {
                        tracing::warn!(
                            event = needed,
                            "the GitHub App is not subscribed to this event, so what it reports \
                             is found up to an hour later"
                        );
                    }
                }
            }
            Err(error) => warn(error.into(), "could not read which events the App gets"),
        }
    }

    /// Returns whether an allowed account has the App, and what is kept about its repositories
    /// names this installation now.
    pub async fn run(&self) -> bool {
        let installations = match self.github.installations().await {
            Ok(installations) => installations,
            Err(error) => {
                warn(error.into(), "could not list the installations");
                return false;
            }
        };
        let is_usable = |installation: &Installation| {
            !installation.is_suspended() && self.accounts.allows(installation.account())
        };
        if self.waits_for_install && !installations.iter().any(is_usable) {
            // It says nothing about the repositories that the App before this one had.
            return false;
        }
        let ids: Vec<i64> = installations.iter().map(|own| own.id.0).collect();
        if let Err(error) = self.missing.see_installations(&ids).await {
            warn(error.into(), "could not note which accounts are missing");
        }
        let mut has_found = false;
        for installation in installations {
            if !is_usable(&installation) {
                continue;
            }
            match self.search(&installation).await {
                Ok(()) => has_found = true,
                Err(error) => warn(error, "could not finish looking for missed pull requests"),
            }
        }
        match self.missing.delete_gone().await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "deleted what was kept about missing repositories"),
            Err(error) => warn(
                error.into(),
                "could not delete what is kept about missing repositories",
            ),
        }
        has_found
    }

    async fn search(&self, installation: &Installation) -> anyhow::Result<()> {
        let mut repos = self.github.installed_repos(installation.id).await?;
        let ids: Vec<i64> = repos.iter().map(|repo| repo.id).collect();
        self.missing.see_repos(installation.id.0, &ids).await?;
        repos.retain(|repo| !repo.archived);
        let mut already_open = Vec::new();
        let mut first_searches = Vec::new();
        let mut result = Ok(());
        for sweep in self.queue.sweeps(installation, &repos).await? {
            let Some(repo) = repos.iter().find(|repo| repo.id == sweep.repo_id) else {
                continue;
            };
            let found = match self.missed(installation, repo, &sweep).await {
                Ok(found) => found,
                // The next round starts with the repositories that this one did not reach.
                Err(error) if is_rate_limit(&error) => {
                    result = Err(error);
                    break;
                }
                Err(error) => {
                    warn(error, "could not look for missed pull requests");
                    continue;
                }
            };
            if sweep.searched {
                for missed in found {
                    self.queue.push_missed(&missed.review).await?;
                }
                self.queue.finish_sweep(&sweep).await?;
            } else {
                already_open.extend(found);
                first_searches.push(sweep);
            }
        }
        self.queue_newest(already_open).await?;
        for sweep in first_searches {
            self.queue.finish_sweep(&sweep).await?;
        }
        result
    }

    /// Keeps the first start from reviewing everything that is open.
    async fn queue_newest(&self, mut already_open: Vec<Missed>) -> sqlx::Result<()> {
        already_open.sort_by_key(|missed| std::cmp::Reverse(missed.created_at));
        for (index, missed) in already_open.iter().enumerate() {
            if index < self.limits.first_start_reviews {
                self.queue.push_missed(&missed.review).await?;
            } else {
                self.queue
                    .add_waiting(&missed.review, NOT_YET_REVIEWED)
                    .await?;
            }
        }
        Ok(())
    }

    /// Lists pull requests that changed since the last search, and takes in requests for a review.
    async fn missed(
        &self,
        installation: &Installation,
        repo: &InstalledRepo,
        sweep: &Sweep,
    ) -> anyhow::Result<Vec<Missed>> {
        let updated = self
            .github
            .updated_pull_requests(installation.id, repo, sweep.since)
            .await?;
        // A comment changes its pull request too.
        if !updated.is_empty() {
            self.take_requests(installation, repo, sweep).await?;
            self.take_replies(installation, repo, sweep).await?;
        }
        let kept = Duration::days(self.limits.retention_days.into());
        let kept_since = OffsetDateTime::now_utc() - kept;
        let mut missed = Vec::new();
        for pull in updated.iter().filter(|pull| !pull.draft) {
            // It may have been a draft or closed when its proof was to start by itself.
            self.proofs.look_again(repo.id, pull.number).await?;
            // Its reviews may have been deleted by now, and a comment is enough to list it here.
            if pull.created_at < kept_since && !self.queue.knows(repo.id, pull.number).await? {
                continue;
            }
            missed.push(Missed {
                review: NewReview {
                    installation_id: installation.id.0,
                    repo_id: repo.id,
                    repo: repo.full_name.clone(),
                    number: pull.number,
                    head_sha: pull.head_sha().to_owned(),
                    base_ref: pull.base_ref().to_owned(),
                },
                created_at: pull.created_at,
            });
        }
        Ok(missed)
    }

    async fn take_replies(
        &self,
        installation: &Installation,
        repo: &InstalledRepo,
        sweep: &Sweep,
    ) -> anyhow::Result<()> {
        // Nobody waits for an answer to something older.
        let yesterday = OffsetDateTime::now_utc() - Duration::DAY;
        let since = sweep.comments_since.max(yesterday);
        let replies = self
            .github
            .new_replies(installation.id, repo, since)
            .await?;
        for reply in replies.into_iter().rev().filter(|reply| !reply.is_bot) {
            let reply = Reply::found(reply, installation.id.0, repo.id, &repo.full_name);
            self.answers.add(&reply).await?;
        }
        Ok(())
    }

    async fn take_requests(
        &self,
        installation: &Installation,
        repo: &InstalledRepo,
        sweep: &Sweep,
    ) -> anyhow::Result<()> {
        let comments = self
            .github
            .new_comments(installation.id, repo, sweep.comments_since)
            .await?;
        for comment in comments {
            if asks_for_proof(&comment.body) {
                self.proofs
                    .ask(&ProofRequest {
                        comment_id: comment.id,
                        installation_id: installation.id.0,
                        repo_id: repo.id,
                        repo: repo.full_name.clone(),
                        number: comment.number,
                        commenter: comment.author.clone(),
                    })
                    .await?;
            }
            if asks_for_review(&comment.body) {
                self.requests
                    .add(&ReviewRequest {
                        comment_id: comment.id,
                        installation_id: installation.id.0,
                        repo_id: repo.id,
                        repo: repo.full_name.clone(),
                        number: comment.number,
                        commenter: comment.author,
                    })
                    .await?;
            }
        }
        Ok(())
    }
}

fn is_rate_limit(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<GitHubError>(),
        Some(GitHubError::RateLimited { .. })
    )
}

fn warn(error: anyhow::Error, message: &str) {
    tracing::warn!(error = format!("{error:#}"), message);
}

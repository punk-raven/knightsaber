//! The check on the pull request that carries the name and the logo of an App.

use anyhow::Result;
use knightsaber_github::{CheckConclusion, CheckRunId, RepoClient};
use knightsaber_server::ReviewedOnce;
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The account behind the token of every workflow. GitHub shows a check for the workflow already.
const WORKFLOW: &str = "github-actions[bot]";

/// Starts a check when the token belongs to somebody else than the workflow. A review does not need
/// one, so the log says why there is none, and the run goes on.
pub(crate) async fn start(repo: &RepoClient, head_sha: &str, run_id: i64) -> Option<CheckRunId> {
    if repo.login() == Some(WORKFLOW) {
        return None;
    }
    match repo.start_check(head_sha, &format!("run-{run_id}")).await {
        Ok(check) => Some(check),
        Err(error) => {
            println!("There is no check of its own on the pull request: {error}.");
            None
        }
    }
}

/// Takes `None` for a run that was cancelled.
pub(crate) async fn finish(
    repo: &RepoClient,
    check: CheckRunId,
    result: Option<&Result<ReviewedOnce>>,
) {
    let (conclusion, title, text) = match result {
        None => (
            CheckConclusion::Cancelled,
            "Cancelled",
            "The run was cancelled before the review was done.",
        ),
        Some(Err(_)) => (
            CheckConclusion::Neutral,
            "Not reviewed",
            "The review could not be completed. The log of the workflow says why.",
        ),
        Some(Ok(ReviewedOnce::Posted { .. })) => (
            CheckConclusion::Success,
            "Reviewed",
            "The findings are on the pull request.",
        ),
        Some(Ok(ReviewedOnce::NothingToReview)) => (
            CheckConclusion::Success,
            "Nothing to review",
            "The pull request only changes files that are not reviewed, such as lock files, data, or code in folders like vendor, dist and node_modules. The log of the workflow names those with code.",
        ),
        Some(Ok(ReviewedOnce::Replaced)) => (
            CheckConclusion::Cancelled,
            "Replaced by a newer commit",
            "The pull request has changed in the meantime.",
        ),
        Some(Ok(ReviewedOnce::Closed)) => (
            CheckConclusion::Success,
            "Not reviewed yet",
            "The pull request is closed or a draft.",
        ),
    };
    if let Err(error) = repo.finish_check(check, conclusion, title, text).await {
        println!("The check on the pull request could not be finished: {error}.");
    }
}

/// Hears when GitHub cancels the run. It gives a program some seconds to end by itself.
pub(crate) struct Cancelled {
    interrupt: Signal,
    terminate: Signal,
}

impl Cancelled {
    /// Has to come before the check. Until then, a signal ends the program at once.
    pub fn listen() -> Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    pub async fn wait(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

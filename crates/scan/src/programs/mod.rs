//! Checks changed files with programs from elsewhere: Opengrep for insecure code and Trivy for
//! insecure setup files. Both are optional, and each run is a process of its own.
//!
//! The files are hostile input. A program sees only copies of them in a private folder, without the
//! environment of the server, and with firm limits. What it answers is input from outside too.

mod files;
mod patterns;
mod report;
mod room;
mod run;
mod setup;
#[cfg(test)]
mod tests;

use std::fmt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::FutureExt;
use knightsaber_core::diff::FileDiff;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::texts::FileTexts;
use run::Limits;

pub use report::{ProgramReport, Unseen, WhyUnseen};

/// Rules that a repository adds. Read it from the base branch only, because a pull request must not
/// decide how it is checked.
pub const OWN_RULES_PATH: &str = ".knightsaber/semgrep.yml";

/// How long a review waits for the runs of others.
const TURN_TIME: Duration = Duration::from_secs(120);

/// The programs on this server.
#[derive(Debug)]
pub struct Programs {
    opengrep: PathBuf,
    trivy: PathBuf,
    limits: Limits,
    /// One run at a time, because each can take a few hundred megabytes and a whole core.
    turn: Semaphore,
}

impl Programs {
    /// Nothing has to be at these paths.
    #[must_use]
    pub fn new(opengrep: impl Into<PathBuf>, trivy: impl Into<PathBuf>) -> Self {
        Self {
            opengrep: opengrep.into(),
            trivy: trivy.into(),
            limits: Limits::default(),
            turn: Semaphore::new(1),
        }
    }

    #[must_use]
    pub fn can_check_patterns(&self) -> bool {
        self.opengrep.is_file()
    }

    #[must_use]
    pub fn can_check_setup(&self) -> bool {
        self.trivy.is_file()
    }

    /// Looks for known insecure patterns in the changed code. `own_rules` are those of the
    /// repository.
    ///
    /// Like [`check_setup`](Self::check_setup), it never fails and ends within a few minutes. What
    /// went wrong is in the report.
    pub async fn check_patterns(
        &self,
        files: &[FileDiff],
        texts: &impl FileTexts,
        own_rules: Option<&str>,
    ) -> ProgramReport {
        if !self.can_check_patterns() {
            return ProgramReport::nothing(WhyUnseen::NotInstalled);
        }
        caught(patterns::check(self, files, texts, own_rules)).await
    }

    /// Looks for insecure settings in changed Dockerfiles and in changed files for Kubernetes,
    /// Terraform, CloudFormation and Azure.
    pub async fn check_setup(&self, files: &[FileDiff], texts: &impl FileTexts) -> ProgramReport {
        if !self.can_check_setup() {
            return ProgramReport::nothing(WhyUnseen::NotInstalled);
        }
        caught(setup::check(self, files, texts)).await
    }

    /// Does `work` while no other run is under way.
    async fn in_turn<T>(
        &self,
        work: impl Future<Output = Result<T, WhyUnseen>>,
    ) -> Result<T, WhyUnseen> {
        let Ok(Ok(_turn)) = timeout(TURN_TIME, self.turn.acquire()).await else {
            return Err(WhyUnseen::Busy);
        };
        work.await
    }
}

/// Keeps a bug here away from the review.
async fn caught(work: impl Future<Output = Result<ProgramReport, WhyUnseen>>) -> ProgramReport {
    // Nothing that a panic could leave half done is used again.
    let result = AssertUnwindSafe(work).catch_unwind().await;
    // What the panic says is left out, because it can quote the text that was read.
    let result = result.unwrap_or(Err(WhyUnseen::Failed));
    result.unwrap_or_else(|why| {
        tracing::warn!(?why, "a program did not check the changed files");
        ProgramReport::nothing(why)
    })
}

/// Notes in the log what went wrong. `error` must not quote a file.
fn failed(program: &Path, error: impl fmt::Display) -> WhyUnseen {
    tracing::warn!(program = %program.display(), %error, "a scanner failed");
    WhyUnseen::Failed
}

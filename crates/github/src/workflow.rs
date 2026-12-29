//! Starts, follows and stops runs of a workflow, and fetches what they leave behind.

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::{GitHubError, RepoClient};
use crate::pull_request::{Account, Author, CHECK_NAME, in_address};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub i64);

/// Acts on the workflows of one repository, with a token that can do nothing else.
pub struct WorkflowClient(pub(crate) RepoClient);

/// How a run is started. The workflow file comes from this branch.
#[derive(Debug, Clone, Copy)]
pub struct WorkflowStart<'a> {
    pub file: &'a str,
    pub branch: &'a str,
    /// A JSON object with a text for each input.
    pub inputs: &'a Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WorkflowRun {
    pub id: RunId,
    pub event: String,
    pub path: String,
    pub head_branch: Option<String>,
    /// The commit that the workflow file was taken from.
    pub head_sha: String,
    /// What `run-name` in the workflow file made of the inputs.
    #[serde(default)]
    pub display_title: String,
    pub status: RunStatus,
    pub conclusion: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    InProgress,
    Completed,
    /// Waits for a runner. GitHub has several names for that.
    #[serde(other)]
    Waiting,
}

/// A pull request with what decides whether its code may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedChange {
    pub title: String,
    pub description: String,
    pub head_sha: String,
    pub base_sha: String,
    pub is_open: bool,
    pub is_draft: bool,
    /// Missing when the account was deleted.
    pub author: Option<Author>,
    /// It comes from another repository, or from one that was deleted.
    pub is_fork: bool,
    pub default_branch: String,
}

/// What the checks of the repository say about a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    None,
    Running,
    Passed,
    Failed { count: usize },
}

impl WorkflowClient {
    /// Returns the new run, or nothing when GitHub started one without naming it.
    pub async fn start(&self, start: WorkflowStart<'_>) -> Result<Option<RunId>, GitHubError> {
        #[derive(Deserialize)]
        struct Started {
            workflow_run_id: RunId,
        }
        let path = format!("/actions/workflows/{}/dispatches", start.file);
        let request = self
            .0
            .request(Method::POST, &path)
            .json(&json!({"ref": start.branch, "inputs": start.inputs}));
        let response = self.0.send("starting the workflow", request).await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let started: Started = response.json().await?;
        Ok(Some(started.workflow_run_id))
    }

    pub async fn run(&self, run: RunId) -> Result<WorkflowRun, GitHubError> {
        let request = self
            .0
            .request(Method::GET, &format!("/actions/runs/{}", run.0));
        let response = self.0.send("reading a workflow run", request).await?;
        Ok(response.json().await?)
    }

    /// Finds a run by its title among the newest ones that were started by hand or by an App.
    pub async fn find_run(
        &self,
        file: &str,
        title: &str,
    ) -> Result<Option<WorkflowRun>, GitHubError> {
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<WorkflowRun>,
        }
        let request = self
            .0
            .request(Method::GET, &format!("/actions/workflows/{file}/runs"))
            .query(&[("event", "workflow_dispatch"), ("per_page", "50")]);
        let response = self.0.send("listing workflow runs", request).await?;
        let mut runs: Runs = response.json().await?;
        runs.workflow_runs.retain(|run| run.display_title == title);
        Ok(runs.workflow_runs.into_iter().next())
    }

    /// Asks a run to stop. It takes a while until it has.
    pub async fn cancel(&self, run: RunId, by_force: bool) -> Result<(), GitHubError> {
        let how = if by_force { "force-cancel" } else { "cancel" };
        let request = self
            .0
            .request(Method::POST, &format!("/actions/runs/{}/{how}", run.0));
        match self.0.send("stopping a workflow run", request).await {
            // It has ended already.
            Err(GitHubError::Rejected { status, .. }) if status == StatusCode::CONFLICT => Ok(()),
            result => result.map(drop),
        }
    }

    /// Downloads the archive that a run uploaded under this name. Returns nothing when there is
    /// none, and an empty archive when it is larger than allowed.
    pub async fn artifact(
        &self,
        run: RunId,
        name: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, GitHubError> {
        #[derive(Deserialize)]
        struct Artifacts {
            artifacts: Vec<Artifact>,
        }
        #[derive(Deserialize)]
        struct Artifact {
            id: i64,
            name: String,
            size_in_bytes: usize,
            expired: bool,
        }
        // The name of a branch can hold signs that mean something else in an address.
        let (base, head) = (in_address(base), in_address(head));
        let request = self
            .0
            .request(Method::GET, &format!("/actions/runs/{}/artifacts", run.0))
            .query(&[("name", name)]);
        let response = self.0.send("listing results", request).await?;
        let listed: Artifacts = response.json().await?;
        let mut found = listed.artifacts.into_iter();
        let Some(artifact) = found.find(|one| one.name == name && !one.expired) else {
            return Ok(None);
        };
        if artifact.size_in_bytes > max_bytes {
            return Ok(Some(Vec::new()));
        }
        let path = format!("/actions/artifacts/{}/zip", artifact.id);
        let request = self.0.request(Method::GET, &path);
        // GitHub sends the reader on to a storage server, which never sees the token.
        let mut response = self.0.send("downloading a result", request).await?;
        let mut archive = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if archive.len() + chunk.len() > max_bytes {
                return Ok(Some(Vec::new()));
            }
            archive.extend_from_slice(&chunk);
        }
        Ok(Some(archive))
    }
}

impl RepoClient {
    pub async fn proposed_change(&self, number: i64) -> Result<ProposedChange, GitHubError> {
        #[derive(Deserialize)]
        struct Pull {
            title: String,
            body: Option<String>,
            state: String,
            #[serde(default)]
            draft: bool,
            head: Side,
            base: Side,
            user: Option<Account>,
            #[serde(default)]
            author_association: String,
        }
        #[derive(Deserialize)]
        struct Side {
            sha: String,
            /// Missing when it was deleted.
            repo: Option<Repo>,
        }
        #[derive(Deserialize)]
        struct Repo {
            id: i64,
            default_branch: String,
        }
        let request = self.request(Method::GET, &format!("/pulls/{number}"));
        let response = self.send("reading the pull request", request).await?;
        let pull: Pull = response.json().await?;
        let is_same = match (&pull.head.repo, &pull.base.repo) {
            (Some(head), Some(base)) => head.id == base.id,
            _ => false,
        };
        Ok(ProposedChange {
            title: pull.title,
            description: pull.body.unwrap_or_default(),
            head_sha: pull.head.sha,
            base_sha: pull.base.sha,
            is_open: pull.state == "open",
            is_draft: pull.draft,
            author: pull
                .user
                .map(|user| user.into_author(&pull.author_association)),
            is_fork: !is_same,
            default_branch: pull
                .base
                .repo
                .map(|repo| repo.default_branch)
                .unwrap_or_default(),
        })
    }

    /// Returns the commit at which a change left its base branch.
    pub async fn merge_base(&self, base: &str, head: &str) -> Result<String, GitHubError> {
        #[derive(Deserialize)]
        struct Comparison {
            merge_base_commit: Commit,
        }
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        let request = self
            .request(Method::GET, &format!("/compare/{base}...{head}"))
            .query(&[("per_page", "1")]);
        let response = self.send("comparing two commits", request).await?;
        let comparison: Comparison = response.json().await?;
        Ok(comparison.merge_base_commit.sha)
    }

    /// Reads what every check but our own says about a commit.
    pub async fn ci_state(&self, commit: &str) -> Result<CiState, GitHubError> {
        #[derive(Deserialize)]
        struct Checks {
            #[serde(default)]
            total_count: usize,
            check_runs: Vec<Check>,
        }
        #[derive(Deserialize)]
        struct Check {
            name: String,
            conclusion: Option<String>,
        }
        let request = self
            .request(Method::GET, &format!("/commits/{commit}/check-runs"))
            .query(&[("filter", "latest"), ("per_page", "100")]);
        let response = self.send("reading the checks of a commit", request).await?;
        let mut checks: Checks = response.json().await?;
        let is_cut = checks.total_count > checks.check_runs.len();
        // A check that was skipped has looked at nothing.
        let has_looked =
            |check: &Check| !matches!(check.conclusion.as_deref(), Some("skipped" | "neutral"));
        let is_other = |check: &Check| check.name != CHECK_NAME;
        checks
            .check_runs
            .retain(|check| is_other(check) && has_looked(check));
        let conclusions = checks
            .check_runs
            .iter()
            .map(|check| check.conclusion.as_deref());
        let bad = ["failure", "timed_out", "startup_failure", "action_required"];
        let is_bad = |one: &Option<&str>| one.is_some_and(|one| bad.contains(&one));
        let count = conclusions.clone().filter(is_bad).count();
        Ok(if count > 0 {
            CiState::Failed { count }
        } else if is_cut || checks.check_runs.is_empty() {
            // Nobody should read that all passed when some were not seen.
            CiState::None
        } else if conclusions.clone().any(|one| one.is_none()) {
            CiState::Running
        } else if conclusions.clone().all(|one| one == Some("success")) {
            CiState::Passed
        } else {
            // One was cancelled or is out of date.
            CiState::None
        })
    }
}

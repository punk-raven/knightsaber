//! The folders of repositories, for the search on the page of a custom prompt.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use futures_util::future::join_all;
use knightsaber_github::InstallationId;

use crate::github_app::GitHubLink;
use crate::knowledge::KnownRepo;

const KEPT: Duration = Duration::from_secs(10 * 60);
const TIME_LIMIT: Duration = Duration::from_secs(10);
/// A prompt for all repositories searches the folders of the first few.
const MAX_REPOS: usize = 10;
const MAX_FOLDERS: usize = 3_000;

type Kept = HashMap<i64, (Instant, Arc<[String]>)>;

#[derive(Clone)]
pub(crate) struct Folders {
    github: GitHubLink,
    /// By the number of the repository.
    kept: Arc<Mutex<Kept>>,
}

impl Folders {
    pub fn new(github: GitHubLink) -> Self {
        Self {
            github,
            kept: Arc::default(),
        }
    }

    /// Lists the folders of all these repositories together, as patterns for everything in them.
    /// One that GitHub does not answer for is left out.
    pub async fn patterns(&self, repos: &[KnownRepo]) -> Vec<String> {
        let loads = repos.iter().take(MAX_REPOS).map(|repo| async move {
            self.of(repo).await.unwrap_or_else(|error| {
                let error = format!("{error:#}");
                tracing::warn!(error, repo = repo.repo, "could not list the folders");
                Arc::default()
            })
        });
        let loaded = join_all(loads).await;
        let all: BTreeSet<&String> = loaded.iter().flat_map(|folders| folders.iter()).collect();
        let shown = all.into_iter().take(MAX_FOLDERS);
        shown.map(|folder| format!("{folder}/**")).collect()
    }

    async fn of(&self, repo: &KnownRepo) -> Result<Arc<[String]>> {
        let kept = self.kept().get(&repo.repo_id).cloned();
        if let Some((_, folders)) = kept.filter(|(since, _)| since.elapsed() < KEPT) {
            return Ok(folders);
        }
        let load = async {
            let installation = InstallationId(repo.installation_id);
            let client = self
                .github
                .client()?
                .repo(installation, repo.repo.parse()?)
                .await?;
            anyhow::Ok(client.all_folders().await?)
        };
        let folders = tokio::time::timeout(TIME_LIMIT, load).await;
        let mut folders = folders.context("GitHub took too long")??;
        folders.truncate(MAX_FOLDERS);
        let folders: Arc<[String]> = folders.into();
        let mut kept = self.kept();
        kept.retain(|_, (since, _)| since.elapsed() < KEPT);
        kept.insert(repo.repo_id, (Instant::now(), Arc::clone(&folders)));
        Ok(folders)
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

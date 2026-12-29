//! Opens the pull request that prepares a repository for proofs.

use anyhow::Result;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use knightsaber_github::{GitHubError, InstallationId, Proposed, RepoName};
use knightsaber_proof::open_setup;
use serde::Deserialize;
use tokio::sync::Mutex;

use super::agent_setup::{Place, Repos, refused, unknown_repo};
use super::pages::agent_setup::Explained;
use super::pages::columns::Told;
use super::pages::proofs::{ProofDetail, SetupDetail, SetupNews, setup_page};
use super::proofs::Listed;
use super::{Admin, PageError};
use crate::repos::KnownRepo;

pub(super) const SETUP: &str = "/agent-setup/proofs/setup";

const NOT_ALLOWED: &str = "The GitHub App may only read code, which is enough for reviews. For this \
    button, give it the repository permissions \"Contents\" and \"Workflows\", both \"Read and \
    write\", and accept them for the account that installed it. Or run the command below, which \
    needs neither.";

pub(super) fn routes() -> Router<Admin> {
    Router::new()
        .route(SETUP, get(show_first))
        .route("/agent-setup/proofs/setup/{repo}", get(show).post(open))
}

/// What came of the button, as the address of the page says it.
#[derive(Debug, Default, Deserialize)]
struct Came {
    news: Option<SetupNews>,
    pull: Option<u32>,
}

async fn show_first(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let first = repos.current().or(repos.known.first()).cloned();
    admin
        .proof_setup_page(first, repos, Came::default(), None)
        .await
}

async fn show(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
    Query(came): Query<Came>,
) -> Result<Response, PageError> {
    let Some((repo, repos)) = admin.repo_to_set_up(id, place).await? else {
        return Ok(unknown_repo());
    };
    admin.proof_setup_page(Some(repo), repos, came, None).await
}

async fn open(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> Result<Response, PageError> {
    let Some((repo, repos)) = admin.repo_to_set_up(id, place).await? else {
        return Ok(unknown_repo());
    };
    let (news, pull) = match admin.open_setup(&repo).await {
        Ok(Proposed::Opened(pull)) => (SetupNews::Opened, Some(pull)),
        Ok(Proposed::StillOpen(pull)) => (SetupNews::StillOpen, Some(pull)),
        Ok(Proposed::NothingToDo) => (SetupNews::UpToDate, None),
        Ok(Proposed::EmptyRepository) => (SetupNews::Empty, None),
        Err(error) => {
            tracing::warn!(
                error = format!("{error:#}"),
                repo = repo.repo,
                "no setup pull request"
            );
            // The details of a connection help nobody on the page.
            let problem = if error.is::<GitHubError>() {
                format!("The pull request was not opened: {error}.")
            } else {
                error.to_string()
            };
            let page = admin.proof_setup_page(Some(repo), repos, Came::default(), Some(problem));
            return Ok(refused(page.await?));
        }
    };
    tracing::info!(repo = repo.repo, ?news, "setup pull request asked for");
    let page = setup_page(&repo, place, news, pull.map(|pull| pull.number));
    Ok(Redirect::to(&format!("{page}#detail")).into_response())
}

impl Admin {
    async fn repo_to_set_up(
        &self,
        id: i64,
        place: Place,
    ) -> Result<Option<(KnownRepo, Repos)>, PageError> {
        let Some(repos) = self.repos_at(place).await? else {
            return Ok(None);
        };
        let repo = repos.known.iter().find(|repo| repo.repo_id == id).cloned();
        Ok(repo.map(|repo| (repo, repos)))
    }

    async fn open_setup(&self, repo: &KnownRepo) -> Result<Proposed> {
        /// Pressed twice, the button must not open two.
        static TURN: Mutex<()> = Mutex::const_new(());
        let name: RepoName = repo.repo.parse()?;
        anyhow::ensure!(
            self.github.accounts().allows_repo(&name),
            "The account of this repository is not allowed on this server."
        );
        let _turn = TURN.lock().await;
        let app = self.github.client()?;
        let installation = InstallationId(repo.installation_id);
        let client = match app.author(installation, name).await {
            Err(error @ GitHubError::Rejected { .. }) if error.is_refusal() => {
                tracing::info!(%error, "the App may not write code");
                anyhow::bail!(NOT_ALLOWED);
            }
            result => result?,
        };
        let opened = open_setup(&client).await;
        if let Err(error) = client.give_up_access().await {
            tracing::warn!(%error, "the access to write code ends only within the hour");
        }
        Ok(opened?)
    }

    async fn proof_setup_page(
        &self,
        repo: Option<KnownRepo>,
        repos: Repos,
        came: Came,
        problem: Option<String>,
    ) -> Result<Response, PageError> {
        let current = repo.as_ref().map(|repo| repo.repo_id);
        let detail = match repo {
            Some(repo) => ProofDetail::Setup(Box::new(SetupDetail {
                pull: came.pull.map(|pull| {
                    let number = i64::from(pull);
                    (number, self.on_github().pull(&repo.repo, number))
                }),
                news: came.news,
                place: repos.place,
                repo,
                problem,
            })),
            None => ProofDetail::Explained(Explained {
                title: "No repository yet",
                text: "Install the GitHub App on a repository first. It then appears here."
                    .to_owned(),
            }),
        };
        let shown = Listed::Setup { current };
        self.proofs_page(shown, detail, repos, None, Told::default())
            .await
    }
}

//! Rule files of other repositories: adding one, looking for a newer version and removing it.

use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, Form, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};

use super::agent_setup::{Fields, Shown, refused, saved, unknown_repo};
use super::knowledge::View;
use super::notice::{Done, Refusal};
use super::pages::columns::Told;
use super::pages::guides::GuideForm;
use super::pages::knowledge::{Chosen, Spot};
use super::settings::done;
use super::{Admin, PageError};
use crate::draft::read_patterns;
use crate::knowledge::{GuideDraft, GuideProblem, KNOWLEDGE as ENTRY, Looked, ReadingKind};
use crate::repos::KnownRepo;

pub(super) fn routes() -> Router<Admin> {
    Router::new()
        .route("/agent-setup/knowledge/guides/new", get(show_new).post(add))
        .route("/agent-setup/knowledge/guides/{id}", get(show))
        .route("/agent-setup/knowledge/guides/{id}/look", post(look))
        .route("/agent-setup/knowledge/guides/{id}/take", post(take))
        .route(
            "/agent-setup/knowledge/guides/{id}/delete",
            get(ask_remove).post(remove),
        )
}

async fn show_new(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::NewGuide),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn show(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Guide(id)),
        told: shown.told(ENTRY),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn ask_remove(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Guide(id)),
        asks_delete: true,
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn add(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = Fields(fields);
    let Some(repo) = admin.guide_repo(&fields).await? else {
        return Ok(unknown_repo());
    };
    let mut form = GuideForm {
        address: fields.one("address"),
        patterns: fields.picked("folders"),
        refusal: None,
    };
    let refusal = match read_patterns(&form.patterns) {
        Err(reason) => Refusal::Invalid(reason),
        Ok(patterns) => {
            let draft = GuideDraft {
                address: form.address.clone(),
                patterns,
            };
            let by = admin.proxies.client(socket, &headers).to_string();
            let added = admin.knowledge.add_guide(&admin.github, &repo, &draft, &by);
            match added.await? {
                Ok(id) => {
                    tracing::info!(repo = repo.repo, id, by, "rule file added");
                    return Ok(saved(&Chosen::Guide(id).page(spot), Done::GuideAdded));
                }
                Err(problem) => Refusal::Guide(problem),
            }
        }
    };
    form.refusal = Some(refusal);
    let view = View {
        chosen: Some(Chosen::NewGuide),
        guide_form: Some(form),
        ..View::default()
    };
    Ok(refused(admin.knowledge_page(spot, view).await?))
}

async fn look(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(repo) = admin.guide_repo(&Fields(fields)).await? else {
        return Ok(unknown_repo());
    };
    let looked = admin.knowledge.look_for_newer(&admin.github, &repo, id);
    let told = looked.await?.map(|looked| match looked {
        Looked::Newest => Done::GuideIsNewest,
        Looked::FoundNewer => Done::GuideHasNewer,
    });
    admin.about_guide(id, spot, told).await
}

/// Takes over the newer version and reads what is new in it.
async fn take(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = Fields(fields);
    let Some(repo) = admin.guide_repo(&fields).await? else {
        return Ok(unknown_repo());
    };
    let commit = fields.one("commit");
    let taken = admin
        .knowledge
        .take_newer(&admin.github, &repo, id, &commit);
    let taken = taken.await?;
    if taken.is_ok() {
        tracing::info!(repo = repo.repo, id, commit, "newer rule file taken over");
        let limit_usd = admin.settings.load().await?.reading_usd;
        let kind = ReadingKind::Written;
        admin
            .knowledge
            .request(repo.repo_id, kind, limit_usd)
            .await?;
    }
    admin
        .about_guide(id, spot, taken.map(|()| Done::GuideTaken))
        .await
}

async fn remove(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(repo) = admin.guide_repo(&Fields(fields)).await? else {
        return Ok(unknown_repo());
    };
    match admin.knowledge.remove_guide(repo.repo_id, id).await? {
        Ok(()) => {
            tracing::info!(repo = repo.repo, id, "rule file removed");
            Ok(done(&spot.page(""), Done::GuideRemoved))
        }
        Err(problem) => admin.about_guide(id, spot, Err(problem)).await,
    }
}

impl Admin {
    /// The repository that a form is about, if the App is installed on it.
    async fn guide_repo(&self, fields: &Fields) -> Result<Option<KnownRepo>, PageError> {
        let wanted: Option<i64> = fields.one("repo").parse().ok();
        let known = self.knowledge.repos().await?;
        Ok(known.into_iter().find(|repo| Some(repo.repo_id) == wanted))
    }

    async fn about_guide(
        &self,
        id: i64,
        spot: Spot,
        told: Result<Done, GuideProblem>,
    ) -> Result<Response, PageError> {
        let problem = match told {
            Ok(told) => return Ok(saved(&Chosen::Guide(id).page(spot), told)),
            Err(problem) => problem,
        };
        let view = View {
            chosen: Some(Chosen::Guide(id)),
            told: Told {
                refusal: Some(Refusal::Guide(problem)),
                ..Told::default()
            },
            ..View::default()
        };
        Ok(refused(self.knowledge_page(spot, view).await?))
    }
}

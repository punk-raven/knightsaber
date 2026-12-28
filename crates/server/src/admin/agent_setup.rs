//! What the pages Prompts, Proofs and Knowledge have in common: their addresses, and the way from
//! the old ones.

use axum::Router;
use axum::extract::{OriginalUri, Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, extract::DefaultBodyLimit};
use knightsaber_llm::CallStep;
use proa::WebRenderSync;
use serde::{Deserialize, Deserializer, Serialize};

use super::notice::{Done, Refusal};
use super::pages::Page;
use super::pages::agent_setup::SetupPage;
use super::pages::columns::Told;
use super::settings::{done, done_query};
use super::{Admin, MAX_PROMPT_BYTES, PageError};
use crate::draft::{Refused, Thing};
use crate::repos::{ChosenRepos, KnownRepo};
use crate::settings::Mode;

pub(super) const PROMPTS: &str = "/agent-setup/prompts";
pub(super) const PROOFS: &str = "/agent-setup/proofs";
pub(super) const RESULTS: &str = "/agent-setup/proofs/results";
pub(super) const GUIDES: &str = "/agent-setup/guides";
pub(super) const KNOWLEDGE: &str = "/agent-setup/knowledge";

/// Every step has its page here, also those of proofs and of reading rules.
pub(super) fn step_page(step: CallStep) -> String {
    format!("{PROMPTS}/steps/{}", step.name())
}

pub(super) fn routes() -> Router<Admin> {
    let preview = post(preview).layer(DefaultBodyLimit::max(MAX_PROMPT_BYTES));
    Router::new()
        .route("/agent-setup", get(|| async { Redirect::to(PROMPTS) }))
        .route("/agent-setup/preview", preview)
        .route("/agent-setup/folders", get(folders))
        // Comments on GitHub and bookmarks still lead to where these pages were.
        .route("/prompts", get(moved))
        .route("/prompts/{*rest}", get(moved))
        .route("/knowledge", get(moved))
        .route("/proofs", get(moved))
        .route("/proofs/{id}", get(moved))
}

async fn moved(OriginalUri(uri): OriginalUri) -> Redirect {
    Redirect::permanent(&new_address(&uri))
}

/// Keeps the query. The browser keeps what comes after `#` by itself.
fn new_address(uri: &Uri) -> String {
    let path = match uri.path().strip_prefix("/proofs") {
        Some("" | "/") => RESULTS.to_owned(),
        Some(proof) => format!("{RESULTS}{}/full", proof.trim_end_matches('/')),
        None => format!("/agent-setup{}", uri.path()),
    };
    match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    }
}

/// The repository that the pages show. Without one, they show everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub(super) struct Place {
    #[serde(default, deserialize_with = "number_or_nothing")]
    pub repo: Option<i64>,
}

/// The choice "All repositories" sends an empty value.
pub(super) fn number_or_nothing<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(serde::de::Error::custom)
}

impl Place {
    /// Keeps the repository in the address of another page.
    pub fn at(self, page: &str) -> String {
        match self.repo {
            Some(repo) => format!("{page}?repo={repo}"),
            None => page.to_owned(),
        }
    }

    /// Where an entry is in the list after its repositories were chosen.
    pub fn with(self, repos: &ChosenRepos) -> Self {
        Self {
            repo: self.repo.filter(|repo| repos.includes(*repo)),
        }
    }
}

/// What stays the same from one entry of a list to the next: the repository and the filter.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(bound(serialize = "S: Serialize + Default + PartialEq"))]
pub(super) struct Spot<S> {
    #[serde(
        default,
        deserialize_with = "number_or_nothing",
        skip_serializing_if = "Option::is_none"
    )]
    pub repo: Option<i64>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub show: S,
}

fn is_default<S: Default + PartialEq>(show: &S) -> bool {
    *show == S::default()
}

impl<S: Copy + Default + PartialEq + Serialize> Spot<S> {
    pub fn seen(self) -> Place {
        Place { repo: self.repo }
    }

    /// Keeps both in the address of another page.
    pub fn at(self, page: &str) -> String {
        match serde_urlencoded::to_string(self) {
            Ok(query) if !query.is_empty() => format!("{page}?{query}"),
            _ => page.to_owned(),
        }
    }

    /// Where an entry is in the list after its repositories were chosen.
    pub fn with(self, repos: &ChosenRepos) -> Self {
        let Place { repo } = self.seen().with(repos);
        Self { repo, ..self }
    }
}

/// The repositories to choose from, and the chosen one.
#[derive(Clone)]
pub(super) struct Repos {
    pub known: Vec<KnownRepo>,
    pub place: Place,
}

impl Repos {
    pub fn current(&self) -> Option<&KnownRepo> {
        let mut known = self.known.iter();
        known.find(|known| Some(known.repo_id) == self.place.repo)
    }

    /// What a new entry is for until someone chooses something else.
    pub fn preset(&self) -> Vec<String> {
        let current = self.current().map(|repo| repo.repo.clone());
        current.into_iter().collect()
    }
}

pub(super) fn unknown_repo() -> Response {
    let message = "This server does not know that repository.";
    (StatusCode::NOT_FOUND, message).into_response()
}

impl Admin {
    /// Returns nothing for a repository that knightsaber is not installed on.
    pub(super) async fn repos_at(&self, place: Place) -> Result<Option<Repos>, PageError> {
        let repos = Repos {
            known: self.knowledge.repos().await?,
            place,
        };
        let is_known = place.repo.is_none() || repos.current().is_some();
        Ok(is_known.then_some(repos))
    }
}

/// What the address of a page says besides which item is shown.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Shown {
    pub done: Option<Done>,
    /// A switch did not work.
    pub refused: Option<Refused>,
}

impl Shown {
    pub fn told(&self, thing: Thing) -> Told {
        Told {
            done: self.done,
            refusal: self.refused.map(|refused| Refusal::Refused(thing, refused)),
        }
    }
}

/// The rules from the page Guides that a form shows in its text, although nobody has saved them.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Picked {
    /// Their ids, with commas between them.
    #[serde(default)]
    pub add: String,
}

/// Goes to what was saved. On a phone it is below the list.
pub(super) fn saved(page: &str, told: Done) -> Response {
    let query = done_query(page, told);
    Redirect::to(&format!("{page}{query}#detail")).into_response()
}

/// Which way a switch goes.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OnOff {
    On,
    Off,
}

#[derive(Deserialize)]
pub(super) struct SwitchForm {
    pub switch: OnOff,
    /// The page with the switch, which can show something else than what is switched.
    #[serde(default)]
    pub back: String,
}

impl SwitchForm {
    pub fn is_on(&self) -> bool {
        self.switch == OnOff::On
    }

    /// Goes back to where the switch was.
    pub fn answer(&self, result: Result<(), Refused>) -> Response {
        let back = way_back(&self.back).unwrap_or(PROMPTS);
        match result {
            Ok(()) => done(back, Done::Saved),
            Err(refused) => refuse(back, refused),
        }
    }
}

/// Takes only pages with these lists, because the address comes from a form.
pub(super) fn way_back(back: &str) -> Option<&str> {
    let uri: Uri = back.parse().ok()?;
    let is_ours = uri.authority().is_none() && uri.path().starts_with("/agent-setup/");
    is_ours.then_some(back)
}

fn refuse(page: &str, refused: Refused) -> Response {
    let query = serde_urlencoded::to_string([("refused", refused)]).unwrap_or_default();
    let separator = if page.contains('?') { '&' } else { '?' };
    Redirect::to(&format!("{page}{separator}{query}")).into_response()
}

#[derive(Deserialize)]
struct PreviewForm {
    text: String,
}

async fn preview(Form(form): Form<PreviewForm>) -> Html<String> {
    Html(knightsaber_ui::markdown::preview(&form.text))
}

/// Lists the folders of the named repositories, or of all when none is named.
async fn folders(
    State(admin): State<Admin>,
    Query(query): Query<Vec<(String, String)>>,
) -> Result<Json<Vec<String>>, PageError> {
    let mut repos = admin.knowledge.repos().await?;
    let names: Vec<_> = Fields(query).all("repo");
    if !names.is_empty() {
        repos.retain(|repo| names.contains(&repo.repo));
    }
    Ok(Json(admin.folders.patterns(&repos).await))
}

/// The fields of a form of which some can be sent several times.
pub(super) struct Fields(pub Vec<(String, String)>);

impl Fields {
    pub fn one(&self, wanted: &str) -> String {
        let mut fields = self.0.iter();
        let field = fields.find(|(name, _)| name == wanted);
        field.map(|(_, value)| value.clone()).unwrap_or_default()
    }

    pub fn all(&self, wanted: &str) -> Vec<String> {
        let fields = self.0.iter();
        let fields = fields.filter(|(name, value)| name == wanted && !value.trim().is_empty());
        fields.map(|(_, value)| value.trim().to_owned()).collect()
    }

    /// The chips of a search field.
    pub fn picked(&self, name: &str) -> Vec<String> {
        // Without a script, this is the only way to take a chip away.
        if self.one(&format!("clear_{name}")).is_empty() {
            return self.all(name);
        }
        // The field to type in comes after the chips.
        let typed = self.0.iter().rfind(|(own, _)| own == name);
        let typed = typed.map(|(_, value)| value.trim().to_owned());
        typed.into_iter().filter(|own| !own.is_empty()).collect()
    }
}

/// Answers a form that was not saved.
pub(super) fn refused(page: Response) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, page).into_response()
}

impl<A: WebRenderSync, D: WebRenderSync> SetupPage<A, D> {
    pub(super) fn respond(self) -> Result<Response, PageError> {
        Page {
            nav: self.nav,
            is_live: self.mode == Mode::Live,
            refresh_seconds: self.refresh_seconds,
            starts: self.starts,
            content: self,
        }
        .respond()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_addresses_lead_to_the_new_place() {
        for (old, new) in [
            ("/prompts", "/agent-setup/prompts"),
            ("/prompts/new", "/agent-setup/prompts/new"),
            ("/prompts/steps/find", "/agent-setup/prompts/steps/find"),
            (
                "/prompts/custom/3/delete",
                "/agent-setup/prompts/custom/3/delete",
            ),
            ("/knowledge?repo=9", "/agent-setup/knowledge?repo=9"),
            ("/proofs", "/agent-setup/proofs/results"),
            ("/proofs?before=7", "/agent-setup/proofs/results?before=7"),
            ("/proofs/12", "/agent-setup/proofs/results/12/full"),
            (
                "/proofs/12?item=c1&side=new&t=4",
                "/agent-setup/proofs/results/12/full?item=c1&side=new&t=4",
            ),
        ] {
            assert_eq!(new_address(&old.parse().unwrap()), new);
        }
    }

    #[test]
    fn a_form_cannot_lead_away_from_these_pages() {
        let page = "/agent-setup/knowledge?repo=9&show=ask";
        assert_eq!(way_back(page), Some(page));
        for other in [
            "",
            "/settings",
            "//evil.test/agent-setup/",
            "https://evil.test/agent-setup/",
            "/agent-setup/a\r\nset-cookie: b",
            "javascript:alert(1)",
        ] {
            assert_eq!(way_back(other), None, "{other:?}");
        }
    }
}

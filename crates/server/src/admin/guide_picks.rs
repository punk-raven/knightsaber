//! All guides with their rules, to be picked for a prompt.

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use knightsaber_engine::knowledge::PACKS;

use super::agent_setup::{Fields, GUIDES, PROMPTS, Place, Shown, refused, step_page, unknown_repo};
use super::notice::Refusal;
use super::pages::Nav;
use super::pages::agent_setup::SetupPage;
use super::pages::columns::Told;
use super::pages::guide_picks::{self as page, GuidesDetail, Target};
use super::pages::prompts::custom_page;
use super::{Admin, PageError};
use crate::draft::Refused;
use crate::prompts::PROMPT;

pub(super) fn routes() -> Router<Admin> {
    Router::new().route(GUIDES, get(show).post(pick))
}

async fn show(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    admin.guides_page(place, shown.told(PROMPT)).await
}

/// Shows the chosen prompt with the picked rules in its text. Nothing is stored before the admin has
/// seen it there and saves it.
async fn pick(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = Fields(fields);
    let rules = PACKS.iter().flat_map(|pack| pack.rules);
    let picked = rules.filter(|rule| !fields.one(rule.id).is_empty());
    let ids: Vec<&str> = picked.map(|rule| rule.id).collect();
    let settings = admin.settings.load().await?;
    let target = Target::read(&fields.one("target"));
    let page = match target {
        Some(Target::New) => Some(format!("{PROMPTS}/new")),
        Some(Target::Custom(id)) => settings.prompts.custom(id).map(|_| custom_page(id)),
        Some(Target::Step(step)) if place.repo.is_some() => {
            Some(format!("{}/version", step_page(step)))
        }
        Some(Target::Step(step)) => Some(step_page(step)),
        None => None,
    };
    let refusal = match page {
        _ if ids.is_empty() => Refusal::NothingPicked,
        None => Refusal::Refused(PROMPT, Refused::Gone),
        Some(page) => {
            let page = place.at(&page);
            let separator = if page.contains('?') { '&' } else { '?' };
            let ids = ids.join(",");
            let address = format!("{page}{separator}add={ids}#detail");
            return Ok(Redirect::to(&address).into_response());
        }
    };
    let told = Told {
        refusal: Some(refusal),
        ..Told::default()
    };
    Ok(refused(admin.guides_page(place, told).await?))
}

impl Admin {
    async fn guides_page(&self, place: Place, told: Told) -> Result<Response, PageError> {
        let Some(repos) = self.repos_at(place).await? else {
            return Ok(unknown_repo());
        };
        let settings = self.settings.load().await?;
        let here = place.at(GUIDES);
        SetupPage {
            nav: Nav::Guides,
            stay: GUIDES.to_owned(),
            show: None,
            repos,
            mode: settings.mode,
            starts: self.starts(&settings).await?,
            refresh_seconds: None,
            alerts: Vec::new(),
            actions: "",
            list_id: "guides",
            list: page::list(&settings, here.clone()),
            detail: GuidesDetail {
                settings: &settings,
                action: here,
                place,
            },
            question: None,
            told,
        }
        .respond()
    }
}

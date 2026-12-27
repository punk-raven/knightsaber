use axum::extract::State;
use axum::response::{IntoResponse, Redirect, Response};

use super::agent_setup::PROMPTS;
use super::pages::home::{HomePage, Need};
use super::pages::{Nav, Page, counted};
use super::settings::Section;
use super::{Admin, PageError};
use crate::runs::{RunFilter, RunKind};
use crate::settings::{Mode, Settings, names};
use knightsaber_llm::CallProblem;

use crate::providers::{KeySource, Provider};

const SHOWN_REVIEWS: i64 = 5;

pub(super) async fn show(State(admin): State<Admin>) -> Result<Response, PageError> {
    if !admin.github.is_set_up() {
        return Ok(Redirect::to("/setup").into_response());
    }
    let settings = admin.settings.load().await?;
    let providers = admin.providers.list().await?;
    let filter = RunFilter {
        kind: Some(RunKind::Review),
        ..RunFilter::default()
    };
    let overview = admin.runs.overview().await?;
    let spent = admin.spending.today().await?;
    let mut needs = needs(&settings, &providers);
    needs.extend(admin.open_step().await?);
    let waiting = admin.queue.count_over_limit().await?;
    if waiting > 0 {
        let waiting = counted(waiting, "review waits", "reviews wait");
        needs.push(Need {
            is_bad: false,
            text: format!("{waiting} for a spending limit to reset"),
            action: "Open",
            href: Section::Spending.page().to_owned(),
        });
    }
    if overview.unmarked > 0 {
        let unmarked = counted(overview.unmarked, "finding is", "findings are");
        needs.push(Need {
            is_bad: false,
            text: format!("{unmarked} not marked yet"),
            action: "Open",
            href: "/reviews".to_owned(),
        });
    }
    Page {
        nav: Nav::Home,
        is_live: settings.mode == Mode::Live,
        refresh_seconds: None,
        content: HomePage {
            reviews: admin.runs.list(&filter, None, SHOWN_REVIEWS).await?,
            spent_usd: spent.iter().map(|model| model.usd).sum(),
            daily_usd: settings.limits.daily_usd,
            overview,
            needs,
        },
    }
    .respond()
}

/// Lists what keeps reviews from running, or makes them use a backup.
fn needs(settings: &Settings, providers: &[Provider]) -> Vec<Need> {
    let bad = |text: String, href: String| Need {
        is_bad: true,
        text,
        action: "Fix",
        href,
    };
    if providers.is_empty() {
        return vec![Need {
            is_bad: true,
            text: "No provider yet. Add one to start reviewing.".to_owned(),
            action: "Add provider",
            href: "/settings/add".to_owned(),
        }];
    }
    let mut needs = Vec::new();
    for provider in providers.iter().filter(|provider| provider.is_on) {
        let kind = provider.kind;
        let text = match provider.problem {
            _ if provider.source == KeySource::Unreadable => {
                format!("The saved key for {kind} cannot be read. Enter it again.")
            }
            Some(CallProblem::KeyRefused) => format!("{kind} refused the API key"),
            Some(CallProblem::OutOfCredit) => format!("{kind} is out of credit"),
            _ => continue,
        };
        needs.push(bad(text, format!("/settings/{}", kind.id())));
    }
    for missing in settings.missing(providers) {
        let page = if missing.is_about_data() {
            Section::Providers.page()
        } else {
            PROMPTS
        };
        needs.push(bad(missing.to_string(), page.to_owned()));
    }
    for provider in providers.iter().filter(|provider| provider.is_usable()) {
        for model in provider.models.iter().filter(|model| model.is_refused) {
            let users = settings.users_of(provider.kind, Some(&model.id));
            if users.is_empty() {
                continue;
            }
            let verb = if users.len() == 1 { "uses" } else { "use" };
            let text = format!(
                "{} {verb} {}, which {} does not offer for this key",
                names(&users),
                model.id,
                provider.kind
            );
            needs.push(bad(text, PROMPTS.to_owned()));
        }
    }
    needs
}

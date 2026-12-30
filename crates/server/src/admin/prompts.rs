//! What each step tells its model, and the prompts that an admin has written.

use axum::Router;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use knightsaber_engine::{CUSTOM_PLACE, custom_text};
use knightsaber_llm::{CallStep, GatewayKind};
use serde::Deserialize;

use super::agent_setup::{
    Fields, PROMPTS, Picked, Repos, Shown, SwitchForm, refused, saved, step_page, unknown_repo,
};
use super::notice::{Done, Refusal};
use super::pages::Nav;
use super::pages::agent_setup::{Explained, NewButton, SetupPage};
use super::pages::columns::{Group, List, Question, Told};
use super::pages::model_fields::value_of;
use super::pages::prompts::{
    self as page, Chosen, CustomDetail, CustomForm, PromptDetail, Show, Spot, StepDetail, StepForm,
    Version,
};
use super::settings::done;
use super::{Admin, MAX_PROMPT_BYTES, PageError};
use crate::draft::Refused;
use crate::prompts::{DefaultChoice, Draft, PROMPT, StepEdit, read_text};
use crate::providers::Provider;
use crate::repos::ChosenRepos;
use crate::settings::{InvalidStep, ModelChoice, Settings, StepModels};
use crate::steps::{self, StepGroup};

/// The costs of custom prompts are added up for this time.
const COST_DAYS: i32 = 30;

pub(super) fn routes() -> Router<Admin> {
    let forms = Router::new()
        .route(
            "/agent-setup/prompts/steps/{step}",
            get(show_step).post(save_step),
        )
        .route("/agent-setup/prompts/new", get(show_new).post(add))
        .route(
            "/agent-setup/prompts/custom/{id}",
            get(show_custom).post(save_custom),
        )
        .layer(DefaultBodyLimit::max(MAX_PROMPT_BYTES));
    Router::new()
        .route(PROMPTS, get(show_first))
        .route(
            "/agent-setup/prompts/steps/{step}/switch",
            post(switch_step),
        )
        .route(
            "/agent-setup/prompts/steps/{step}/default",
            post(choose_default),
        )
        .route("/agent-setup/prompts/steps/{step}/reset", get(ask_reset))
        .route(
            "/agent-setup/prompts/steps/{step}/version",
            get(show_new_version),
        )
        .route(
            "/agent-setup/prompts/steps/{step}/common",
            get(ask_common).post(use_common),
        )
        .route(
            "/agent-setup/prompts/custom/{id}/switch",
            post(switch_custom),
        )
        .route(
            "/agent-setup/prompts/custom/{id}/delete",
            get(ask_delete).post(delete_custom),
        )
        .merge(forms)
}

async fn show_first(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let told = shown.told(PROMPT);
    let first = steps::all().find(|step| spot.show.has(StepGroup::of(*step)));
    let Some(first) = first else {
        return admin.first_custom(spot, told).await;
    };
    let view = StepView {
        told,
        ..StepView::default()
    };
    admin.step_view(first, spot, view).await
}

async fn show_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
    Query(picked): Query<Picked>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let view = StepView {
        told: shown.told(PROMPT),
        picked: picked.add,
        ..StepView::default()
    };
    admin.step_view(step, spot, view).await
}

async fn show_new_version(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
    Query(picked): Query<Picked>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let view = StepView {
        is_version: true,
        picked: picked.add,
        ..StepView::default()
    };
    admin.step_view(step, spot, view).await
}

async fn switch_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let is_on = form.is_on();
    match spot.repo {
        Some(repo) => admin.settings.switch_version(step, repo, is_on).await?,
        None => {
            let change = |settings: &mut Settings| settings.switch(step, is_on);
            admin.settings.change(change).await?;
        }
    }
    tracing::info!(%step, repo = spot.repo, is_on, "step switched");
    Ok(form.answer(Ok(())))
}

async fn save_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let fields = Fields(fields);
    let is_version = !fields.one("version").is_empty();
    let repo = repos.current().filter(|_| is_version);
    if is_version && repo.is_none() {
        return Ok(unknown_repo());
    }
    let chosen = chosen(&fields);
    let mut form = StepForm {
        seen: fields.one("seen"),
        text: fields.one("text"),
        is_shared: !fields.one("shared").is_empty(),
        chosen: chosen.clone(),
        ..StepForm::default()
    };
    let providers = admin.providers.list().await?;
    let settings = admin.settings.load().await?;
    let settings = repo.map_or(settings.clone(), |repo| settings.in_repo(repo.repo_id));
    let edit = read_models(&chosen, &providers, Some(settings.models(step)))
        .map_err(Refusal::Models)
        .and_then(|models| {
            Ok(StepEdit {
                text: read_text(&form.text).map_err(Refusal::Invalid)?,
                models,
                is_shared: form.is_shared,
            })
        });
    let refusal = match edit {
        Err(refusal) => refusal,
        Ok(edit) => match admin
            .settings
            .save_step(step, repo, &form.seen, edit)
            .await?
        {
            Ok(()) => {
                admin.queue.resume_over_limit().await?;
                tracing::info!(%step, is_version, "prompt changed");
                return Ok(saved(&spot.at(&step_page(step)), Done::Saved));
            }
            Err(refused) => Refusal::Refused(PROMPT, refused),
        },
    };
    if refusal == Refusal::Refused(PROMPT, Refused::Changed) {
        let settings = admin.settings.load().await?;
        // Saving again is a decision, now that the other text can be seen.
        let repo = repo.map(|repo| repo.repo_id);
        form.seen = settings.version_state(repo, step);
        let now = repo.map_or(settings.clone(), |repo| settings.in_repo(repo));
        form.theirs = Some(now.step_text(step));
    }
    form.refusal = Some(refusal);
    let view = StepView {
        form: Some(form),
        is_version,
        ..StepView::default()
    };
    Ok(refused(admin.step_view(step, spot, view).await?))
}

#[derive(Deserialize)]
struct DefaultForm {
    seen: String,
    choice: DefaultChoice,
}

/// Decides about the version that the page shows.
async fn choose_default(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
    Form(form): Form<DefaultForm>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let told = match form.choice {
        DefaultChoice::Take => Done::Reset,
        DefaultChoice::Keep => Done::Saved,
    };
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let settings = admin.settings.load().await?;
    let has_version = |repo: i64| settings.prompts.version(repo, step).is_some();
    let repo = repos.current().filter(|repo| has_version(repo.repo_id));
    let result = admin
        .settings
        .choose_default(step, repo, &form.seen, form.choice)
        .await?;
    if let Err(reason) = result {
        let view = StepView {
            told: Told {
                refusal: Some(Refusal::Refused(PROMPT, reason)),
                ..Told::default()
            },
            ..StepView::default()
        };
        return Ok(refused(admin.step_view(step, spot, view).await?));
    }
    tracing::info!(%step, "default prompt chosen or kept");
    Ok(saved(&spot.at(&step_page(step)), told))
}

async fn ask_common(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let view = StepView {
        asks: Some(Asks::Common),
        ..StepView::default()
    };
    admin.step_view(step, spot, view).await
}

async fn use_common(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let (Some(step), Some(repo)) = (read_step(&step), spot.repo) else {
        return Ok(not_found());
    };
    admin.settings.delete_version(step, repo).await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(%step, repo, "the version of a repository was deleted");
    Ok(saved(&spot.at(&step_page(step)), Done::CommonAgain))
}

async fn ask_reset(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let view = StepView {
        asks: Some(Asks::Reset),
        ..StepView::default()
    };
    admin.step_view(step, spot, view).await
}

async fn show_new(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
    Query(picked): Query<Picked>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let settings = admin.settings.load().await?;
    // Most people want the model that already looks for bugs.
    let mut chosen = Chosen::from(settings.models(CallStep::Find));
    let providers = admin.providers.list().await?;
    // A new prompt does not begin with a backup that cannot be used.
    if choice(&chosen.backup, &providers).is_err() {
        chosen.backup.clear();
    }
    let mut form = CustomForm {
        chosen,
        text: custom_text(CUSTOM_PLACE),
        repos: repos.preset(),
        ..CustomForm::default()
    };
    form.pick(&picked.add);
    let view = CustomView {
        form,
        told: shown.told(PROMPT),
        ..CustomView::default()
    };
    admin.custom_view(settings, repos, spot, None, view).await
}

async fn show_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
    Query(picked): Query<Picked>,
) -> Result<Response, PageError> {
    admin
        .stored_custom(id, spot, false, &picked.add, shown.told(PROMPT))
        .await
}

async fn ask_delete(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin
        .stored_custom(id, spot, true, "", Told::default())
        .await
}

async fn add(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let mut form = read_custom(&Fields(fields));
    let refusal = match admin.draft(&form, &repos, None).await? {
        Err(refusal) => refusal,
        Ok(draft) => match admin.settings.add_custom(&draft).await? {
            Ok((id, is_on)) => {
                tracing::info!(id, is_on, "custom prompt added");
                let told = if is_on {
                    Done::Created
                } else {
                    Done::CreatedOff
                };
                let spot = spot.with(draft.repos());
                return Ok(saved(&spot.at(&page::custom_page(id)), told));
            }
            Err(reason) => Refusal::Refused(PROMPT, reason),
        },
    };
    form.refusal = Some(refusal);
    let settings = admin.settings.load().await?;
    let view = CustomView {
        form,
        ..CustomView::default()
    };
    let page = admin.custom_view(settings, repos, spot, None, view);
    Ok(refused(page.await?))
}

async fn save_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let mut form = read_custom(&Fields(fields));
    let refusal = match admin.draft(&form, &repos, Some(id)).await? {
        Err(refusal) => refusal,
        Ok(draft) => match admin.settings.save_custom(id, &form.seen, &draft).await? {
            Ok(()) => {
                admin.queue.resume_over_limit().await?;
                tracing::info!(id, "custom prompt changed");
                let spot = spot.with(draft.repos());
                return Ok(saved(&spot.at(&page::custom_page(id)), Done::Saved));
            }
            Err(reason) => Refusal::Refused(PROMPT, reason),
        },
    };
    let settings = admin.settings.load().await?;
    let stored = settings.prompts.custom(id);
    if refusal == Refusal::Refused(PROMPT, Refused::Changed)
        && let Some(stored) = stored
    {
        form.seen = stored.state();
        form.theirs = Some(stored.text.clone());
    }
    // A prompt that is gone can still be saved as a new one.
    let id = stored.map(|_| id);
    let refusal = match id {
        Some(_) => refusal,
        None => Refusal::Refused(PROMPT, Refused::Gone),
    };
    form.refusal = Some(refusal);
    let view = CustomView {
        form,
        ..CustomView::default()
    };
    let page = admin.custom_view(settings, repos, spot, id, view);
    Ok(refused(page.await?))
}

async fn switch_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let is_on = form.is_on();
    let result = admin.settings.switch_custom(id, is_on).await?;
    tracing::info!(id, is_on, ?result, "custom prompt switched");
    Ok(form.answer(result))
}

async fn delete_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin.settings.delete_custom(id).await?;
    tracing::info!(id, "custom prompt deleted");
    Ok(done(&spot.at(PROMPTS), Done::Deleted))
}

fn read_step(name: &str) -> Option<CallStep> {
    steps::all().find(|step| step.name() == name)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "There is no such prompt.").into_response()
}

fn chosen(fields: &Fields) -> Chosen {
    Chosen {
        model: fields.one("model"),
        backup: fields.one("backup"),
    }
}

fn read_custom(fields: &Fields) -> CustomForm {
    CustomForm {
        seen: fields.one("seen"),
        name: fields.one("name"),
        text: fields.one("text"),
        repos: fields.picked("repos"),
        patterns: fields.picked("folders"),
        chosen: chosen(fields),
        ..CustomForm::default()
    }
}

/// A model that can be used now.
fn choice(text: &str, providers: &[Provider]) -> Result<ModelChoice, InvalidStep> {
    let (provider, model) = text.split_once(' ').ok_or(InvalidStep::MissingModel)?;
    let kind = GatewayKind::from_id(provider).ok_or(InvalidStep::MissingModel)?;
    let mut providers = providers.iter();
    // It may have been switched off since the page was shown.
    let is_on = providers.any(|provider| {
        provider.kind == kind && provider.is_usable() && provider.model(model).is_some()
    });
    if !is_on {
        return Err(InvalidStep::MissingModel);
    }
    ModelChoice::new(kind, model)
}

/// Returns nothing when no model was chosen. A stored backup stays although it cannot be used now,
/// until somebody chooses something else.
fn read_models(
    chosen: &Chosen,
    providers: &[Provider],
    stored: Option<&StepModels>,
) -> Result<Option<StepModels>, InvalidStep> {
    if chosen.model.is_empty() {
        return Ok(None);
    }
    let backup = match chosen.backup.as_str() {
        "" | "none" => None,
        text => {
            let kept = stored.and_then(StepModels::backup);
            let kept = kept.filter(|backup| value_of(backup) == text);
            Some(kept.cloned().map_or_else(|| choice(text, providers), Ok)?)
        }
    };
    StepModels::try_from((choice(&chosen.model, providers)?, backup)).map(Some)
}

/// What the page about a step shows besides the step.
#[derive(Default)]
struct StepView {
    /// Missing to show what is stored.
    form: Option<StepForm>,
    /// Shows the version of the repository even if it has none yet.
    is_version: bool,
    /// The ids of rules to show in the text.
    picked: String,
    asks: Option<Asks>,
    told: Told,
}

/// What the page about a custom prompt shows besides the prompt.
#[derive(Default)]
struct CustomView {
    form: CustomForm,
    question: Option<Question>,
    told: Told,
}

/// A question before something is lost.
#[derive(Clone, Copy)]
enum Asks {
    Reset,
    /// Whether the common version should count again.
    Common,
}

impl Admin {
    /// Checks a form. `id` is the prompt it is about.
    async fn draft(
        &self,
        form: &CustomForm,
        repos: &Repos,
        id: Option<i64>,
    ) -> Result<Result<Draft, Refusal>, PageError> {
        let settings = self.settings.load().await?;
        let stored = id.and_then(|id| settings.prompts.custom(id));
        let providers = self.providers.list().await?;
        let models = match read_models(&form.chosen, &providers, stored.map(|own| &own.models)) {
            Ok(Some(models)) => models,
            Ok(None) => match stored {
                Some(stored) => stored.models.clone(),
                None => return Ok(Err(Refusal::Models(InvalidStep::MissingModel))),
            },
            Err(reason) => return Ok(Err(Refusal::Models(reason))),
        };
        let before = stored.map_or_else(ChosenRepos::default, |prompt| prompt.repos.clone());
        let draft = ChosenRepos::read(&form.repos, &repos.known, &before)
            .and_then(|repos| Draft::read(&form.name, &form.text, models, repos, &form.patterns));
        Ok(draft.map_err(Refusal::Invalid))
    }

    async fn step_view(
        &self,
        step: CallStep,
        spot: Spot,
        view: StepView,
    ) -> Result<Response, PageError> {
        let Some(default) = steps::default_prompt(step) else {
            return Ok(not_found());
        };
        let Some(repos) = self.repos_at(spot.seen()).await? else {
            return Ok(unknown_repo());
        };
        let common = self.settings.load().await?;
        let version = match repos.current() {
            None => {
                let versions = common.prompts.versions.iter();
                let versions = versions.filter(|version| version.step == step);
                let named = versions.filter_map(|own| Some((own.repo.clone()?, own.repo_id)));
                Version::Common {
                    others: named.collect(),
                }
            }
            Some(repo) => {
                let is_new = common.prompts.version(repo.repo_id, step).is_none();
                if is_new && !view.is_version {
                    Version::CommonIn
                } else {
                    Version::Of {
                        repo: repo.repo.clone(),
                        is_new,
                    }
                }
            }
        };
        let question = match (view.asks, &version) {
            (Some(Asks::Common), Version::Of { is_new: false, .. }) => {
                Some(page::ask_common(&common, step, spot))
            }
            (Some(Asks::Reset), Version::Common { .. } | Version::CommonIn) => {
                Some(page::ask_reset(&common, step, spot))
            }
            _ => None,
        };
        let of_repo = spot.repo.filter(|_| matches!(version, Version::Of { .. }));
        let seen = common.version_state(of_repo, step);
        let settings = match spot.repo {
            Some(repo) => common.in_repo(repo),
            None => common,
        };
        let form = view.form.unwrap_or_else(|| {
            let mut form = StepForm::stored(&settings, step, seen);
            form.pick(&view.picked);
            form
        });
        let detail = StepDetail {
            step,
            default,
            version,
            place: spot,
            providers: self.providers.list().await?,
            form,
            settings,
        };
        let settings = detail.settings.clone();
        let detail = PromptDetail::Step(Box::new(detail));
        self.prompts_page(detail, settings, repos, spot, question, view.told)
            .await
    }

    /// Shows the first prompt that an admin has written, or how to write one.
    async fn first_custom(&self, spot: Spot, told: Told) -> Result<Response, PageError> {
        let Some(repos) = self.repos_at(spot.seen()).await? else {
            return Ok(unknown_repo());
        };
        let settings = match spot.repo {
            Some(repo) => self.settings.show_for(repo).await?,
            None => self.settings.load().await?,
        };
        if let Some(first) = settings.prompts.custom.first() {
            return self.stored_custom(first.id, spot, false, "", told).await;
        }
        let detail = PromptDetail::Explained(Explained {
            title: "No custom prompts yet",
            text: "A custom prompt looks for what you ask in every review. Press \"New prompt\" and write what to look for, such as a migration that locks a large table.".to_owned(),
        });
        self.prompts_page(detail, settings, repos, spot, None, told)
            .await
    }

    async fn stored_custom(
        &self,
        id: i64,
        spot: Spot,
        asks_delete: bool,
        picked: &str,
        told: Told,
    ) -> Result<Response, PageError> {
        let Some(repos) = self.repos_at(spot.seen()).await? else {
            return Ok(unknown_repo());
        };
        let settings = self.settings.load().await?;
        let Some(prompt) = settings.prompts.custom(id) else {
            return Ok(Redirect::to(&spot.at(PROMPTS)).into_response());
        };
        let mut form = CustomForm::stored(prompt, &repos.known);
        form.pick(picked);
        let view = CustomView {
            form,
            question: asks_delete.then(|| page::ask_delete(prompt, spot)),
            told,
        };
        self.custom_view(settings, repos, spot, Some(id), view)
            .await
    }

    async fn custom_view(
        &self,
        settings: Settings,
        repos: Repos,
        spot: Spot,
        id: Option<i64>,
        view: CustomView,
    ) -> Result<Response, PageError> {
        let cost = match id {
            Some(id) => self.runs.prompt_cost(id, COST_DAYS).await?,
            None => None,
        };
        let stored = id.and_then(|id| settings.prompts.custom(id));
        let detail = CustomDetail {
            id,
            is_on: stored.is_some_and(|prompt| prompt.is_on),
            reach: stored.map_or_else(ChosenRepos::default, |prompt| prompt.repos.clone()),
            providers: self.providers.list().await?,
            names: settings.names.clone(),
            repos: repos.clone(),
            place: spot,
            form: view.form,
            cost,
        };
        let detail = PromptDetail::Custom(Box::new(detail));
        let settings = match spot.repo {
            Some(repo) => settings.in_repo(repo),
            None => settings,
        };
        self.prompts_page(detail, settings, repos, spot, view.question, view.told)
            .await
    }

    async fn prompts_page(
        &self,
        detail: PromptDetail,
        settings: Settings,
        repos: Repos,
        spot: Spot,
        question: Option<Question>,
        told: Told,
    ) -> Result<Response, PageError> {
        let (step, custom) = match &detail {
            PromptDetail::Step(detail) => (Some(detail.step), None),
            PromptDetail::Custom(detail) => (None, Some(detail.id)),
            PromptDetail::Explained(_) => (None, None),
        };
        let here = match (step, custom.flatten()) {
            (Some(step), _) => step_page(step),
            (None, Some(id)) => page::custom_page(id),
            (None, None) if custom.is_some() => format!("{PROMPTS}/new"),
            (None, None) => PROMPTS.to_owned(),
        };
        let providers = self.providers.list().await?;
        let shown = StepGroup::ALL.into_iter();
        let mut groups: Vec<_> = shown
            .filter(|group| spot.show.has(*group))
            .map(|group| Group {
                title: group.title(),
                rows: page::step_rows(&settings, &providers, group, step, spot),
                bulk: None,
            })
            .collect();
        if spot.show.has_custom() {
            let prompts = settings.prompts.custom.iter();
            groups.push(Group {
                title: "Custom",
                rows: prompts
                    .map(|prompt| page::custom_row(prompt, custom.flatten(), &repos, spot))
                    .collect(),
                bulk: None,
            });
        }
        let list = List {
            filters: spot.filters(),
            groups,
            empty: "No custom prompts yet.",
            here: spot.at(&here),
            ..List::default()
        };
        SetupPage {
            nav: Nav::Prompts,
            stay: step.map_or_else(|| PROMPTS.to_owned(), step_page),
            show: (spot.show != Show::All).then(|| spot.show.value()),
            repos,
            starts: self.starts(&settings).await?,
            refresh_seconds: None,
            alerts: self.alerts(&settings).await?,
            actions: NewButton {
                href: spot.new_page(),
                text: "New prompt",
            },
            list_id: "prompts",
            list,
            detail,
            question,
            told,
        }
        .respond()
    }

    /// What cannot run for want of a model, and whether the settings can be read at all.
    async fn alerts(&self, settings: &Settings) -> Result<Vec<String>, PageError> {
        let mut alerts = Vec::from_iter(self.unreadable_settings().await?);
        let missing = settings.missing(&self.providers.list().await?);
        alerts.extend(missing.iter().map(|missing| format!("{missing}.")));
        Ok(alerts)
    }
}

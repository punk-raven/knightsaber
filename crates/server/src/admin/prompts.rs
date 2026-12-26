//! What each step tells its model, and the prompts that an admin has written.

use axum::Router;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use knightsaber_llm::{CallStep, GatewayKind};
use proa::WebRenderSync;
use serde::Deserialize;

use super::notice::{Done, Refusal};
use super::pages::prompts::{
    Chosen, CustomForm, CustomPage, ListPage, Question, StepForm, StepPage,
};
use super::pages::{Nav, Page};
use super::settings::done;
use super::{Admin, MAX_PROMPT_BYTES, PageError};
use crate::knowledge::KnownRepo;
use crate::prompts::{DefaultChoice, Draft, Refused, RepoRef, StepEdit, read_text};
use crate::providers::Provider;
use crate::settings::{InvalidStep, Mode, ModelChoice, Settings, StepModels};
use crate::steps;

/// The costs of custom prompts are added up for this time.
const COST_DAYS: i32 = 30;

pub(super) fn routes() -> Router<Admin> {
    let forms = Router::new()
        .route("/prompts/steps/{step}", get(show_step).post(save_step))
        .route("/prompts/new", get(show_new).post(add))
        .route("/prompts/custom/{id}", get(show_custom).post(save_custom))
        .route("/prompts/preview", post(preview))
        .layer(DefaultBodyLimit::max(MAX_PROMPT_BYTES));
    Router::new()
        .route("/prompts", get(show_list))
        .route("/prompts/folders", get(folders))
        .route("/prompts/steps/{step}/switch", post(switch_step))
        .route("/prompts/steps/{step}/default", post(choose_default))
        .route("/prompts/steps/{step}/reset", get(ask_reset))
        .route("/prompts/custom/{id}/switch", post(switch_custom))
        .route(
            "/prompts/custom/{id}/delete",
            get(ask_delete).post(delete_custom),
        )
        .merge(forms)
}

#[derive(Deserialize)]
struct PageQuery {
    done: Option<Done>,
}

async fn show_list(
    State(admin): State<Admin>,
    Query(query): Query<PageQuery>,
) -> Result<Response, PageError> {
    admin.prompts_page(query.done, None, None).await
}

/// Which way a switch goes.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OnOff {
    On,
    Off,
}

#[derive(Deserialize)]
struct SwitchForm {
    switch: OnOff,
}

async fn switch_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let is_on = form.switch == OnOff::On;
    admin
        .settings
        .change(|settings| settings.switch(step, is_on))
        .await?;
    tracing::info!(%step, is_on, "step switched");
    Ok(done("/prompts", Done::Saved))
}

async fn show_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let settings = admin.settings.load().await?;
    let form = StepForm::stored(&settings, step);
    admin.step_page(settings, step, form, false).await
}

async fn save_step(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let fields = Fields(fields);
    let chosen = fields.chosen();
    let mut form = StepForm {
        seen: fields.one("seen"),
        text: fields.one("text"),
        is_shared: !fields.one("shared").is_empty(),
        chosen: chosen.clone(),
        refusal: None,
        theirs: None,
    };
    let providers = admin.providers.list().await?;
    let edit = read_models(&chosen, &providers)
        .map_err(Refusal::Models)
        .and_then(|models| {
            Ok(StepEdit {
                text: read_text(&form.text).map_err(Refusal::Prompt)?,
                models,
                is_shared: form.is_shared,
            })
        });
    let refusal = match edit {
        Err(refusal) => refusal,
        Ok(edit) => match admin.settings.save_step(step, &form.seen, edit).await? {
            Ok(()) => {
                admin.queue.resume_over_limit().await?;
                tracing::info!(%step, "prompt changed");
                return Ok(done("/prompts", Done::Saved));
            }
            Err(refused) => Refusal::Refused(refused),
        },
    };
    let settings = admin.settings.load().await?;
    if refusal == Refusal::Refused(Refused::Changed) {
        // Saving again is a decision, now that the other text can be seen.
        form.seen = settings.step_state(step);
        form.theirs = Some(settings.step_text(step));
    }
    form.refusal = Some(refusal);
    refused(admin.step_page(settings, step, form, false).await?)
}

#[derive(Deserialize)]
struct DefaultForm {
    seen: String,
    choice: TakeOrKeep,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TakeOrKeep {
    Take,
    Keep,
}

async fn choose_default(
    State(admin): State<Admin>,
    Path(step): Path<String>,
    Form(form): Form<DefaultForm>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let (choice, told) = match form.choice {
        TakeOrKeep::Take => (DefaultChoice::Take, Done::Reset),
        TakeOrKeep::Keep => (DefaultChoice::Keep, Done::Saved),
    };
    let result = admin
        .settings
        .choose_default(step, &form.seen, choice)
        .await?;
    if let Err(refused) = result {
        return admin.refuse_list(Refusal::Refused(refused)).await;
    }
    tracing::info!(%step, "default prompt chosen or kept");
    Ok(done("/prompts", told))
}

async fn ask_reset(
    State(admin): State<Admin>,
    Path(step): Path<String>,
) -> Result<Response, PageError> {
    let Some(step) = read_step(&step) else {
        return Ok(not_found());
    };
    let settings = admin.settings.load().await?;
    let form = StepForm::stored(&settings, step);
    admin.step_page(settings, step, form, true).await
}

async fn show_new(State(admin): State<Admin>) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    // Most people want the model that already looks for bugs.
    let chosen = Chosen::from(settings.models(CallStep::Find));
    let form = CustomForm {
        chosen,
        ..CustomForm::default()
    };
    admin.custom_page(settings, None, form).await
}

async fn show_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    let Some(prompt) = settings.prompts.custom(id) else {
        return Ok(Redirect::to("/prompts").into_response());
    };
    let known = admin.knowledge.repos().await?;
    let form = CustomForm::stored(prompt, &known);
    admin.custom_page(settings, Some(id), form).await
}

async fn add(
    State(admin): State<Admin>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let mut form = read_custom(&Fields(fields));
    let refusal = match admin.draft(&form, None).await? {
        Err(refusal) => refusal,
        Ok(draft) => match admin.settings.add_custom(&draft).await? {
            Ok(is_on) => {
                tracing::info!(is_on, "custom prompt added");
                let told = if is_on {
                    Done::Created
                } else {
                    Done::CreatedOff
                };
                return Ok(done("/prompts", told));
            }
            Err(refused) => Refusal::Refused(refused),
        },
    };
    form.refusal = Some(refusal);
    let settings = admin.settings.load().await?;
    refused(admin.custom_page(settings, None, form).await?)
}

async fn save_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let mut form = read_custom(&Fields(fields));
    let refusal = match admin.draft(&form, Some(id)).await? {
        Err(refusal) => refusal,
        Ok(draft) => match admin.settings.save_custom(id, &form.seen, &draft).await? {
            Ok(()) => {
                admin.queue.resume_over_limit().await?;
                tracing::info!(id, "custom prompt changed");
                return Ok(done("/prompts", Done::Saved));
            }
            Err(refused) => Refusal::Refused(refused),
        },
    };
    let settings = admin.settings.load().await?;
    let stored = settings.prompts.custom(id);
    if refusal == Refusal::Refused(Refused::Changed)
        && let Some(stored) = stored
    {
        form.seen = stored.state();
        form.theirs = Some(stored.text.clone());
    }
    // A prompt that is gone can still be saved as a new one.
    let id = stored.map(|_| id);
    let refusal = match id {
        Some(_) => refusal,
        None => Refusal::Refused(Refused::Gone),
    };
    form.refusal = Some(refusal);
    refused(admin.custom_page(settings, id, form).await?)
}

async fn switch_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let is_on = form.switch == OnOff::On;
    if let Err(refused) = admin.settings.switch_custom(id, is_on).await? {
        return admin.refuse_list(Refusal::Refused(refused)).await;
    }
    tracing::info!(id, is_on, "custom prompt switched");
    Ok(done("/prompts", Done::Saved))
}

async fn ask_delete(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    let Some(prompt) = settings.prompts.custom(id) else {
        return Ok(Redirect::to("/prompts").into_response());
    };
    let question = Question {
        id,
        name: prompt.name.clone(),
    };
    admin.prompts_page(None, None, Some(question)).await
}

async fn delete_custom(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
) -> Result<Response, PageError> {
    admin.settings.delete_custom(id).await?;
    tracing::info!(id, "custom prompt deleted");
    Ok(done("/prompts", Done::Deleted))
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

fn read_step(name: &str) -> Option<CallStep> {
    steps::all().find(|step| step.name() == name)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "There is no such prompt.").into_response()
}

fn refused(page: Response) -> Result<Response, PageError> {
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// The fields of a form of which some can be sent several times.
struct Fields(Vec<(String, String)>);

impl Fields {
    fn one(&self, wanted: &str) -> String {
        let mut fields = self.0.iter();
        let field = fields.find(|(name, _)| name == wanted);
        field.map(|(_, value)| value.clone()).unwrap_or_default()
    }

    fn all(&self, wanted: &str) -> Vec<String> {
        let fields = self.0.iter();
        let fields = fields.filter(|(name, value)| name == wanted && !value.trim().is_empty());
        fields.map(|(_, value)| value.trim().to_owned()).collect()
    }

    fn chosen(&self) -> Chosen {
        Chosen {
            model: self.one("model"),
            backup: self.one("backup"),
        }
    }
}

fn read_custom(fields: &Fields) -> CustomForm {
    // Without a script, this is the only way to take a chip away.
    let list = |name: &str| {
        let is_cleared = !fields.one(&format!("clear_{name}")).is_empty();
        let mut list = fields.all(name);
        if is_cleared {
            // The field to type in comes after the chips.
            let typed = fields.0.iter().rfind(|(own, _)| own == name);
            let typed = typed.map(|(_, value)| value.trim().to_owned());
            list = typed.into_iter().filter(|own| !own.is_empty()).collect();
        }
        list
    };
    CustomForm {
        seen: fields.one("seen"),
        name: fields.one("name"),
        text: fields.one("text"),
        repos: list("repos"),
        patterns: list("folders"),
        chosen: fields.chosen(),
        refusal: None,
        theirs: None,
    }
}

/// Returns nothing when no model was chosen.
fn read_models(chosen: &Chosen, providers: &[Provider]) -> Result<Option<StepModels>, InvalidStep> {
    let choice = |text: &str| {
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
    };
    if chosen.model.is_empty() {
        return Ok(None);
    }
    let backup = match chosen.backup.as_str() {
        "" | "none" => None,
        text => Some(choice(text)?),
    };
    StepModels::try_from((choice(&chosen.model)?, backup)).map(Some)
}

impl Admin {
    /// Checks a form. `id` is the prompt it is about, whose repositories can still be chosen when
    /// Knightsaber is not installed on them any more.
    async fn draft(
        &self,
        form: &CustomForm,
        id: Option<i64>,
    ) -> Result<Result<Draft, Refusal>, PageError> {
        let settings = self.settings.load().await?;
        let stored = id.and_then(|id| settings.prompts.custom(id));
        let providers = self.providers.list().await?;
        let models = match read_models(&form.chosen, &providers) {
            Ok(Some(models)) => models,
            Ok(None) => match stored {
                Some(stored) => stored.models.clone(),
                None => return Ok(Err(Refusal::Models(InvalidStep::MissingModel))),
            },
            Err(reason) => return Ok(Err(Refusal::Models(reason))),
        };
        let known = self.knowledge.repos().await?;
        let known = known
            .into_iter()
            .map(|KnownRepo { repo_id, repo, .. }| RepoRef {
                id: repo_id,
                name: repo,
            });
        let kept = stored.into_iter().flat_map(|prompt| prompt.repos.clone());
        let known: Vec<_> = known.chain(kept).collect();
        let draft = Draft::read(
            &form.name,
            &form.text,
            models,
            &form.repos,
            &form.patterns,
            &known,
        );
        Ok(draft.map_err(Refusal::Prompt))
    }

    async fn refuse_list(&self, refusal: Refusal) -> Result<Response, PageError> {
        refused(self.prompts_page(None, Some(refusal), None).await?)
    }

    async fn prompts_page(
        &self,
        done: Option<Done>,
        refusal: Option<Refusal>,
        question: Option<Question>,
    ) -> Result<Response, PageError> {
        let settings = self.settings.load().await?;
        let providers = self.providers.list().await?;
        let page = ListPage {
            missing: settings.missing(&providers),
            costs: self.runs.prompt_costs(COST_DAYS).await?,
            known: self.knowledge.repos().await?,
            settings,
            done,
            refusal,
            question,
        };
        self.respond(page.settings.mode, page)
    }

    async fn step_page(
        &self,
        settings: Settings,
        step: CallStep,
        form: StepForm,
        asks_reset: bool,
    ) -> Result<Response, PageError> {
        let Some(default) = steps::default_prompt(step) else {
            return Ok(not_found());
        };
        let page = StepPage {
            step,
            default,
            providers: self.providers.list().await?,
            form,
            asks_reset,
            settings,
        };
        self.respond(page.settings.mode, page)
    }

    async fn custom_page(
        &self,
        settings: Settings,
        id: Option<i64>,
        form: CustomForm,
    ) -> Result<Response, PageError> {
        let page = CustomPage {
            id,
            providers: self.providers.list().await?,
            repos: self.knowledge.repos().await?,
            form,
        };
        self.respond(settings.mode, page)
    }

    fn respond(&self, mode: Mode, content: impl WebRenderSync) -> Result<Response, PageError> {
        Page {
            nav: Nav::Prompts,
            is_live: mode == Mode::Live,
            refresh_seconds: None,
            content,
        }
        .respond()
    }
}

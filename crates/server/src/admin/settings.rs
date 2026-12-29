//! The settings: the mode, the checks, the limits, the providers and GitHub.

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::Uri;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use knightsaber_llm::GatewayKind;
use serde::Deserialize;

use super::agent_setup::{Fields, refused};
use super::notice::{Done, Refusal};
use super::pages::add_provider::Dialog;
use super::pages::columns::Told;
use super::pages::settings::{
    AutomationSettings, MemoryPage, NO_MODEL, ProofAndRuleSettings, ProviderList, ProviderRow,
    ReviewSettings, SectionContent, SettingsPage, SpendingSettings,
};
use super::pages::starts::{ProofStart, Starts};
use super::pages::{Nav, Page};
use super::{Admin, PageError};
use crate::proofs::{AutomaticProofs, ProofSettings, RunnerChoice};
use crate::repos::ChosenRepos;
use crate::scans::read_private_packages;
use crate::settings::{AnswersMode, InvalidStep, Limits, Mode, ModelChoice, Settings, StepModels};
use crate::steps::{self, StepGroup};
use crate::unread::read_ignored;

/// The limit for the model calls of one proof.
pub(super) const LOWEST_PROOF_USD: f64 = 0.1;
pub(super) const HIGHEST_PROOF_USD: f64 = 100.0;

const UNREADABLE: &str = "The stored settings cannot be read. Until they are repaired, the \
    defaults count and no change is saved. The log of the server says what is wrong with them.";

/// The parts of the settings. Each has its own address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Section {
    #[default]
    Reviews,
    Automation,
    ProofsAndRules,
    Memory,
    Spending,
    Providers,
    GitHub,
}

impl Section {
    pub const ALL: [Self; 7] = [
        Self::Reviews,
        Self::Automation,
        Self::ProofsAndRules,
        Self::Memory,
        Self::Spending,
        Self::Providers,
        Self::GitHub,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Reviews => "Reviews",
            Self::Automation => "Automation",
            Self::ProofsAndRules => "Proofs and rules",
            Self::Memory => "Memory",
            Self::Spending => "Spending",
            Self::Providers => "Providers",
            Self::GitHub => "GitHub",
        }
    }

    pub const fn page(self) -> &'static str {
        match self {
            Self::Reviews => "/settings",
            Self::Automation => "/settings/automation",
            Self::ProofsAndRules => "/settings/proofs-and-rules",
            Self::Memory => "/settings/memory",
            Self::Spending => "/settings/spending",
            Self::Providers => "/settings/providers",
            Self::GitHub => "/settings/github",
        }
    }
}

pub(super) fn routes() -> Router<Admin> {
    let show = |section| {
        get(
            move |State(admin): State<Admin>, Query(query): Query<SettingsQuery>| async move {
                show(admin, section, query).await
            },
        )
    };
    Router::new()
        .route(Section::Reviews.page(), show(Section::Reviews))
        .route(Section::Automation.page(), show(Section::Automation))
        .route(
            Section::ProofsAndRules.page(),
            show(Section::ProofsAndRules).post(save_proofs_and_rules),
        )
        // The name of the part above in earlier versions.
        .route(
            "/settings/agent-setup",
            get(async || Redirect::to(Section::ProofsAndRules.page())).post(save_proofs_and_rules),
        )
        .route(
            "/settings/automatic-reviews",
            post(switch_automatic_reviews),
        )
        .route(
            Section::Memory.page(),
            show(Section::Memory).post(switch_memory),
        )
        .route("/settings/memory/comments", post(switch_comments))
        .route("/settings/memory/model", post(choose_embedding))
        .route(Section::Spending.page(), show(Section::Spending))
        .route(Section::Providers.page(), show(Section::Providers))
        .route(Section::GitHub.page(), show(Section::GitHub))
        .route("/settings/mode", post(save_mode))
        .route("/settings/answers", post(save_answers))
        .route("/settings/limits", post(save_limits))
        .route("/settings/checks", post(switch_check))
        .route("/settings/private-packages", post(save_private_packages))
        .route("/settings/ignored-paths", post(save_ignored_paths))
        .route("/settings/previews", post(switch_previews))
        .route("/settings/automatic-proofs", post(switch_automatic_proofs))
        .route(
            "/settings/automatic-proofs/scope",
            post(save_automatic_proofs),
        )
        .route("/settings/zero-retention", post(switch_zero_retention))
}

#[derive(Deserialize)]
struct SettingsQuery {
    ask: Option<String>,
    done: Option<Done>,
    /// The providers whose models are shown.
    #[serde(default)]
    models: String,
}

async fn show(admin: Admin, section: Section, query: SettingsQuery) -> Result<Response, PageError> {
    let extra = Extra {
        section,
        asks_live: query.ask.as_deref() == Some("live"),
        asks_live_answers: query.ask.as_deref() == Some("answers"),
        done: query.done,
        open: read_open(&query.models),
        ..Extra::default()
    };
    admin.settings_page(extra).await
}

/// Reads which providers show their models.
fn read_open(models: &str) -> Vec<GatewayKind> {
    let ids: Vec<_> = models.split(',').collect();
    let kinds = GatewayKind::ALL.into_iter();
    kinds.filter(|kind| ids.contains(&kind.id())).collect()
}

/// The same, from the address of the list that a form came from.
pub(super) fn open_in(back: &str) -> Option<Vec<GatewayKind>> {
    let uri: Uri = back.parse().ok()?;
    let is_ours = uri.authority().is_none() && uri.path() == Section::Providers.page();
    let Query(query) = Query::<SettingsQuery>::try_from_uri(&uri).ok()?;
    is_ours.then(|| read_open(&query.models))
}

#[derive(Deserialize)]
struct ModeForm {
    mode: ModeChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModeChoice {
    Silent,
    /// Asks first, because everyone on a pull request will see it.
    Live,
    LiveForSure,
}

async fn save_mode(
    State(admin): State<Admin>,
    Form(ModeForm { mode }): Form<ModeForm>,
) -> Result<Response, PageError> {
    let mode = match mode {
        ModeChoice::Silent => Mode::Silent,
        ModeChoice::Live => return Ok(Redirect::to("/settings?ask=live").into_response()),
        ModeChoice::LiveForSure => Mode::Live,
    };
    admin
        .settings
        .change(|settings| settings.mode = mode)
        .await?;
    tracing::info!(?mode, "review mode changed");
    Ok(done("/settings", Done::Saved))
}

#[derive(Deserialize)]
struct AnswersForm {
    mode: AnswersChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnswersChoice {
    Off,
    Silent,
    /// Asks first, like the one for reviews.
    Live,
    LiveForSure,
}

async fn save_answers(
    State(admin): State<Admin>,
    Form(AnswersForm { mode }): Form<AnswersForm>,
) -> Result<Response, PageError> {
    let mode = match mode {
        AnswersChoice::Off => AnswersMode::Off,
        AnswersChoice::Silent => AnswersMode::Silent,
        AnswersChoice::Live => return Ok(Redirect::to("/settings?ask=answers").into_response()),
        AnswersChoice::LiveForSure => AnswersMode::Live,
    };
    admin
        .settings
        .change(|settings| settings.answers = mode)
        .await?;
    tracing::info!(?mode, "mode for answers changed");
    Ok(done("/settings", Done::Saved))
}

/// The checks to switch, and to what. Every switch on the page sends only itself.
#[derive(Debug, Clone, Copy, Deserialize)]
struct ChecksForm {
    rules: Option<bool>,
    comments: Option<bool>,
    callers: Option<bool>,
    copies: Option<bool>,
    lookups: Option<bool>,
    ticket: Option<bool>,
    secrets: Option<bool>,
    packages: Option<bool>,
    patterns: Option<bool>,
    setup: Option<bool>,
}

async fn switch_check(
    State(admin): State<Admin>,
    Form(form): Form<ChecksForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| {
            let docs = &mut settings.docs;
            docs.rules = form.rules.unwrap_or(docs.rules);
            docs.comments = form.comments.unwrap_or(docs.comments);
            settings.shows_callers = form.callers.unwrap_or(settings.shows_callers);
            settings.finds_copies = form.copies.unwrap_or(settings.finds_copies);
            settings.looks_up = form.lookups.unwrap_or(settings.looks_up);
            settings.checks_ticket = form.ticket.unwrap_or(settings.checks_ticket);
            let scans = &mut settings.scans;
            scans.secrets = form.secrets.unwrap_or(scans.secrets);
            scans.packages = form.packages.unwrap_or(scans.packages);
            scans.patterns = form.patterns.unwrap_or(scans.patterns);
            scans.setup = form.setup.unwrap_or(scans.setup);
        })
        .await?;
    tracing::info!(?form, "checks switched");
    Ok(done("/settings", Done::Saved))
}

#[derive(Deserialize)]
struct PrivatePackagesForm {
    names: String,
}

async fn save_private_packages(
    State(admin): State<Admin>,
    Form(PrivatePackagesForm { names }): Form<PrivatePackagesForm>,
) -> Result<Response, PageError> {
    let private = match read_private_packages(&names) {
        Ok(private) => private,
        Err(reason) => {
            let extra = Extra {
                refusal: Some(Refusal::PrivatePackages(reason)),
                private_packages: Some(names),
                ..Extra::default()
            };
            return Ok(refused(admin.settings_page(extra).await?));
        }
    };
    let count = private.len();
    admin
        .settings
        .change(|settings| settings.scans.private_packages = private)
        .await?;
    tracing::info!(count, "names of private packages changed");
    Ok(done("/settings", Done::Saved))
}

#[derive(Deserialize)]
struct IgnoredPathsForm {
    paths: String,
}

async fn save_ignored_paths(
    State(admin): State<Admin>,
    Form(IgnoredPathsForm { paths }): Form<IgnoredPathsForm>,
) -> Result<Response, PageError> {
    let ignored = match read_ignored(&paths) {
        Ok(ignored) => ignored,
        Err(reason) => {
            let extra = Extra {
                refusal: Some(Refusal::IgnoredPaths(reason)),
                ignored_paths: Some(paths),
                ..Extra::default()
            };
            return Ok(refused(admin.settings_page(extra).await?));
        }
    };
    let count = ignored.len();
    admin
        .settings
        .change(|settings| settings.ignored_paths = ignored)
        .await?;
    tracing::info!(count, "files to leave out changed");
    Ok(done("/settings", Done::Saved))
}

#[derive(Deserialize)]
struct LimitsForm {
    daily_usd: String,
    review_usd: String,
    answers_usd: String,
}

async fn save_limits(
    State(admin): State<Admin>,
    Form(form): Form<LimitsForm>,
) -> Result<Response, PageError> {
    let section = Section::Spending;
    let fields = [&form.daily_usd, &form.review_usd, &form.answers_usd];
    let [Some(daily), Some(review), Some(answers)] =
        fields.map(|text| dollars(text, Limits::HIGHEST_USD))
    else {
        return admin.refuse(section, Refusal::Amount).await;
    };
    let reading = admin.settings.load().await?.reading_usd;
    if reading > daily {
        return admin.refuse(section, Refusal::DayBelowReading).await;
    }
    let Ok(limits) = Limits::new(daily, review) else {
        return admin.refuse(section, Refusal::Limits).await;
    };
    admin
        .settings
        .change(|settings| {
            settings.limits = limits;
            settings.answers_usd = answers;
        })
        .await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(?limits, answers, "spending limits changed");
    Ok(done(section.page(), Done::Saved))
}

#[derive(Deserialize)]
struct ProofsAndRulesForm {
    proof_usd: String,
    proof_minutes: String,
    reading_usd: String,
    runner: RunnerChoice,
}

async fn save_proofs_and_rules(
    State(admin): State<Admin>,
    Form(form): Form<ProofsAndRulesForm>,
) -> Result<Response, PageError> {
    let section = Section::ProofsAndRules;
    let proof = form.proof_usd.trim().parse::<f64>().ok();
    let proof = proof.filter(|usd| (LOWEST_PROOF_USD..=HIGHEST_PROOF_USD).contains(usd));
    let Some(limit_usd) = proof else {
        return admin.refuse(section, Refusal::ProofAmount).await;
    };
    let allowed = ProofSettings::LOWEST_MINUTES..=ProofSettings::HIGHEST_MINUTES;
    let minutes = form.proof_minutes.trim().parse::<u32>().ok();
    let Some(limit_minutes) = minutes.filter(|minutes| allowed.contains(minutes)) else {
        return admin.refuse(section, Refusal::ProofMinutes).await;
    };
    let Some(reading) = dollars(&form.reading_usd, Limits::HIGHEST_USD) else {
        return admin.refuse(section, Refusal::Amount).await;
    };
    if reading > admin.settings.load().await?.limits.daily_usd {
        return admin.refuse(section, Refusal::Limits).await;
    }
    let runner = form.runner;
    // First, because it is refused when the stored settings cannot be read.
    admin
        .settings
        .change(|settings| settings.reading_usd = reading)
        .await?;
    admin
        .proofs
        .change_settings(|settings| {
            settings.limit_usd = limit_usd;
            settings.limit_minutes = limit_minutes;
            settings.runner = runner;
        })
        .await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(
        limit_usd,
        limit_minutes,
        reading,
        ?runner,
        "limits for proofs and rules changed"
    );
    Ok(done(section.page(), Done::Saved))
}

#[derive(Deserialize)]
struct MemoryForm {
    memory: bool,
}

async fn switch_memory(
    State(admin): State<Admin>,
    Form(MemoryForm { memory }): Form<MemoryForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| settings.memory.is_on = memory)
        .await?;
    admin.reviewer.memories.settings_changed();
    tracing::info!(memory, "memory switched");
    Ok(done(Section::Memory.page(), Done::Saved))
}

#[derive(Deserialize)]
struct CommentsForm {
    comments: bool,
}

async fn switch_comments(
    State(admin): State<Admin>,
    Form(CommentsForm { comments }): Form<CommentsForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| settings.memory.comments.switch(comments))
        .await?;
    tracing::info!(comments, "learning from review comments switched");
    Ok(done(Section::Memory.page(), Done::Saved))
}

#[derive(Deserialize)]
struct EmbeddingForm {
    /// Either the provider and the model, or the provider alone with the model beside it.
    provider: String,
    #[serde(default)]
    model: Option<String>,
}

/// Chooses the model for the search by meaning. Any name is taken, because the lists of the providers
/// leave these models out.
async fn choose_embedding(
    State(admin): State<Admin>,
    Form(EmbeddingForm { provider, model }): Form<EmbeddingForm>,
) -> Result<Response, PageError> {
    let section = Section::Memory;
    let (provider, model) = match (&model, provider.split_once(' ')) {
        (Some(model), _) => (provider.as_str(), model.as_str()),
        (None, Some(pair)) => pair,
        (None, None) => (provider.as_str(), ""),
    };
    let chosen = if provider == NO_MODEL {
        None
    } else {
        let kind = GatewayKind::from_id(provider).filter(|kind| kind.has_embeddings());
        let choice = kind
            .ok_or(InvalidStep::MissingModel)
            .and_then(|kind| ModelChoice::new(kind, model));
        match choice {
            Ok(choice) => Some(choice),
            Err(reason) => return admin.refuse(section, Refusal::Models(reason)).await,
        }
    };
    tracing::info!(?chosen, "model for the search by meaning chosen");
    admin
        .settings
        .change(|settings| settings.memory.embedding = chosen)
        .await?;
    admin.reviewer.memories.settings_changed();
    Ok(done(section.page(), Done::Saved))
}

#[derive(Deserialize)]
struct PreviewsForm {
    previews: bool,
}

async fn switch_previews(
    State(admin): State<Admin>,
    Form(PreviewsForm { previews }): Form<PreviewsForm>,
) -> Result<Response, PageError> {
    admin
        .proofs
        .change_settings(|settings| settings.public_previews = previews)
        .await?;
    tracing::info!(previews, "previews in comments switched");
    Ok(done(Section::ProofsAndRules.page(), Done::Saved))
}

#[derive(Deserialize)]
struct StartForm {
    mode: StartChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StartChoice {
    Automatic,
    Manual,
}

async fn switch_automatic_reviews(
    State(admin): State<Admin>,
    Form(StartForm { mode }): Form<StartForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| settings.review_start.switch(mode == StartChoice::Manual))
        .await?;
    tracing::info!(?mode, "start of reviews changed");
    Ok(done(Section::Automation.page(), Done::Saved))
}

async fn switch_automatic_proofs(
    State(admin): State<Admin>,
    Form(StartForm { mode }): Form<StartForm>,
) -> Result<Response, PageError> {
    let is_on = mode == StartChoice::Automatic;
    admin
        .proofs
        .change_settings(|settings| settings.automatic.switch(is_on))
        .await?;
    tracing::info!(?mode, "start of proofs changed");
    Ok(done(Section::Automation.page(), Done::Saved))
}

/// Saves how many proofs start by themselves, and in which repositories.
async fn save_automatic_proofs(
    State(admin): State<Admin>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let section = Section::Automation;
    let fields = Fields(fields);
    let a_day = fields.one("a_day").trim().parse::<u32>().ok();
    let Some(a_day) = a_day.filter(|a_day| (1..=AutomaticProofs::HIGHEST_A_DAY).contains(a_day))
    else {
        return admin.refuse(section, Refusal::ProofsADay).await;
    };
    let known = admin.knowledge.repos().await?;
    let stored = admin.proofs.settings().await?.automatic.repos;
    let repos = match ChosenRepos::read(&fields.picked("repos"), &known, &stored) {
        Ok(repos) => repos,
        Err(reason) => return admin.refuse(section, Refusal::Invalid(reason)).await,
    };
    tracing::info!(a_day, repos = ?repos.ids(), "scope of proofs that start by themselves changed");
    admin
        .proofs
        .change_settings(|settings| {
            settings.automatic.a_day = a_day;
            settings.automatic.choose(repos);
        })
        .await?;
    Ok(done(section.page(), Done::Saved))
}

#[derive(Deserialize)]
struct ZeroRetentionForm {
    is_on: bool,
}

async fn switch_zero_retention(
    State(admin): State<Admin>,
    Form(ZeroRetentionForm { is_on }): Form<ZeroRetentionForm>,
) -> Result<Response, PageError> {
    admin
        .settings
        .change(|settings| settings.zero_retention.is_on = is_on)
        .await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(is_on, "zero data retention switched");
    Ok(done(Section::Providers.page(), Done::Saved))
}

/// Reads an amount that is a sensible limit.
pub(super) fn dollars(text: &str, most: f64) -> Option<f64> {
    let usd: f64 = text.trim().parse().ok()?;
    (Limits::LOWEST_USD..=most).contains(&usd).then_some(usd)
}

/// Goes back to a page, which says once what was done.
pub(super) fn done(page: &str, done: Done) -> Response {
    Redirect::to(&format!("{page}{}", done_query(page, done))).into_response()
}

/// What to add to the address of a page.
pub(super) fn done_query(page: &str, done: Done) -> String {
    let query = serde_urlencoded::to_string([("done", done)]).unwrap_or_default();
    let separator = if page.contains('?') { '&' } else { '?' };
    format!("{separator}{query}")
}

/// What the settings page shows besides the settings.
#[derive(Default)]
pub(super) struct Extra {
    pub section: Section,
    pub asks_live: bool,
    pub asks_live_answers: bool,
    /// The providers whose models are shown.
    pub open: Vec<GatewayKind>,
    /// Names of packages that were refused, to correct them.
    pub private_packages: Option<String>,
    /// The same for patterns of files to leave out.
    pub ignored_paths: Option<String>,
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
    pub dialog: Option<Dialog>,
}

impl Admin {
    /// What every page says about starting a review or a proof. This runs for each of them, so it
    /// only reads a few rows.
    pub(super) async fn starts(&self, settings: &Settings) -> Result<Starts, PageError> {
        let models = |group| steps::needed(group).map(|step| settings.models(step));
        let choices = models(StepGroup::Reviews).chain(models(StepGroup::Proofs));
        let on = self
            .providers
            .models_on(choices.flat_map(StepModels::choices))
            .await?;
        let proofs = self.proofs.settings().await?;
        let can_run =
            |group| models(group).all(|models| models.choices().any(|choice| on.contains(choice)));
        Ok(Starts {
            has_app: self.github.app().is_some(),
            is_live: settings.mode == Mode::Live,
            reviews_are_manual: settings.review_start.is_manual,
            can_review: can_run(StepGroup::Reviews),
            proofs: if proofs.automatic.is_on {
                ProofStart::Automatic {
                    repos: proofs.automatic.repos.ids().len(),
                }
            } else {
                ProofStart::Manual
            },
            can_prove: can_run(StepGroup::Proofs),
            proof_usd: proofs.limit_usd,
        })
    }

    /// Says that the defaults count, when they do.
    pub(super) async fn unreadable_settings(&self) -> Result<Option<String>, PageError> {
        let is_readable = self.settings.are_readable().await?;
        Ok((!is_readable).then(|| UNREADABLE.to_owned()))
    }

    pub(super) async fn settings_page(&self, extra: Extra) -> Result<Response, PageError> {
        let settings = self.settings.load().await?;
        let mode = settings.mode;
        let starts = self.starts(&settings).await?;
        let providers = self.providers.list().await?;
        let mut alerts = Vec::from_iter(self.unreadable_settings().await?);
        // The part with the providers already says that one is needed.
        if !providers.is_empty() {
            let missing = settings.missing(&providers);
            alerts.extend(missing.iter().map(|missing| format!("{missing}.")));
        }
        let content = match extra.section {
            Section::Reviews => SectionContent::Reviews(ReviewSettings {
                mode,
                asks_live: extra.asks_live,
                is_manual: settings.review_start.is_manual,
                answers: settings.answers,
                asks_live_answers: extra.asks_live_answers,
                misses_replies: settings.answers != AnswersMode::Off && self.misses_replies().await,
                docs: settings.docs,
                shows_callers: settings.shows_callers,
                finds_copies: settings.finds_copies,
                looks_up: settings.looks_up,
                checks_ticket: settings.checks_ticket,
                has_bad_names: extra.private_packages.is_some(),
                private_packages: extra
                    .private_packages
                    .unwrap_or_else(|| settings.scans.private_packages.join("\n")),
                has_bad_paths: extra.ignored_paths.is_some(),
                ignored_paths: extra
                    .ignored_paths
                    .unwrap_or_else(|| settings.ignored_paths.join("\n")),
                scans: settings.scans,
                has_opengrep: self.reviewer.scanners.programs().can_check_patterns(),
                has_trivy: self.reviewer.scanners.programs().can_check_setup(),
            }),
            Section::Automation => SectionContent::Automation(AutomationSettings {
                reviews_are_manual: settings.review_start.is_manual,
                proofs: self.proofs.settings().await?.automatic,
                known: self.knowledge.repos().await?,
            }),
            Section::ProofsAndRules => SectionContent::ProofsAndRules(ProofAndRuleSettings {
                reading_usd: settings.reading_usd,
                proofs: self.proofs.settings().await?,
                can_be_public: self.github.look().origin().is_some(),
            }),
            Section::Memory => {
                let embedding = settings.memory.embedding.as_ref();
                let progress = self.reviewer.memories.progress(embedding).await?;
                let usable = providers.iter().filter(|provider| provider.is_usable());
                let usable = usable.map(|provider| provider.kind);
                SectionContent::Memory(MemoryPage {
                    providers: usable.filter(|kind| kind.has_embeddings()).collect(),
                    settings: settings.memory,
                    progress,
                })
            }
            Section::Spending => SectionContent::Spending(SpendingSettings {
                limits: settings.limits,
                answers_usd: settings.answers_usd,
                models: self.spending.today().await?,
            }),
            Section::Providers => {
                let spent = self.spending.by_provider().await?;
                let rows = providers.into_iter().map(|provider| ProviderRow {
                    spent: spent.get(&provider.kind).copied().unwrap_or_default(),
                    provider,
                });
                SectionContent::Providers(Box::new(ProviderList {
                    providers: rows.collect(),
                    settings,
                    can_save_keys: self.providers.can_save_keys(),
                    open: extra.open,
                }))
            }
            Section::GitHub => SectionContent::GitHub(self.github_section().await),
        };
        Page {
            nav: Nav::Settings,
            is_live: mode == Mode::Live,
            refresh_seconds: None,
            starts,
            content: SettingsPage {
                section: extra.section,
                content,
                alerts,
                told: Told {
                    done: extra.done,
                    refusal: extra.refusal,
                },
                dialog: extra.dialog,
            },
        }
        .respond()
    }

    async fn refuse(&self, section: Section, refusal: Refusal) -> Result<Response, PageError> {
        let extra = Extra {
            section,
            refusal: Some(refusal),
            ..Extra::default()
        };
        Ok(refused(self.settings_page(extra).await?))
    }
}

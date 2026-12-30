use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use knightsaber_engine::knowledge::default_packs;
use knightsaber_engine::{DocChecks, Role};
use knightsaber_llm::{CallStep, Connection, GatewayConfig, GatewayKind, Price, Retention};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::postgres::PgTransaction;
use sqlx::types::Json;
use sqlx::{PgExecutor, PgPool};
use time::OffsetDateTime;

use crate::prompts::OwnPrompts;
use crate::providers::{Names, NoPromise, Provider, ZeroRetentionSettings};
use crate::scans::ScanSettings;
use crate::steps::{self, Switching};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Reviews are stored and nothing appears on the pull request.
    Silent,
    Live,
}

/// What becomes of replies to findings. They are never more live than the reviews.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswersMode {
    Off,
    /// The panel shows the answers. Nothing is posted, and nothing changes.
    #[default]
    Silent,
    Live,
}

/// Whether reviews start by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewStart {
    /// Only `/review` or the panel starts one.
    pub is_manual: bool,
    /// When it last went back to automatic, as a Unix time. What the search finds from before that
    /// goes on waiting, so that it is not all reviewed at once.
    pub since: i64,
}

impl ReviewStart {
    pub(crate) fn switch(&mut self, is_manual: bool) {
        if self.is_manual && !is_manual {
            self.since = OffsetDateTime::now_utc().unix_timestamp();
        }
        self.is_manual = is_manual;
    }

    /// Whether a pull request that the search found has to wait until someone starts its review.
    pub(crate) fn holds(self, updated_at: OffsetDateTime) -> bool {
        self.is_manual || updated_at.unix_timestamp() <= self.since
    }
}

/// Whether the review comments that people write themselves are learned from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommentLearning {
    pub is_on: bool,
    /// When it was last switched on, as a Unix time. Nobody agreed to it for older comments.
    pub since: i64,
}

impl CommentLearning {
    pub(crate) fn switch(&mut self, is_on: bool) {
        if is_on && !self.is_on {
            self.since = OffsetDateTime::now_utc().unix_timestamp();
        }
        self.is_on = is_on;
    }

    pub(crate) fn covers(self, written_at: OffsetDateTime) -> bool {
        self.is_on && written_at.unix_timestamp() >= self.since
    }
}

/// Why a choice of models cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidStep {
    MissingModel,
    /// This model may only be reached at the company that makes it.
    WrongProvider(GatewayKind),
    SameBackup,
}

impl fmt::Display for InvalidStep {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingModel => formatter.write_str("Choose a model."),
            Self::WrongProvider(owner) => {
                write!(
                    formatter,
                    "This model is only allowed with the provider {owner}."
                )
            }
            Self::SameBackup => {
                formatter.write_str("The backup must differ from the first choice.")
            }
        }
    }
}

/// A model and the provider it is reached through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "(GatewayKind, String)", into = "(GatewayKind, String)")]
pub struct ModelChoice {
    provider: GatewayKind,
    model: String,
}

impl ModelChoice {
    pub fn new(provider: GatewayKind, model: &str) -> Result<Self, InvalidStep> {
        let model = model.trim();
        if model.is_empty() {
            return Err(InvalidStep::MissingModel);
        }
        if let Some(owner) = GatewayKind::owner_of(model)
            && owner != provider
        {
            return Err(InvalidStep::WrongProvider(owner));
        }
        Ok(Self {
            provider,
            model: model.to_owned(),
        })
    }

    #[must_use]
    pub fn provider(&self) -> GatewayKind {
        self.provider
    }

    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }
}

impl TryFrom<(GatewayKind, String)> for ModelChoice {
    type Error = InvalidStep;

    fn try_from((provider, model): (GatewayKind, String)) -> Result<Self, Self::Error> {
        Self::new(provider, &model)
    }
}

impl From<ModelChoice> for (GatewayKind, String) {
    fn from(choice: ModelChoice) -> Self {
        (choice.provider, choice.model)
    }
}

/// The model that answers first and the one that steps in. They are never the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "(ModelChoice, Option<ModelChoice>)",
    into = "(ModelChoice, Option<ModelChoice>)"
)]
pub struct StepModels {
    first: ModelChoice,
    backup: Option<ModelChoice>,
}

impl StepModels {
    #[must_use]
    pub fn first(&self) -> &ModelChoice {
        &self.first
    }

    #[must_use]
    pub fn backup(&self) -> Option<&ModelChoice> {
        self.backup.as_ref()
    }

    /// Both in the order they should be tried.
    pub(crate) fn choices(&self) -> impl Iterator<Item = &ModelChoice> {
        std::iter::once(&self.first).chain(&self.backup)
    }

    /// The same after `is_leaving` models were replaced, or dropped without a `successor`. Nothing is
    /// left when both would go.
    pub(crate) fn replaced(
        &self,
        is_leaving: impl Fn(&ModelChoice) -> bool,
        successor: Option<&ModelChoice>,
    ) -> Option<Self> {
        let mut rest = self.choices().filter_map(|choice| {
            if is_leaving(choice) {
                successor.cloned()
            } else {
                Some(choice.clone())
            }
        });
        let first = rest.next()?;
        let backup = rest.next().filter(|backup| *backup != first);
        Some(Self { first, backup })
    }

    /// Whether one of them can be used.
    pub(crate) fn can_run(&self, providers: &[Provider]) -> bool {
        self.gateways(providers).is_ok()
    }

    /// Lists those that can be used, or says why the first choice cannot. Other providers with the
    /// same model share the work of each. Providers that would refuse now come last.
    fn gateways(&self, providers: &[Provider]) -> Result<Vec<GatewayConfig>, Unusable> {
        let mut reason = None;
        let mut usable: Vec<GatewayConfig> = Vec::new();
        for choice in self.choices() {
            let own = choice.gateway(providers);
            if let Err(unusable) = &own {
                reason = reason.or(Some(*unusable));
            }
            for gateway in choice.shared(own.ok(), providers) {
                let is_same = |known: &GatewayConfig| {
                    known.connection.kind == gateway.connection.kind && known.model == gateway.model
                };
                if !usable.iter().any(is_same) {
                    usable.push(gateway);
                }
            }
        }
        usable.sort_by_key(|gateway| {
            let kind = gateway.connection.kind;
            let mut refusing = providers.iter().filter(|provider| provider.would_refuse());
            refusing.any(|provider| provider.kind == kind)
        });
        match reason {
            Some(reason) if usable.is_empty() => Err(reason),
            _ => Ok(usable),
        }
    }

    /// Like [`Self::gateways`], for work that is only left out when it has no model.
    pub(crate) fn usable(&self, providers: &[Provider]) -> Vec<GatewayConfig> {
        self.gateways(providers).unwrap_or_default()
    }
}

impl TryFrom<(ModelChoice, Option<ModelChoice>)> for StepModels {
    type Error = InvalidStep;

    fn try_from((first, backup): (ModelChoice, Option<ModelChoice>)) -> Result<Self, Self::Error> {
        if backup.as_ref() == Some(&first) {
            return Err(InvalidStep::SameBackup);
        }
        Ok(Self { first, backup })
    }
}

impl From<StepModels> for (ModelChoice, Option<ModelChoice>) {
    fn from(models: StepModels) -> Self {
        (models.first, models.backup)
    }
}

/// Steps or custom prompts cannot run, because none of their models can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingModel {
    users: Vec<String>,
    first: ModelChoice,
    /// The name of the provider of `first`.
    provider: String,
    reason: Unusable,
}

/// Why a model cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unusable {
    /// There is no provider at all, so naming the one of the model would mislead.
    NoneYet,
    NoProvider,
    ProviderOff,
    UnreadableKey,
    ModelOff,
    /// Zero data retention is on, and the provider does not promise it.
    KeepsData(NoPromise),
}

impl fmt::Display for MissingModel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            users,
            first: ModelChoice { model, .. },
            provider,
            reason,
        } = self;
        write!(formatter, "{} cannot run: ", names(users))?;
        match reason {
            Unusable::NoneYet => formatter.write_str("no AI provider is set up yet"),
            Unusable::NoProvider => write!(formatter, "{provider} has no API key"),
            Unusable::ProviderOff => write!(formatter, "{provider} is switched off"),
            Unusable::UnreadableKey => {
                write!(formatter, "the saved key for {provider} cannot be read")
            }
            Unusable::ModelOff => write!(formatter, "{model} is switched off at {provider}"),
            Unusable::KeepsData(reason) => {
                formatter.write_str("zero data retention is on, and ")?;
                match reason {
                    NoPromise::NoRoute => {
                        write!(formatter, "{provider} cannot give it for {model}")
                    }
                    NoPromise::NoList => {
                        write!(formatter, "{provider} did not say which models have it")
                    }
                    NoPromise::NotConfirmed => {
                        write!(formatter, "nobody confirmed it for {provider}")
                    }
                    NoPromise::Denied => {
                        write!(
                            formatter,
                            "{provider} says that your account does not have it"
                        )
                    }
                    NoPromise::NotOffered => write!(formatter, "{provider} does not offer it"),
                }
            }
        }
    }
}

impl MissingModel {
    /// Whether it is only missing because zero data retention is on.
    pub(crate) fn is_about_data(&self) -> bool {
        matches!(self.reason, Unusable::KeepsData(_))
    }

    /// Whether the page with the providers is the place to change it.
    pub(crate) fn is_about_provider(&self) -> bool {
        self.is_about_data() || self.reason == Unusable::NoneYet
    }

    /// Whether it can work again without anyone changing anything.
    pub(crate) fn can_recover(&self) -> bool {
        self.reason == Unusable::KeepsData(NoPromise::NoList)
    }
}

impl std::error::Error for MissingModel {}

/// More names than this would hide what a sentence is about.
const MAX_NAMES: usize = 3;

/// Joins names like a sentence does, and only counts those after the first few.
pub(crate) fn names(names: &[impl AsRef<str>]) -> String {
    let all: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    match &all[..] {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] if all.len() <= MAX_NAMES => {
            format!("{} and {last}", first.join(", "))
        }
        [first @ .., _] => {
            let shown = &first[..MAX_NAMES - 1];
            format!("{} and {} more", shown.join(", "), all.len() - shown.len())
        }
    }
}

/// The most that may be spent, in US dollars.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "(f64, f64)", into = "(f64, f64)")]
pub struct Limits {
    pub(crate) daily_usd: f64,
    pub(crate) review_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidLimits;

impl fmt::Display for InvalidLimits {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a limit is out of range, or higher for one review than for a day")
    }
}

impl Limits {
    /// One call can cost this much with the models a new server starts with.
    pub(crate) const LOWEST_USD: f64 = 0.5;
    pub(crate) const HIGHEST_USD: f64 = 10_000.0;

    pub fn new(daily_usd: f64, review_usd: f64) -> Result<Self, InvalidLimits> {
        let allowed = Self::LOWEST_USD..=Self::HIGHEST_USD;
        if allowed.contains(&daily_usd) && (Self::LOWEST_USD..=daily_usd).contains(&review_usd) {
            Ok(Self {
                daily_usd,
                review_usd,
            })
        } else {
            Err(InvalidLimits)
        }
    }

    #[must_use]
    pub fn review_usd(&self) -> f64 {
        self.review_usd
    }
}

impl TryFrom<(f64, f64)> for Limits {
    type Error = InvalidLimits;

    fn try_from((daily_usd, review_usd): (f64, f64)) -> Result<Self, Self::Error> {
        Self::new(daily_usd, review_usd)
    }
}

impl From<Limits> for (f64, f64) {
    fn from(limits: Limits) -> Self {
        (limits.daily_usd, limits.review_usd)
    }
}

impl Default for Limits {
    /// A usual review with the default models costs 5 to 15 cents and a large one about 60.
    fn default() -> Self {
        Self {
            daily_usd: 10.0,
            review_usd: 3.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub mode: Mode,
    #[serde(default)]
    pub review_start: ReviewStart,
    pub limits: Limits,
    /// The most that one reading of the rules of a repository may cost, in US dollars.
    #[serde(default = "default_reading_usd")]
    pub reading_usd: f64,
    #[serde(default)]
    pub answers: AnswersMode,
    /// The most that all answers of one pull request may cost in a day, in US dollars.
    #[serde(default = "default_answers_usd")]
    pub answers_usd: f64,
    /// Which texts of a pull request are compared with the code.
    #[serde(default)]
    pub docs: DocChecks,
    /// Whether the search for bugs also sees who uses the changed code.
    #[serde(default)]
    pub shows_callers: bool,
    /// Whether it is told about copies of changed code that were not changed.
    #[serde(default)]
    pub finds_copies: bool,
    /// Whether the check of a finding may read more of the repository.
    #[serde(default)]
    pub looks_up: bool,
    /// Whether the change is compared with the issues that it closes.
    #[serde(default)]
    pub checks_ticket: bool,
    /// What later reviews get to know about merged pull requests.
    #[serde(default)]
    pub memory: MemorySettings,
    /// The keys of the rule packs that are on. One that only a newer version knows does nothing.
    #[serde(default = "default_packs")]
    pub packs: BTreeSet<String>,
    /// The ids of single rules of packs that are off, also while their pack is on.
    #[serde(default)]
    pub pack_rules_off: BTreeSet<String>,
    /// What the steps of each role use that have no choice of their own.
    pub finder: StepModels,
    pub verifier: StepModels,
    pub summarizer: StepModels,
    /// The choice of a single step.
    #[serde(default, deserialize_with = "known_models")]
    pub models: BTreeMap<CallStep, StepModels>,
    /// Steps that are left out. The checks in `docs` are switched there.
    #[serde(default, deserialize_with = "known_steps")]
    pub off: BTreeSet<CallStep>,
    /// Whether code may only go to providers that do not keep it.
    #[serde(default)]
    pub zero_retention: ZeroRetentionSettings,
    /// What is looked for without a model.
    #[serde(default)]
    pub scans: ScanSettings,
    /// Patterns for files that no model reads, on top of the built-in ones.
    #[serde(default)]
    pub ignored_paths: Vec<String>,
    /// Stored next to the settings, but always read together with them.
    #[serde(skip)]
    pub(crate) prompts: OwnPrompts,
    /// What the own servers are called, also those that are gone while something still names them.
    #[serde(skip)]
    pub(crate) names: Names,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemorySettings {
    /// Whether merged changes are kept and shown to the search for bugs.
    pub is_on: bool,
    /// Turns them into vectors, so that they are also found by what they mean. Without one, files and
    /// words have to be the same.
    pub embedding: Option<ModelChoice>,
    pub comments: CommentLearning,
}

/// What people call the search with [`MemorySettings::embedding`].
pub(crate) const BY_MEANING: &str = "Search by meaning";

/// Skips what a newer version may have saved. One entry must not cost all the other settings.
fn known_models<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<CallStep, StepModels>, D::Error> {
    let stored = BTreeMap::<String, Value>::deserialize(deserializer)?;
    let known = stored.into_iter().filter_map(|(step, models)| {
        let models = serde_json::from_value(models).ok()?;
        Some((step.parse().ok()?, models))
    });
    Ok(known.collect())
}

fn known_steps<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<CallStep>, D::Error> {
    let stored = Vec::<String>::deserialize(deserializer)?;
    Ok(stored.iter().filter_map(|step| step.parse().ok()).collect())
}

const fn default_reading_usd() -> f64 {
    1.0
}

const fn default_answers_usd() -> f64 {
    0.5
}

impl Default for Settings {
    /// Only holds the place until there is a provider: the first one gives its models to all prompts.
    fn default() -> Self {
        let only = |provider, model: &str| StepModels {
            first: ModelChoice {
                provider,
                model: model.to_owned(),
            },
            backup: None,
        };
        Self {
            mode: Mode::Silent,
            review_start: ReviewStart::default(),
            limits: Limits::default(),
            reading_usd: default_reading_usd(),
            answers: AnswersMode::default(),
            answers_usd: default_answers_usd(),
            docs: DocChecks::default(),
            shows_callers: false,
            finds_copies: false,
            looks_up: false,
            checks_ticket: false,
            memory: MemorySettings::default(),
            packs: default_packs(),
            pack_rules_off: BTreeSet::new(),
            finder: only(GatewayKind::OpenRouter, "openai/gpt-6.2-sol"),
            verifier: only(GatewayKind::OpenRouter, "openai/gpt-6-luna"),
            summarizer: only(GatewayKind::OpenRouter, "openai/gpt-6-luna"),
            models: BTreeMap::new(),
            off: BTreeSet::new(),
            zero_retention: ZeroRetentionSettings::default(),
            scans: ScanSettings::default(),
            ignored_paths: Vec::new(),
            prompts: OwnPrompts::default(),
            names: Names::default(),
        }
    }
}

impl Settings {
    #[must_use]
    pub fn models(&self, step: CallStep) -> &StepModels {
        self.models
            .get(&step)
            .unwrap_or_else(|| match Role::of(step) {
                Role::Finder => &self.finder,
                Role::Verifier => &self.verifier,
                Role::Summarizer => &self.summarizer,
            })
    }

    /// Uses the same models for all steps with the role of this one.
    pub fn share_models(&mut self, step: CallStep, models: StepModels) {
        let role = Role::of(step);
        self.models.retain(|other, _| Role::of(*other) != role);
        match role {
            Role::Finder => self.finder = models,
            Role::Verifier => self.verifier = models,
            Role::Summarizer => self.summarizer = models,
        }
    }

    #[must_use]
    pub fn is_on(&self, step: CallStep) -> bool {
        match step {
            CallStep::WeighRules => self.docs.rules,
            CallStep::CheckComments | CallStep::DoubtComments => self.docs.comments,
            CallStep::CheckTicket => self.checks_ticket,
            CallStep::AnswerComment | CallStep::DoubtAnswer => self.answers != AnswersMode::Off,
            CallStep::LearnFromComments => self.memory.comments.is_on,
            _ => !self.off.contains(&step),
        }
    }

    /// Whether replies are answered on GitHub.
    pub(crate) fn answers_live(&self) -> bool {
        self.mode == Mode::Live && self.answers == AnswersMode::Live
    }

    /// Does nothing for a step that is always on.
    pub(crate) fn switch(&mut self, step: CallStep, is_on: bool) {
        match (step, steps::switching(step)) {
            (_, Switching::Never(_)) => {}
            (CallStep::WeighRules, _) => self.docs.rules = is_on,
            (CallStep::CheckComments, _) => self.docs.comments = is_on,
            (CallStep::CheckTicket, _) => self.checks_ticket = is_on,
            _ if is_on => {
                self.off.remove(&step);
            }
            _ => {
                self.off.insert(step);
            }
        }
    }

    /// Every prompt with its models, also those that are off.
    pub(crate) fn model_users(&self) -> impl Iterator<Item = ModelUser<'_>> {
        let steps = steps::all().map(|step| ModelUser {
            prompt: PromptKey::Step(step),
            name: steps::name(step).into(),
            models: self.models(step),
            is_on: self.is_on(step),
        });
        let custom = self.prompts.custom.iter().map(|prompt| ModelUser {
            prompt: PromptKey::Custom(prompt.id),
            name: prompt.name.as_str().into(),
            models: &prompt.models,
            is_on: prompt.is_on,
        });
        let versions = self.prompts.versions.iter().map(|version| {
            let repo = version.repo.as_deref().unwrap_or("a repository");
            ModelUser {
                prompt: PromptKey::Version(version.repo_id, version.step),
                name: format!("{} for {repo}", steps::name(version.step)).into(),
                models: &version.models,
                is_on: version.is_on,
            }
        });
        steps.chain(custom).chain(versions)
    }

    /// Everything that is on and needs a model.
    fn users(&self) -> impl Iterator<Item = ModelUser<'_>> {
        self.model_users().filter(|user| user.is_on)
    }

    /// Names what uses this model of a provider.
    pub(crate) fn users_of(&self, provider: GatewayKind, model: &str) -> Vec<String> {
        let uses = |choice: &ModelChoice| choice.provider == provider && choice.model == model;
        let users = self.users().filter(|user| user.models.choices().any(uses));
        users.map(|user| user.name.into_owned()).collect()
    }

    pub(crate) fn used_models(&self, provider: GatewayKind) -> impl Iterator<Item = &str> {
        let choices = self.users().flat_map(|user| user.models.choices());
        choices
            .filter(move |choice| choice.provider == provider)
            .map(ModelChoice::model)
    }

    /// Takes over the models that `other` settings have, and nothing else.
    pub(crate) fn with_models_of(&self, other: Self) -> Self {
        let mut settings = Self {
            finder: other.finder,
            verifier: other.verifier,
            summarizer: other.summarizer,
            models: other.models,
            ..self.clone()
        };
        for prompt in &mut settings.prompts.custom {
            let current = other.prompts.custom.iter();
            if let Some(current) = current.into_iter().find(|current| current.id == prompt.id) {
                prompt.models.clone_from(&current.models);
            }
        }
        settings
    }

    /// Lists the usable models of a step in the order they should be tried.
    pub(crate) fn gateways(
        &self,
        step: CallStep,
        providers: &[Provider],
    ) -> Result<Vec<GatewayConfig>, MissingModel> {
        let models = self.models(step);
        models
            .gateways(providers)
            .map_err(|reason| MissingModel::of(steps::name(step), models, &self.names, reason))
    }

    /// Lists what cannot run, with one entry for everything that has the same cause.
    pub(crate) fn missing(&self, providers: &[Provider]) -> Vec<MissingModel> {
        let mut missing: Vec<MissingModel> = Vec::new();
        for ModelUser { name, models, .. } in self.users() {
            let Err(reason) = models.gateways(providers) else {
                continue;
            };
            let mut known = missing.iter_mut();
            let is_same = |known: &&mut MissingModel| {
                let is_same_model = known.first == models.first || reason == Unusable::NoneYet;
                is_same_model && known.reason == reason
            };
            match known.find(is_same) {
                Some(known) => known.users.push(name.into_owned()),
                None => missing.push(MissingModel::of(&name, models, &self.names, reason)),
            }
        }
        if let Some(choice) = self.memory.embedding.as_ref().filter(|_| self.memory.is_on)
            && let Err(reason) = choice.embedding(providers)
            && reason != Unusable::NoneYet
        {
            missing.push(MissingModel {
                users: vec![BY_MEANING.to_owned()],
                first: choice.clone(),
                provider: self.names.of(choice.provider()).into_owned(),
                reason,
            });
        }
        missing
    }
}

/// Names a prompt. Two never share a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum PromptKey {
    Step(CallStep),
    Custom(i64),
    /// What a repository has instead of the common one for a step.
    Version(i64, CallStep),
}

/// A prompt and the models that it asks.
#[derive(Debug)]
pub(crate) struct ModelUser<'a> {
    pub prompt: PromptKey,
    /// Its name for people.
    pub name: Cow<'a, str>,
    pub models: &'a StepModels,
    pub is_on: bool,
}

impl MissingModel {
    fn of(user: &str, models: &StepModels, names: &Names, reason: Unusable) -> Self {
        Self {
            users: vec![user.to_owned()],
            first: models.first.clone(),
            provider: names.of(models.first.provider()).into_owned(),
            reason,
        }
    }
}

/// How much more the same model may cost elsewhere and still get an equal share of the work.
const SIMILAR_PRICE: f64 = 1.1;

/// Whether both prices are known and `other` is not noticeably dearer.
fn costs_no_more(other: &GatewayConfig, own: &GatewayConfig) -> bool {
    let (Some(other), Some(own)) = (&other.price, &own.price) else {
        return false;
    };
    other.rates.input <= own.rates.input * SIMILAR_PRICE
        && other.rates.output <= own.rates.output * SIMILAR_PRICE
}

/// What sorts models by price. Those without one come last.
fn output_usd(gateway: &GatewayConfig) -> f64 {
    let price = gateway.price.as_ref();
    price.map_or(f64::INFINITY, |price| price.rates.output)
}

/// The name of a model without its maker, which only some providers put before it.
fn bare_name(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model);
    name.to_lowercase()
}

impl ModelChoice {
    fn gateway(&self, providers: &[Provider]) -> Result<GatewayConfig, Unusable> {
        let (provider, connection) = self.connected(providers)?;
        let model = provider.model(&self.model).ok_or(Unusable::ModelOff)?;
        Ok(model.gateway(connection, self.retention(provider)?))
    }

    /// Puts whoever has the largest part of its limits left first, among those that cost about the
    /// same. The others only step in, the cheapest first. One list serves a whole review, so its
    /// prompts stay cached.
    fn shared(&self, own: Option<GatewayConfig>, providers: &[Provider]) -> Vec<GatewayConfig> {
        let of = |kind| providers.iter().find(|provider| provider.kind == kind);
        let room = |gateway: &GatewayConfig| of(gateway.connection.kind).map_or(0.0, |it| it.room);
        let waits = of(self.provider).is_some_and(|provider| provider.limits.waits);
        let keeps_all = waits && own.is_some();
        let mut others = self.elsewhere(providers);
        others.sort_by(|one, other| output_usd(one).total_cmp(&output_usd(other)));
        let mut others = others.into_iter();
        let Some(first) = own.or_else(|| others.next()) else {
            return Vec::new();
        };
        let (equal, dearer): (Vec<_>, Vec<_>) =
            others.partition(|other| !keeps_all && costs_no_more(other, &first));
        let mut all = vec![first];
        all.extend(equal);
        all.sort_by(|one, other| room(other).total_cmp(&room(one)));
        all.extend(dearer);
        all
    }

    /// The same model at the other providers where it is switched on. Code for an own server stays
    /// there. One that waits at its limit would hold up what others can do.
    fn elsewhere(&self, providers: &[Provider]) -> Vec<GatewayConfig> {
        if self.provider.is_own_server() {
            return Vec::new();
        }
        let others = providers
            .iter()
            .filter(|other| other.kind != self.provider && !other.kind.is_own_server())
            .filter(|other| !other.limits.waits);
        let same = others.flat_map(|other| {
            let models = other.models.iter().filter(|model| {
                !model.is_refused && bare_name(&model.id) == bare_name(&self.model)
            });
            models.filter_map(|model| Self::new(other.kind, &model.id).ok())
        });
        same.filter_map(|choice| choice.gateway(providers).ok())
            .collect()
    }

    /// Like [`Self::gateway`], for a model that makes vectors. The lists of the providers leave these
    /// out, so nobody has to switch it on there.
    fn embedding(&self, providers: &[Provider]) -> Result<GatewayConfig, Unusable> {
        let (provider, connection) = self.connected(providers)?;
        Ok(GatewayConfig {
            connection,
            model: self.model.clone(),
            price: Some(Price::of_embedding(&self.model)),
            max_output_tokens: None,
            context: None,
            retention: self.retention(provider)?,
        })
    }

    /// The same without a reason, for work that can do without it.
    pub(crate) fn embedding_gateway(&self, providers: &[Provider]) -> Option<GatewayConfig> {
        self.embedding(providers).ok()
    }

    fn connected<'a>(
        &self,
        providers: &'a [Provider],
    ) -> Result<(&'a Provider, Connection), Unusable> {
        if providers.is_empty() {
            return Err(Unusable::NoneYet);
        }
        let mut providers = providers.iter();
        let provider = providers
            .find(|provider| provider.kind == self.provider)
            .ok_or(Unusable::NoProvider)?;
        let connection = provider.connection.clone().ok_or(Unusable::UnreadableKey)?;
        if !provider.is_on {
            return Err(Unusable::ProviderOff);
        }
        Ok((provider, connection))
    }

    fn retention(&self, provider: &Provider) -> Result<Retention, Unusable> {
        let retention = provider.promise.for_model(&self.model);
        retention.map_err(Unusable::KeepsData)
    }
}

/// Nothing may be saved then, because the defaults would replace what is stored.
#[derive(Debug, thiserror::Error)]
#[error("the stored settings cannot be read")]
pub(crate) struct UnreadableSettings(#[source] serde_json::Error);

#[derive(Debug, Clone)]
pub struct SettingsStore {
    pool: PgPool,
    /// Whether they could be read when somebody last looked. Work waits until they can.
    were_readable: Arc<AtomicBool>,
    /// Whether the log already says why they cannot.
    was_told: Arc<AtomicBool>,
}

impl SettingsStore {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            were_readable: Arc::default(),
            was_told: Arc::default(),
        }
    }

    /// The common settings, with what single repositories have besides. The defaults count when they
    /// cannot be read.
    pub async fn load(&self) -> sqlx::Result<Settings> {
        load(&self.pool, None).await
    }

    /// The same, but fails with [`UnreadableSettings`] when they cannot be read. For changes, and for
    /// all that the defaults could do against the will of the owner.
    pub(crate) async fn load_stored(&self) -> sqlx::Result<Settings> {
        only_readable(read(&self.pool, None).await?)
    }

    pub(crate) async fn are_readable(&self) -> sqlx::Result<bool> {
        Ok(read(&self.pool, None).await?.1.is_none())
    }

    /// Whether work can begin. With the defaults, code could go to a provider that was not chosen, or
    /// files that are to be ignored. Asks the database only until the settings can be read.
    pub(crate) async fn allow_work(&self) -> sqlx::Result<bool> {
        if self.were_readable.load(Ordering::Relaxed) {
            return Ok(true);
        }
        let (_, problem) = read(&self.pool, None).await?;
        let is_readable = problem.is_none();
        self.were_readable.store(is_readable, Ordering::Relaxed);
        let was_told = self.was_told.swap(!is_readable, Ordering::Relaxed);
        if let Some(error) = problem
            && !was_told
        {
            tracing::error!(%error, "all work waits, because the stored settings are unreadable");
        }
        Ok(is_readable)
    }

    /// What counts for one repository. Everything that works for one begins with this, and fails with
    /// [`UnreadableSettings`] when they cannot be read. Then no other work begins until they can.
    pub(crate) async fn load_for(&self, repo_id: i64) -> sqlx::Result<Settings> {
        let settings = only_readable(read(&self.pool, Some(repo_id)).await?);
        if settings.is_err() {
            self.were_readable.store(false, Ordering::Relaxed);
        }
        Ok(settings?.in_repo(repo_id))
    }

    /// The same to show it. The defaults count when they cannot be read.
    pub(crate) async fn show_for(&self, repo_id: i64) -> sqlx::Result<Settings> {
        let settings = load(&self.pool, Some(repo_id)).await?;
        Ok(settings.in_repo(repo_id))
    }

    pub async fn save(&self, settings: &Settings) -> sqlx::Result<()> {
        store(&self.pool, settings).await
    }

    /// Changes a part of the settings, without losing what is changed elsewhere at the same time.
    /// The prompts have methods of their own.
    pub(crate) async fn change(&self, change: impl FnOnce(&mut Settings)) -> sqlx::Result<()> {
        let (mut transaction, mut settings) = self.lock().await?;
        change(&mut settings);
        store(&mut *transaction, &settings).await?;
        transaction.commit().await
    }

    /// Keeps all others from changing the settings or the prompts until the transaction ends. Fails
    /// with [`UnreadableSettings`] when they cannot be read.
    pub(crate) async fn lock(&self) -> sqlx::Result<(PgTransaction<'static>, Settings)> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("LOCK TABLE settings IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        let settings = only_readable(read(&mut *transaction, None).await?)?;
        Ok((transaction, settings))
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// The settings, and why they are the defaults when the stored ones cannot be read.
type Read = (Settings, Option<serde_json::Error>);

fn only_readable((settings, problem): Read) -> sqlx::Result<Settings> {
    match problem {
        None => Ok(settings),
        Some(error) => Err(sqlx::Error::Decode(Box::new(UnreadableSettings(error)))),
    }
}

async fn load(database: impl PgExecutor<'_>, repo_id: Option<i64>) -> sqlx::Result<Settings> {
    let (settings, problem) = read(database, repo_id).await?;
    if let Some(error) = problem {
        tracing::error!(%error, "stored settings are unreadable, using the defaults");
    }
    Ok(settings)
}

/// Reads everything in one statement, so that a review never sees half of a change. With a repository,
/// what is only for others is left out.
async fn read(database: impl PgExecutor<'_>, repo_id: Option<i64>) -> sqlx::Result<Read> {
    type Rows = Json<Vec<Value>>;
    type Named = Json<Vec<(i32, String)>>;
    let (stored, steps, custom, versions, names): (Option<Json<Value>>, Rows, Rows, Rows, Named) =
        sqlx::query_as(
            "SELECT (SELECT data FROM settings),
                    COALESCE((SELECT jsonb_agg(to_jsonb(p)) FROM step_prompts AS p), '[]'),
                    COALESCE((SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id)
                              FROM custom_prompts AS p
                              WHERE $1::int8 IS NULL OR is_for(p.repos, $1)), '[]'),
                    COALESCE((SELECT jsonb_agg(to_jsonb(p) || jsonb_build_object('repo', s.repo)
                                               ORDER BY s.repo, p.repo_id)
                              FROM repo_prompts AS p LEFT JOIN sweeps AS s USING (repo_id)
                              WHERE $1::int8 IS NULL OR p.repo_id = $1), '[]'),
                    COALESCE((SELECT jsonb_agg(jsonb_build_array(number, name))
                              FROM own_servers), '[]')",
        )
        .bind(repo_id)
        .fetch_one(database)
        .await?;
    let settings = stored.map(|Json(data)| serde_json::from_value(data));
    let (mut settings, problem) = match settings {
        None => (Settings::default(), None),
        Some(Ok(settings)) => (settings, None),
        Some(Err(error)) => (Settings::default(), Some(error)),
    };
    settings.prompts = OwnPrompts::read(steps.0, custom.0, versions.0);
    settings.names = Names::from_rows(names.0);
    Ok((settings, problem))
}

pub(crate) async fn store(database: impl PgExecutor<'_>, settings: &Settings) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO settings (data) VALUES ($1)
         ON CONFLICT (id) DO UPDATE SET data = excluded.data, updated_at = now()",
    )
    .bind(Json(settings))
    .execute(database)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use knightsaber_llm::{CallProblem, OwnServer};

    use super::*;
    use crate::providers::{KeySource, Model, Promise, ProviderLimits};

    fn choice(provider: GatewayKind, model: &str) -> ModelChoice {
        ModelChoice::new(provider, model).unwrap()
    }

    fn provider(kind: GatewayKind, model: &str) -> Provider {
        Provider {
            kind,
            name: kind.name().into_owned(),
            source: KeySource::Env,
            connection: Some(Connection::new(kind, String::new(), Some("key".into()))),
            key_end: String::new(),
            is_on: true,
            limits: ProviderLimits {
                day_usd: 1.0,
                month_usd: 1.0,
                waits: false,
            },
            room: 1.0,
            accepted_at: None,
            problem: None,
            listed_at: None,
            model_count: 1,
            models: vec![Model::named(model)],
            promise: Promise::NotNeeded,
        }
    }

    #[test]
    fn a_step_uses_its_backup_and_says_why_its_first_choice_cannot_be_used() {
        let first = choice(GatewayKind::Anthropic, "claude-x");
        let backup = choice(GatewayKind::OpenRouter, "vendor/model");
        let settings = Settings {
            finder: StepModels::try_from((first, Some(backup))).unwrap(),
            ..Settings::default()
        };
        let mut both = [
            provider(GatewayKind::Anthropic, "claude-x"),
            provider(GatewayKind::OpenRouter, "vendor/model"),
        ];
        let kinds = |providers: &[Provider]| -> Vec<GatewayKind> {
            let gateways = settings.gateways(CallStep::Find, providers).unwrap();
            let kinds = gateways.iter().map(|gateway| gateway.connection.kind);
            kinds.collect()
        };
        assert_eq!(
            kinds(&both),
            [GatewayKind::Anthropic, GatewayKind::OpenRouter]
        );
        assert_eq!(kinds(&both[1..]), [GatewayKind::OpenRouter]);
        let why = |providers: &[Provider]| {
            let missing = settings.gateways(CallStep::Find, providers).unwrap_err();
            missing.to_string()
        };
        assert_eq!(why(&[]), "Find cannot run: no AI provider is set up yet");
        both[0].models.clear();
        assert_eq!(kinds(&both), [GatewayKind::OpenRouter]);
        let alone = &mut both[..1];
        assert_eq!(
            why(alone),
            "Find cannot run: claude-x is switched off at Claude"
        );
        alone[0].is_on = false;
        assert_eq!(why(alone), "Find cannot run: Claude is switched off");
        alone[0].connection = None;
        let unreadable = "Find cannot run: the saved key for Claude cannot be read";
        assert_eq!(why(alone), unreadable);
    }

    /// The provider and the model of each in the order they are asked.
    fn asked(models: &StepModels, providers: &[Provider]) -> Vec<(GatewayKind, String)> {
        let gateways = models.usable(providers).into_iter();
        gateways
            .map(|gateway| (gateway.connection.kind, gateway.model))
            .collect()
    }

    #[test]
    fn another_provider_with_the_same_model_steps_in_before_the_backup() {
        use GatewayKind::{MeshApi, Mistral, OpenAi, OpenRouter};

        let first = choice(OpenAi, "gpt-x");
        let backup = choice(Mistral, "coder");
        let models = StepModels::try_from((first, Some(backup))).unwrap();
        let mut providers = vec![
            provider(MeshApi, "openai/gpt-x"),
            provider(Mistral, "coder"),
            provider(OpenAi, "gpt-x"),
            provider(OpenRouter, "openai/gpt-x:free"),
        ];
        let named = |kind, model: &str| (kind, model.to_owned());
        let direct = named(OpenAi, "gpt-x");
        let through_mesh = named(MeshApi, "openai/gpt-x");
        let other = named(Mistral, "coder");
        let all = [direct.clone(), through_mesh.clone(), other.clone()];
        assert_eq!(asked(&models, &providers), all);

        // Whoever has no credit is only asked when nobody else answers.
        for problem in [CallProblem::OutOfCredit, CallProblem::KeyRefused] {
            providers[2].problem = Some(problem);
            let last = [through_mesh.clone(), other.clone(), direct.clone()];
            assert_eq!(asked(&models, &providers), last);
        }
        providers[2].is_on = false;
        assert_eq!(asked(&models, &providers), [through_mesh, other.clone()]);
        providers[0].models[0].is_refused = true;
        assert_eq!(asked(&models, &providers), [other]);
    }

    #[test]
    fn providers_with_the_same_model_and_price_share_the_work() {
        use GatewayKind::{MeshApi, OpenAi, OpenRouter};

        let priced = |kind, model: &str, output, room| {
            let mut provider = provider(kind, model);
            provider.models[0] = Model::priced(model, 2.0, output);
            provider.room = room;
            provider
        };
        let mut providers = [
            priced(MeshApi, "openai/gpt-x", 10.5, 0.8),
            priced(OpenAi, "gpt-x", 10.0, 0.8),
            priced(OpenRouter, "openai/gpt-x", 20.0, 1.0),
        ];
        let models = StepModels::try_from((choice(OpenAi, "gpt-x"), None)).unwrap();
        let order = |providers: &[Provider]| -> Vec<GatewayKind> {
            let asked = asked(&models, providers).into_iter();
            asked.map(|(kind, _)| kind).collect()
        };
        // The chosen one goes first when both have as much left. A dearer one only steps in.
        assert_eq!(order(&providers), [OpenAi, MeshApi, OpenRouter]);
        providers[1].room = 0.7;
        assert_eq!(order(&providers), [MeshApi, OpenAi, OpenRouter]);
        providers[0].problem = Some(CallProblem::OutOfCredit);
        assert_eq!(order(&providers), [OpenAi, OpenRouter, MeshApi]);
        providers[0].problem = None;

        // Without a price nobody knows what the change would cost.
        let known = providers[0].models[0].clone();
        providers[0].models[0] = Model::named("openai/gpt-x");
        assert_eq!(order(&providers), [OpenAi, OpenRouter, MeshApi]);
        providers[0].models[0] = known;

        // Whoever shall wait at its limit neither hands work over nor takes any.
        providers[1].limits.waits = true;
        assert_eq!(order(&providers), [OpenAi, MeshApi, OpenRouter]);
        providers[1].limits.waits = false;
        providers[0].limits.waits = true;
        assert_eq!(order(&providers), [OpenAi, OpenRouter]);
        providers[0].limits.waits = false;

        // The rest shares in the same way once the chosen one is switched off.
        providers[1].is_on = false;
        assert_eq!(order(&providers), [MeshApi, OpenRouter]);
    }

    #[test]
    fn code_for_an_own_server_goes_nowhere_else() {
        let own = GatewayKind::OwnServer(OwnServer::FIRST);
        let both = [
            provider(own, "vendor/coder"),
            provider(GatewayKind::OpenRouter, "vendor/coder"),
        ];
        for (chosen, other) in [(0, 1), (1, 0)] {
            let kind = both[chosen].kind;
            let models = StepModels::try_from((choice(kind, "vendor/coder"), None)).unwrap();
            let expected = [(kind, "vendor/coder".to_owned())];
            assert_eq!(asked(&models, &both), expected);
            assert!(!models.can_run(&both[other..=other]));
        }
    }

    #[test]
    fn claude_and_gemini_models_are_only_reached_at_their_own_company() {
        use GatewayKind::{Anthropic, Gemini, MeshApi, OpenRouter};

        for (model, owner) in [
            ("anthropic/claude-sonnet-5-6", Anthropic),
            (" Claude-Haiku-5-5 ", Anthropic),
            ("google/gemini-x:free", Gemini),
        ] {
            for provider in GatewayKind::ALL {
                let expected = if provider == owner {
                    Ok(())
                } else {
                    Err(InvalidStep::WrongProvider(owner))
                };
                assert_eq!(ModelChoice::new(provider, model).map(drop), expected);
            }
        }
        for provider in [OpenRouter, MeshApi] {
            assert!(ModelChoice::new(provider, "openai/gpt-x").is_ok());
        }
        // The same holds for settings that were changed directly in the database.
        assert!(serde_json::from_str::<ModelChoice>(r#"["open_router","x/claude"]"#).is_err());
    }

    #[test]
    fn a_model_cannot_back_itself_up() {
        let model = || choice(GatewayKind::OpenRouter, "vendor/model");
        let same = StepModels::try_from((model(), Some(model())));
        assert_eq!(same, Err(InvalidStep::SameBackup));
        let other = choice(GatewayKind::OpenRouter, "vendor/other");
        assert!(StepModels::try_from((model(), Some(other))).is_ok());
    }

    #[test]
    fn the_defaults_are_allowed_and_survive_being_stored() {
        let mut settings = Settings::default();
        settings.switch(CallStep::Summarize, false);
        let own = StepModels::try_from((choice(GatewayKind::Mistral, "glm"), None)).unwrap();
        settings.models.insert(CallStep::JudgeRules, own);
        for settings in [Settings::default(), settings] {
            let stored = serde_json::to_string(&settings).unwrap();
            let read: Settings = serde_json::from_str(&stored).unwrap();
            assert_eq!(read, settings);
        }
    }

    /// What every version from before the page with the prompts has saved.
    fn stored_before() -> Value {
        json!({
            "mode": "live", "limits": [20.0, 2.0], "reading_usd": 1.5,
            "docs": {"rules": false, "comments": true},
            "finder": [["anthropic", "claude-x"], ["open_router", "vendor/a"]],
            "verifier": [["open_router", "vendor/b"], null],
            "summarizer": [["gemini", "gemini-x"], null],
        })
    }

    #[test]
    fn older_settings_are_read_without_loss_and_every_step_keeps_its_models() {
        let read: Settings = serde_json::from_value(stored_before()).unwrap();
        assert_eq!((read.mode, read.reading_usd), (Mode::Live, 1.5));
        let models = |step| -> Vec<&str> {
            let models = read.models(step).choices();
            models.map(ModelChoice::model).collect()
        };
        for step in [
            CallStep::Find,
            CallStep::Sort,
            CallStep::PlanProof,
            CallStep::RepairProof,
        ] {
            assert_eq!(models(step), ["claude-x", "vendor/a"]);
        }
        for step in [
            CallStep::Verify,
            CallStep::DoubtMustFix,
            CallStep::ExtractRules,
            CallStep::SearchRules,
            CallStep::JudgeRules,
            CallStep::DoubtBreaks,
            CallStep::FindUnwritten,
            CallStep::CheckUnwritten,
            CallStep::WeighRules,
            CallStep::CheckComments,
            CallStep::DoubtComments,
            CallStep::DoubtProof,
            CallStep::CheckTicket,
            CallStep::LearnFromComments,
        ] {
            assert_eq!(models(step), ["vendor/b"]);
        }
        assert_eq!(models(CallStep::Summarize), ["gemini-x"]);
        // The checks of the settings page are the switches of their prompts.
        let off: Vec<_> = steps::all().filter(|step| !read.is_on(*step)).collect();
        let expected = [
            CallStep::CheckTicket,
            CallStep::WeighRules,
            CallStep::LearnFromComments,
        ];
        assert_eq!(off, expected);
    }

    #[test]
    fn a_step_of_a_newer_version_costs_no_other_setting() {
        let mut stored = stored_before();
        stored["models"] = json!({
            "sort": [["open_router", "vendor/c"], null],
            "find": "something new",
            "dream": [["open_router", "vendor/c"], null],
        });
        stored["off"] = json!(["dream", "summarize"]);
        let read: Settings = serde_json::from_value(stored).unwrap();
        assert_eq!(read.mode, Mode::Live);
        assert_eq!(read.models.len(), 1);
        assert_eq!(read.models(CallStep::Sort).first().model(), "vendor/c");
        assert_eq!(read.models(CallStep::Find).first().model(), "claude-x");
        assert_eq!(read.off, BTreeSet::from([CallStep::Summarize]));
    }

    #[test]
    fn sharing_the_models_of_a_step_reaches_the_steps_with_its_role_and_no_others() {
        let mut settings = Settings::default();
        let models =
            |name| StepModels::try_from((choice(GatewayKind::Mistral, name), None)).unwrap();
        settings.models.insert(CallStep::Sort, models("sorter"));
        settings
            .models
            .insert(CallStep::JudgeRules, models("judge"));
        settings.share_models(CallStep::Find, models("shared"));
        let used = |step| settings.models(step).first().model();
        assert_eq!(used(CallStep::Sort), "shared");
        assert_eq!(used(CallStep::PlanProof), "shared");
        assert_eq!(used(CallStep::JudgeRules), "judge");
        assert_eq!(used(CallStep::Verify), "openai/gpt-6-luna");
    }

    #[test]
    fn work_that_has_begun_takes_over_new_models_and_nothing_else() {
        let models =
            |name| StepModels::try_from((choice(GatewayKind::Mistral, name), None)).unwrap();
        let begun = Settings::default();
        let mut current = begun.clone();
        current.mode = Mode::Live;
        current.switch(CallStep::Summarize, false);
        current.finder = models("shared");
        current.models.insert(CallStep::Sort, models("sorter"));
        let taken = begun.with_models_of(current.clone());
        assert_eq!(taken.models(CallStep::Find), &current.finder);
        assert_eq!(taken.models(CallStep::Sort), &models("sorter"));
        assert_eq!(taken.mode, Mode::Silent);
        assert!(taken.is_on(CallStep::Summarize));
    }

    #[test]
    fn what_is_missing_is_told_once_for_all_that_need_it_and_not_for_what_is_off() {
        let mut settings = Settings::default();
        let missing = |settings: &Settings| -> Vec<String> {
            let missing = settings.missing(&[]);
            missing.iter().map(MissingModel::to_string).collect()
        };
        let reason = "cannot run: no AI provider is set up yet";
        assert_eq!(
            missing(&settings),
            [format!("Find, Check the guides and 19 more {reason}")]
        );
        for step in [CallStep::Summarize, CallStep::CheckComments, CallStep::Find] {
            settings.switch(step, false);
        }
        assert!(settings.is_on(CallStep::Find));
        assert!(!settings.is_on(CallStep::DoubtComments));
        assert_eq!(
            missing(&settings),
            [format!("Find, Check the guides and 16 more {reason}")]
        );
        let first = settings.finder.first();
        let users = settings.users_of(first.provider(), first.model());
        assert_eq!(names(&users[..3]), "Find, Sort and Weigh the findings");
    }
}

//! Gives the prompts other models before a provider or one of its models goes.

use std::collections::BTreeMap;
use std::fmt;

use knightsaber_llm::GatewayKind;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor};

use crate::draft::state;
use crate::providers::{MOST_USD, Model, Provider};
use crate::settings::{ModelChoice, PromptKey, Settings, StepModels, store};

/// What is about to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leaving {
    pub provider: GatewayKind,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum How {
    SwitchedOff,
    Removed,
    /// Only this model is switched off.
    Model(String),
}

impl Leaving {
    pub fn new(provider: GatewayKind, how: How) -> Self {
        Self { provider, how }
    }

    fn takes(&self, choice: &ModelChoice) -> bool {
        self.takes_model(choice.provider(), choice.model())
    }

    fn takes_model(&self, provider: GatewayKind, id: &str) -> bool {
        self.provider == provider
            && match &self.how {
                How::SwitchedOff | How::Removed => true,
                How::Model(model) => model == id,
            }
    }
}

/// A prompt that is on and uses what goes.
#[derive(Debug, Clone)]
pub(crate) struct Affected {
    pub prompt: PromptKey,
    pub name: String,
    pub models: StepModels,
    pub loses_first: bool,
    pub loses_backup: bool,
}

impl Affected {
    /// Whether it can go on without a new model.
    pub fn loses_only_backup(&self) -> bool {
        self.loses_backup && !self.loses_first
    }
}

/// A model that can take over.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate {
    pub choice: ModelChoice,
    /// The name of the provider.
    pub provider: String,
    pub name: String,
    /// For a million output tokens, which says best how strong an unknown model is.
    usd: f64,
}

/// The candidate that is chosen at first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Proposal {
    pub choice: ModelChoice,
    pub reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reason {
    /// It is the backup of most prompts that lose their first model.
    Backup,
    /// Its price is closest to the one of this model.
    Price(String),
    /// Nobody knows what the model that goes costs.
    UnknownPrice,
}

/// What a prompt gets instead of what goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Successor {
    Model(ModelChoice),
    /// Only for a prompt that keeps its first model.
    NoBackup,
}

/// The new models of all prompts.
#[derive(Debug, Clone)]
pub(crate) struct Replacement {
    pub common: ModelChoice,
    /// What single prompts get instead of the common one.
    pub own: BTreeMap<PromptKey, Successor>,
}

/// Lists what can run once `leaving` is gone, by provider and name.
pub(crate) fn candidates(providers: &[Provider], leaving: &Leaving) -> Vec<Candidate> {
    let usable = providers.iter();
    // One that has just refused the key or is out of credit would fail at once.
    let usable = usable.filter(|provider| provider.is_usable() && provider.problem.is_none());
    let offers = usable.flat_map(|provider| {
        let models = provider.models.iter();
        let models = models.filter(|model| {
            !model.is_refused
                && !leaving.takes_model(provider.kind, &model.id)
                && provider.promise.for_model(&model.id).is_ok()
        });
        models.filter_map(|model| {
            Some(Candidate {
                choice: ModelChoice::new(provider.kind, &model.id).ok()?,
                provider: provider.name.clone(),
                name: model.name.clone(),
                usd: output_usd(model)?,
            })
        })
    });
    offers.collect()
}

fn output_usd(model: &Model) -> Option<f64> {
    model.price().map(|price| price.rates.output)
}

/// Picks the backup that more than half of the prompts have that lose their first model. Otherwise
/// it is the candidate with the price closest to the most expensive model that goes, because a much
/// weaker one would miss more and nobody would notice.
pub(crate) fn propose(
    affected: &[Affected],
    candidates: &[Candidate],
    providers: &[Provider],
    leaving: &Leaving,
) -> Option<Proposal> {
    let losing: Vec<_> = affected
        .iter()
        .filter(|prompt| prompt.loses_first)
        .collect();
    let backs_up_most = |candidate: &&Candidate| {
        let backups = losing.iter().filter_map(|prompt| prompt.models.backup());
        let count = backups.filter(|own| **own == candidate.choice).count();
        count * 2 > losing.len()
    };
    if let Some(backup) = candidates.iter().find(backs_up_most) {
        return Some(Proposal {
            choice: backup.choice.clone(),
            reason: Reason::Backup,
        });
    }
    let mut own = providers.iter().filter(|own| own.kind == leaving.provider);
    let models = own.next().map_or(&[][..], |provider| &provider.models);
    let is_used = |model: &&Model| {
        let mut choices = affected.iter().flat_map(|prompt| prompt.models.choices());
        choices.any(|choice| leaving.takes(choice) && choice.model() == model.id)
    };
    let priced = models.iter().filter(is_used);
    let priced = priced.filter_map(|model| Some((model, output_usd(model)?)));
    let dearest = priced.max_by(|one, other| one.1.total_cmp(&other.1));
    let wanted_usd = dearest.map_or(MOST_USD, |(_, usd)| usd);
    let closest = candidates.iter().min_by(|one, other| {
        let [one, other] = [one, other].map(|each| price_distance(each.usd, wanted_usd));
        one.total_cmp(&other)
    })?;
    Some(Proposal {
        choice: closest.choice.clone(),
        reason: dearest.map_or(Reason::UnknownPrice, |(model, _)| {
            Reason::Price(model.name.clone())
        }),
    })
}

/// How many times more one costs than the other, on a scale where free models have a place too.
fn price_distance(one: f64, other: f64) -> f64 {
    const FREE: f64 = 0.01;
    ((one + FREE) / (other + FREE)).ln().abs()
}

/// How many of the prompts cannot run any more when nothing takes over.
pub(crate) fn count_stopped(
    affected: &[Affected],
    providers: &[Provider],
    leaving: &Leaving,
) -> usize {
    let can_run = |prompt: &Affected| {
        let rest = prompt.models.replaced(|own| leaving.takes(own), None);
        rest.is_some_and(|models| models.can_run(providers))
    };
    affected.iter().filter(|prompt| !can_run(prompt)).count()
}

/// Names what a question about `affected` was asked about, so that a later change is noticed.
pub(crate) fn seen(affected: &[Affected]) -> String {
    let shown = affected.iter().map(|user| (user.prompt, &user.models));
    state(&shown.collect::<Vec<_>>())
}

impl fmt::Display for PromptKey {
    /// How a form names a prompt.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step(step) => write!(formatter, "step-{}", step.name()),
            Self::Custom(id) => write!(formatter, "custom-{id}"),
            Self::Version(repo_id, step) => write!(formatter, "repo-{repo_id}-{}", step.name()),
        }
    }
}

impl Settings {
    /// The prompts that are on and use what goes.
    pub(crate) fn affected_by(&self, leaving: &Leaving) -> Vec<Affected> {
        let users = self.model_users().filter(|user| user.is_on);
        let affected = users.filter_map(|user| {
            let loses_first = leaving.takes(user.models.first());
            let loses_backup = user.models.backup().is_some_and(|own| leaving.takes(own));
            (loses_first || loses_backup).then(|| Affected {
                prompt: user.prompt,
                name: user.name.into_owned(),
                models: user.models.clone(),
                loses_first,
                loses_backup,
            })
        });
        affected.collect()
    }

    /// How many prompts are off and use what goes.
    pub(crate) fn count_off(&self, leaving: &Leaving) -> usize {
        let off = self.model_users().filter(|user| !user.is_on);
        off.filter(|user| user.models.choices().any(|choice| leaving.takes(choice)))
            .count()
    }

    /// Gives every prompt its new models, also those that are off, and stores them.
    pub(crate) async fn replace_models(
        &mut self,
        connection: &mut PgConnection,
        leaving: &Leaving,
        replacement: &Replacement,
    ) -> sqlx::Result<()> {
        let Replacement { common, own } = replacement;
        let is_leaving = |choice: &ModelChoice| leaving.takes(choice);
        let replaced = |models: &StepModels, successor: Option<&Successor>| {
            let successor = match successor {
                None => Some(common),
                Some(Successor::Model(choice)) => Some(choice),
                Some(Successor::NoBackup) => None,
            };
            let replaced = models.replaced(is_leaving, successor);
            replaced.filter(|replaced| replaced != models)
        };
        // Read before the models that steps share are changed.
        let steps: Vec<_> = own
            .iter()
            .filter_map(|(prompt, successor)| match prompt {
                PromptKey::Step(step) => {
                    Some((*step, replaced(self.models(*step), Some(successor))?))
                }
                PromptKey::Custom(_) | PromptKey::Version(..) => None,
            })
            .collect();
        let shared = [&mut self.finder, &mut self.verifier, &mut self.summarizer];
        for models in shared.into_iter().chain(self.models.values_mut()) {
            if let Some(replaced) = replaced(models, None) {
                *models = replaced;
            }
        }
        self.models.extend(steps);
        store(&mut *connection, self).await?;
        for prompt in &self.prompts.custom {
            let key = PromptKey::Custom(prompt.id);
            if let Some(models) = replaced(&prompt.models, own.get(&key)) {
                sqlx::query(
                    "UPDATE custom_prompts SET models = $2, updated_at = now() WHERE id = $1",
                )
                .bind(prompt.id)
                .bind(Json(models))
                .execute(&mut *connection)
                .await?;
            }
        }
        for version in &self.prompts.versions {
            let key = PromptKey::Version(version.repo_id, version.step);
            if let Some(models) = replaced(&version.models, own.get(&key)) {
                sqlx::query(
                    "UPDATE repo_prompts SET models = $3, updated_at = now()
                     WHERE repo_id = $1 AND step = $2",
                )
                .bind(version.repo_id)
                .bind(version.step.name())
                .bind(Json(models))
                .execute(&mut *connection)
                .await?;
            }
        }
        Ok(())
    }
}

impl Replacement {
    /// Whether all its models are still on, have a price and work. Inside of the transaction that
    /// uses them, because the list of candidates was made before it began.
    pub async fn is_available(&self, connection: &mut PgConnection) -> sqlx::Result<bool> {
        let own = self.own.values().filter_map(|successor| match successor {
            Successor::Model(choice) => Some(choice),
            Successor::NoBackup => None,
        });
        for choice in std::iter::once(&self.common).chain(own) {
            if !is_available(&mut *connection, choice).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

async fn is_available(database: impl PgExecutor<'_>, choice: &ModelChoice) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT FROM providers AS p JOIN provider_models AS m ON m.provider = p.id
             WHERE p.id = $1 AND m.id = $2 AND p.is_on AND p.problem IS NULL
               AND m.is_on AND NOT m.is_refused
               AND COALESCE(m.own_price, m.listed_price) IS NOT NULL)",
    )
    .bind(choice.provider().id())
    .bind(choice.model())
    .fetch_one(database)
    .await
}

//! The choice of a model and its backup.

use std::borrow::Cow;

use knightsaber_llm::GatewayKind;
use knightsaber_ui::parts::{ValueGroup, ValueOption, ValueSelect};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::provider_parts::NO_ROUTE;
use super::settings::Labeled;
use super::words;
use crate::providers::{Model, Names, Provider};
use crate::settings::{ModelChoice, StepModels};

/// Every model that is on, under the name of its provider.
pub(super) struct Offered<'a> {
    provider: &'a str,
    /// Value and name.
    models: Vec<(String, Cow<'a, str>)>,
}

impl<'a> Offered<'a> {
    pub fn all(providers: &'a [Provider]) -> Vec<Self> {
        let usable = providers.iter();
        let usable = usable.filter(|provider| provider.is_usable() && !provider.models.is_empty());
        usable
            .map(|provider| {
                // Some makers want their models to be asked for directly.
                let is_allowed =
                    |model: &&Model| ModelChoice::new(provider.kind, &model.id).is_ok();
                let models = provider.models.iter().filter(is_allowed);
                let models = models.map(|model| {
                    let name = if provider.promise.leaves_out(&model.id) {
                        format!("{} - {NO_ROUTE}", model.name).into()
                    } else {
                        model.name.as_str().into()
                    };
                    (value(provider.kind, &model.id), name)
                });
                Self {
                    provider: &provider.name,
                    models: models.collect(),
                }
            })
            .collect()
    }
}

/// How a form writes a choice.
pub(in crate::admin) fn value_of(choice: &ModelChoice) -> String {
    value(choice.provider(), choice.model())
}

/// How a form writes a model. No id of a provider has a space.
fn value(provider: GatewayKind, model: &str) -> String {
    format!("{} {model}", provider.id())
}

/// How a model reads that nobody can choose now.
fn lost_name(value: &str, names: &Names) -> Option<String> {
    let (provider, model) = value.split_once(' ')?;
    let provider = GatewayKind::from_id(provider)?;
    let model = words::name(model);
    Some(format!("{model} at {} (not available)", names.of(provider)))
}

/// What is chosen in the two fields, as the form writes it.
#[derive(Debug, Clone, Default)]
pub(in crate::admin) struct Chosen {
    pub model: String,
    pub backup: String,
}

impl From<&StepModels> for Chosen {
    fn from(models: &StepModels) -> Self {
        Self {
            model: value_of(models.first()),
            backup: models.backup().map(value_of).unwrap_or_default(),
        }
    }
}

pub(super) struct ModelFields<'a> {
    pub offered: &'a [Offered<'a>],
    pub chosen: &'a Chosen,
    pub names: &'a Names,
}

impl<L: DataLoader> WebRenderSync<L> for ModelFields<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let options: Vec<Vec<ValueOption<'_>>> = self
            .offered
            .iter()
            .map(|offered| {
                let models = offered.models.iter();
                let options = models.map(|(value, label)| ValueOption { value, label });
                options.collect()
            })
            .collect();
        let groups = self.offered.iter().zip(&options);
        let groups = groups.map(|(offered, options)| ValueGroup {
            label: Some(offered.provider),
            options,
        });
        let first: Vec<_> = groups.collect();
        let none = [ValueOption {
            value: "none",
            label: "None",
        }];
        let mut backups = vec![ValueGroup {
            label: None,
            options: &none,
        }];
        backups.extend_from_slice(&first);

        // A first model that cannot be chosen any more is not offered, so that nobody saves it again.
        // Without a choice, the stored one stays.
        let is_offered = |value: &&str| {
            let mut models = self.offered.iter().flat_map(|offered| &offered.models);
            models.any(|(offered, _)| offered == value)
        };
        let model = Some(self.chosen.model.as_str()).filter(is_offered);
        let backup = Some(self.chosen.backup.as_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("none");
        // A lost backup stays chosen until somebody takes another one. Otherwise saving the text of a
        // prompt would drop it without a word.
        let lost = if backup == "none" || is_offered(&backup) {
            None
        } else {
            lost_name(backup, self.names)
        };
        let lost = lost.as_deref().map(|label| {
            [ValueOption {
                value: backup,
                label,
            }]
        });
        if let Some(lost) = &lost {
            let group = ValueGroup {
                label: None,
                options: lost,
            };
            backups.insert(1, group);
        }
        html_sync! {
            {Labeled {
                id: "model",
                label: "Model",
                control: ValueSelect {
                    id: Some("model"),
                    name: Some("model"),
                    groups: &first,
                    value: model,
                    placeholder: model.is_none().then_some("Choose a model"),
                    ..ValueSelect::default()
                },
            }}
            {Labeled {
                id: "backup",
                label: "Backup",
                control: ValueSelect {
                    id: Some("backup"),
                    name: Some("backup"),
                    groups: &backups,
                    value: Some(backup),
                    ..ValueSelect::default()
                },
            }}
        }
        .render(cx)
    }
}

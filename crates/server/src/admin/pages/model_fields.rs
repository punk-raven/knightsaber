//! The choice of a model and its backup.

use std::borrow::Cow;

use knightsaber_llm::GatewayKind;
use knightsaber_ui::parts::{ValueGroup, ValueOption, ValueSelect};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::provider_parts::NO_ROUTE;
use super::settings::Labeled;
use crate::providers::{Model, Provider};
use crate::settings::{ModelChoice, StepModels};

/// Every model that is on, under the name of its provider.
pub(super) struct Offered<'a> {
    provider: GatewayKind,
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
                    provider: provider.kind,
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
}

impl<L: DataLoader> WebRenderSync<L> for ModelFields<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let options: Vec<Vec<ValueOption<'_>>> = self
            .offered
            .iter()
            .map(|offered| {
                let models = offered.models.iter();
                let options = models.map(|(value, label)| ValueOption {
                    value,
                    label,
                    disabled: false,
                });
                options.collect()
            })
            .collect();
        let groups = self.offered.iter().zip(&options);
        let groups = groups.map(|(offered, options)| ValueGroup {
            label: Some(offered.provider.name()),
            options,
        });
        let first: Vec<_> = groups.collect();
        let none = [ValueOption {
            value: "none",
            label: "None",
            disabled: false,
        }];
        let mut backups = vec![ValueGroup {
            label: None,
            options: &none,
        }];
        backups.extend_from_slice(&first);

        // A model that cannot be chosen any more is not offered, so that nobody saves it again.
        let is_offered = |value: &&str| {
            let mut models = self.offered.iter().flat_map(|offered| &offered.models);
            models.any(|(offered, _)| offered == value)
        };
        let model = Some(self.chosen.model.as_str()).filter(is_offered);
        let backup = Some(self.chosen.backup.as_str()).filter(is_offered);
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
                    value: Some(backup.unwrap_or("none")),
                    ..ValueSelect::default()
                },
            }}
        }
        .render(cx)
    }
}

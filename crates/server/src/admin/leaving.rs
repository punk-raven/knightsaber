//! Switches off or removes a provider or a model. When prompts use it, a dialog asks first what they
//! use instead.

use std::collections::BTreeMap;

use axum::extract::Query;
use axum::http::Uri;
use axum::response::{IntoResponse, Redirect, Response};
use knightsaber_llm::GatewayKind;
use serde::Serialize;
use sqlx::PgConnection;

use super::agent_setup::{Fields, refused};
use super::notice::{Done, Refusal};
use super::pages::add_provider::{Dialog, Remove};
use super::pages::model_fields::value_of;
use super::pages::provider::ModelFilter;
use super::pages::replace::{NO_BACKUP, Replace, own_field};
use super::pages::settings::providers_page;
use super::providers::{ProviderQuery, filtered_page_of, page_of};
use super::settings::{Extra, Section, done, open_in};
use super::{Admin, PageError};
use crate::providers::Switched;
use crate::replace::{
    Affected, Candidate, How, Leaving, Replacement, Successor, candidates, count_stopped, propose,
    seen,
};
use crate::settings::{InvalidStep, Settings};

/// Where someone pressed the button, which is behind the dialog and where they come back to.
pub(super) enum Origin {
    /// The list of providers, with the models of some of them.
    List(Vec<GatewayKind>),
    /// The page of the provider.
    Provider(ModelFilter),
}

impl Origin {
    /// Reads the address of the page. Every other one stands for the page of the provider.
    pub fn read(kind: GatewayKind, back: &str) -> Self {
        if let Some(open) = open_in(back) {
            return Self::List(open);
        }
        let uri = back.parse::<Uri>().ok();
        let uri = uri.filter(|uri| uri.authority().is_none() && uri.path() == page_of(kind));
        let filter = uri.and_then(|uri| Query::try_from_uri(&uri).ok());
        Self::Provider(filter.map(|Query(filter)| filter).unwrap_or_default())
    }

    pub fn page(&self, kind: GatewayKind) -> String {
        match self {
            Self::List(open) => providers_page(open),
            Self::Provider(filter) => filtered_page_of(kind, filter),
        }
    }
}

/// What the dialog was answered with, as the form writes it.
struct Answer {
    /// The state that the dialog showed.
    seen: String,
    common: String,
    /// Only those that differ from the common one, by the name of their field.
    own: BTreeMap<String, String>,
    /// Goes on although nothing can take over.
    is_sure: bool,
}

impl Answer {
    /// Returns nothing for a form that is not from the dialog.
    fn read(fields: &Fields) -> Option<Self> {
        let seen = fields.one("seen");
        let own = fields.0.iter().filter(|(_, value)| !value.is_empty());
        (!seen.is_empty()).then(|| Self {
            seen,
            common: fields.one("replacement"),
            own: own.cloned().collect(),
            is_sure: !fields.one("sure").is_empty(),
        })
    }

    fn replacement(
        &self,
        affected: &[Affected],
        candidates: &[Candidate],
    ) -> Result<Replacement, Refusal> {
        let choice = |value: &str| {
            if value.is_empty() {
                return Err(Refusal::Models(InvalidStep::MissingModel));
            }
            let mut candidates = candidates.iter();
            let chosen = candidates.find(|candidate| value_of(&candidate.choice) == value);
            let chosen = chosen.ok_or(Refusal::ReplacementGone)?;
            Ok(chosen.choice.clone())
        };
        let mut own = BTreeMap::new();
        for prompt in affected {
            let successor = match self.own.get(&own_field(prompt.prompt)) {
                None => continue,
                Some(value) if value == NO_BACKUP && prompt.loses_only_backup() => {
                    Successor::NoBackup
                }
                Some(value) => Successor::Model(choice(value)?),
            };
            own.insert(prompt.prompt, successor);
        }
        Ok(Replacement {
            common: choice(&self.common)?,
            own,
        })
    }
}

enum Outcome {
    Gone {
        has_replaced: bool,
    },
    /// There is no such model.
    Unknown,
    /// Prompts use it, so the dialog has to be answered first.
    Asks,
    Refused(Refusal),
}

impl Admin {
    pub(super) async fn leave(
        &self,
        leaving: &Leaving,
        origin: Origin,
        fields: &Fields,
    ) -> Result<Response, PageError> {
        let kind = leaving.provider;
        let answer = Answer::read(fields);
        let has_replaced = match self.try_leave(leaving, answer.as_ref()).await? {
            Outcome::Gone { has_replaced } => has_replaced,
            Outcome::Unknown => return Ok(Redirect::to(&origin.page(kind)).into_response()),
            Outcome::Asks => {
                let question = question_page(leaving, &origin.page(kind));
                return Ok(Redirect::to(&question).into_response());
            }
            Outcome::Refused(refusal) => {
                let page = self.ask(leaving, origin, answer, Some(refusal)).await?;
                return Ok(if page.status().is_redirection() {
                    page
                } else {
                    refused(page)
                });
            }
        };
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, how = ?leaving.how, has_replaced, "provider or model gone");
        let (page, told) = match (&leaving.how, &origin) {
            (How::Removed, Origin::Provider(_)) => {
                (Section::Providers.page().to_owned(), Done::Removed)
            }
            (How::Removed, Origin::List(_)) => (origin.page(kind), Done::Removed),
            _ if has_replaced => (origin.page(kind), Done::Replaced),
            _ => (origin.page(kind), Done::Saved),
        };
        Ok(done(&page, told))
    }

    /// Changes the prompts and lets the provider or model go in one transaction. Everything that goes
    /// takes the same lock, so no prompt can begin to use it in between.
    async fn try_leave(
        &self,
        leaving: &Leaving,
        answer: Option<&Answer>,
    ) -> Result<Outcome, PageError> {
        // Providers may be asked what they promise, which takes too long for a transaction.
        let zero_retention = self.settings.load().await?.zero_retention;
        let providers = self.providers.list().await?;
        let (mut transaction, mut settings) = self.settings.lock().await?;
        let affected = self.affected(&settings, leaving);
        let mut has_replaced = false;
        if !affected.is_empty() {
            let Some(answer) = answer else {
                return Ok(Outcome::Asks);
            };
            if answer.seen != seen(&affected) || settings.zero_retention != zero_retention {
                return Ok(Outcome::Refused(Refusal::UsersChanged));
            }
            let candidates = candidates(&providers, leaving);
            if !candidates.is_empty() {
                let replacement = match answer.replacement(&affected, &candidates) {
                    Ok(replacement) => replacement,
                    Err(refusal) => return Ok(Outcome::Refused(refusal)),
                };
                if !replacement.is_available(&mut transaction).await? {
                    return Ok(Outcome::Refused(Refusal::ReplacementGone));
                }
                settings
                    .replace_models(&mut transaction, leaving, &replacement)
                    .await?;
                has_replaced = true;
            } else if !answer.is_sure {
                // What could take over is gone since the dialog was shown.
                return Ok(Outcome::Refused(Refusal::ReplacementGone));
            }
        }
        if self.let_go(&mut transaction, leaving).await? == Switched::Unknown {
            return Ok(Outcome::Unknown);
        }
        transaction.commit().await?;
        Ok(Outcome::Gone { has_replaced })
    }

    async fn let_go(
        &self,
        connection: &mut PgConnection,
        leaving: &Leaving,
    ) -> sqlx::Result<Switched> {
        let kind = leaving.provider;
        match &leaving.how {
            How::SwitchedOff => self.providers.switch(connection, kind, false).await?,
            How::Removed => self.providers.remove(connection, kind).await?,
            How::Model(model) => {
                let providers = &self.providers;
                return providers.switch_model(connection, kind, model, false).await;
            }
        }
        Ok(Switched::Done)
    }

    /// Lists the prompts that need another model.
    fn affected(&self, settings: &Settings, leaving: &Leaving) -> Vec<Affected> {
        // The key in the environment takes over from one that is removed.
        if leaving.how == How::Removed && self.providers.is_in_env(leaving.provider) {
            return Vec::new();
        }
        settings.affected_by(leaving)
    }

    /// Shows the dialog, or the page behind it when there is nothing to ask.
    pub(super) async fn show_question(
        &self,
        leaving: &Leaving,
        origin: Origin,
    ) -> Result<Response, PageError> {
        self.ask(leaving, origin, None, None).await
    }

    async fn ask(
        &self,
        leaving: &Leaving,
        origin: Origin,
        answer: Option<Answer>,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let kind = leaving.provider;
        let back = origin.page(kind);
        let providers = self.providers.list().await?;
        let Some(provider) = providers.iter().find(|provider| provider.kind == kind) else {
            return Ok(Redirect::to(Section::Providers.page()).into_response());
        };
        let settings = self.settings.load().await?;
        let affected = self.affected(&settings, leaving);
        if affected.is_empty() {
            if leaving.how != How::Removed {
                return Ok(Redirect::to(&back).into_response());
            }
            let is_in_env = self.providers.is_in_env(kind);
            let dialog = Dialog::Remove(Remove {
                kind,
                name: provider.name.clone(),
                is_in_env,
                back,
            });
            return self.show_above(kind, origin, dialog).await;
        }
        let candidates = candidates(&providers, leaving);
        let proposal = propose(&affected, &candidates, &providers, leaving);
        // What cannot be chosen any more is proposed anew.
        let is_offered = |value: &String| {
            let mut candidates = candidates.iter();
            candidates.any(|candidate| value_of(&candidate.choice) == *value)
        };
        let (common, own) = answer.map(|answer| (answer.common, answer.own)).unzip();
        let mut own = own.unwrap_or_default();
        own.retain(|_, value| value == NO_BACKUP || is_offered(value));
        let dialog = Dialog::Replace(Box::new(Replace {
            stopped: count_stopped(&affected, &providers, leaving),
            off: settings.count_off(leaving),
            seen: seen(&affected),
            names: provider
                .models
                .iter()
                .map(|model| (model.id.clone(), model.name.clone()))
                .collect(),
            leaving: leaving.clone(),
            provider: provider.name.clone(),
            common: common.filter(is_offered),
            own,
            affected,
            candidates,
            proposal,
            back,
            refusal,
        }));
        self.show_above(kind, origin, dialog).await
    }

    async fn show_above(
        &self,
        kind: GatewayKind,
        origin: Origin,
        dialog: Dialog,
    ) -> Result<Response, PageError> {
        match origin {
            Origin::List(open) => {
                let extra = Extra {
                    section: Section::Providers,
                    open,
                    dialog: Some(dialog),
                    ..Extra::default()
                };
                self.settings_page(extra).await
            }
            Origin::Provider(filter) => {
                let query = ProviderQuery::default();
                self.provider_page(kind, query, filter, None, Some(dialog))
                    .await
            }
        }
    }
}

/// Where the dialog is, and where its form is sent.
pub(super) fn address_of(leaving: &Leaving) -> String {
    let what = match &leaving.how {
        How::SwitchedOff => "switch",
        How::Removed => "remove",
        How::Model(_) => "model",
    };
    format!("{}/{what}", page_of(leaving.provider))
}

/// The address of the dialog with all that it needs, so that it can be loaded again.
fn question_page(leaving: &Leaving, back: &str) -> String {
    #[derive(Serialize)]
    struct Query<'a> {
        off: Option<&'a str>,
        back: &'a str,
    }
    let off = match &leaving.how {
        How::Model(model) => Some(model.as_str()),
        How::SwitchedOff | How::Removed => None,
    };
    let query = serde_urlencoded::to_string(Query { off, back }).unwrap_or_default();
    format!("{}?{query}", address_of(leaving))
}

//! The page of one provider, and the steps to add or remove one.

use axum::extract::{Form, FromRequestParts, Path, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use knightsaber_llm::{CallProblem, Connection, GatewayKind, LlmError, Price, own_address};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use super::agent_setup::{OnOff, refused};
use super::notice::{Done, Refusal};
use super::pages::add_provider::Dialog;
use super::pages::provider::{HIGHEST_MONTH_USD, ModelFilter, ProviderPage};
use super::pages::settings::providers_page;
use super::pages::{Nav, Page};
use super::settings::{Extra, Section, dollars, done, open_in};
use super::{Admin, PageError};
use crate::providers::{KeySource, Promise, Provider, ProviderLimits, Switched};
use crate::settings::{Limits, Mode, Settings};

/// The provider that the address names.
pub(super) struct Kind(GatewayKind);

impl<S: Send + Sync> FromRequestParts<S> for Kind {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let id = Path::<String>::from_request_parts(parts, state).await;
        let kind = id.ok().and_then(|Path(id)| GatewayKind::from_id(&id));
        kind.map(Self).ok_or(StatusCode::NOT_FOUND)
    }
}

#[derive(Default, Deserialize)]
pub(super) struct ProviderQuery {
    edit: Option<String>,
    price: Option<String>,
    done: Option<Done>,
}

fn page_of(kind: GatewayKind) -> String {
    format!("/settings/{}", kind.id())
}

fn filtered_page_of(kind: GatewayKind, filter: &ModelFilter) -> String {
    let page = page_of(kind);
    match serde_urlencoded::to_string(filter) {
        Ok(query) if !query.is_empty() => format!("{page}?{query}"),
        _ => page,
    }
}

pub(super) async fn show(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Query(query): Query<ProviderQuery>,
    Query(filter): Query<ModelFilter>,
) -> Result<Response, PageError> {
    admin.provider_page(kind, query, filter, None).await
}

#[derive(Deserialize)]
pub(super) struct KeyForm {
    #[serde(default)]
    pub key: SecretString,
    #[serde(default)]
    pub address: String,
}

pub(super) async fn save_key(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<KeyForm>,
) -> Result<Response, PageError> {
    if admin.providers.find(kind).await?.is_none() {
        return Ok(Redirect::to(Section::Providers.page()).into_response());
    }
    match admin.connect(kind, &form).await? {
        Ok(()) => Ok(done(&page_of(kind), Done::KeySaved)),
        Err(refusal) => {
            let query = ProviderQuery {
                edit: Some("key".to_owned()),
                ..ProviderQuery::default()
            };
            admin
                .refuse_provider(kind, query, ModelFilter::default(), refusal)
                .await
        }
    }
}

pub(super) async fn test_key(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let Some(connection) = admin.connection(kind).await? else {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    };
    match refusal_of(kind, admin.providers.check(&connection).await?) {
        None => {
            admin.queue.resume_over_limit().await?;
            Ok(done(&page_of(kind), Done::KeyAccepted))
        }
        Some(refusal) => admin.refuse_plainly(kind, refusal).await,
    }
}

pub(super) async fn refresh(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let Some(connection) = admin.connection(kind).await? else {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    };
    match refusal_of(kind, admin.providers.update(&connection).await?) {
        None => Ok(done(&page_of(kind), Done::ListUpdated)),
        Some(refusal) => admin.refuse_plainly(kind, refusal).await,
    }
}

#[derive(Deserialize)]
pub(super) struct LimitsForm {
    day: String,
    month: String,
    /// Not asked while a provider is added.
    at_limit: Option<AtLimit>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AtLimit {
    Backup,
    Wait,
}

impl LimitsForm {
    fn read(&self) -> Option<ProviderLimits> {
        Some(ProviderLimits {
            day_usd: dollars(&self.day, Limits::HIGHEST_USD)?,
            month_usd: dollars(&self.month, HIGHEST_MONTH_USD)?,
            waits: self.at_limit == Some(AtLimit::Wait),
        })
    }
}

pub(super) async fn save_limits(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<LimitsForm>,
) -> Result<Response, PageError> {
    let Some(limits) = form.read() else {
        return admin.refuse_plainly(kind, Refusal::Amount).await;
    };
    admin.set_limits(kind, limits).await?;
    Ok(done(&page_of(kind), Done::Saved))
}

#[derive(Deserialize)]
pub(super) struct SwitchForm {
    switch: OnOff,
    /// The list of providers, when the form stands there.
    #[serde(default)]
    back: String,
}

pub(super) async fn switch(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let is_on = form.switch == OnOff::On;
    let used = admin.settings.load().await?.users_of(kind, None);
    if !is_on && !used.is_empty() {
        let refusal = Refusal::Used(used);
        return match open_in(&form.back) {
            Some(open) => admin.refuse_in_list(open, refusal).await,
            None => admin.refuse_plainly(kind, refusal).await,
        };
    }
    admin.providers.switch(kind, is_on).await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(provider = %kind, is_on, "provider switched");
    let page = open_in(&form.back).map_or_else(|| page_of(kind), |open| providers_page(&open));
    Ok(done(&page, Done::Saved))
}

#[derive(Deserialize)]
pub(super) struct RetentionForm {
    /// Whether the account has zero data retention, as the operator says.
    has_it: bool,
    /// The list of providers, when the form stands there.
    #[serde(default)]
    back: String,
}

pub(super) async fn confirm_retention(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<RetentionForm>,
) -> Result<Response, PageError> {
    let open = open_in(&form.back);
    let provider = admin.providers.find(kind).await?;
    if let Some(provider) = provider
        && let Some(connection) = &provider.connection
    {
        let change = |settings: &mut Settings| {
            let settings = &mut settings.zero_retention;
            if form.has_it {
                settings.confirm(connection, &provider.key_end);
            } else {
                settings.withdraw(kind);
            }
        };
        admin.settings.change(change).await?;
        admin.providers.ask_again(kind).await;
        tracing::info!(provider = %kind, has_it = form.has_it, "zero data retention confirmed");
    }
    let provider = admin.providers.find(kind).await?;
    if provider.is_some_and(|provider| matches!(provider.promise, Promise::Denied)) {
        let refusal = Refusal::KeepsData(kind);
        return match open {
            Some(open) => admin.refuse_in_list(open, refusal).await,
            None => admin.refuse_plainly(kind, refusal).await,
        };
    }
    admin.queue.resume_over_limit().await?;
    let page = open.map_or_else(|| page_of(kind), |open| providers_page(&open));
    Ok(done(&page, Done::Saved))
}

/// Has the name of the model under what should happen to it.
#[derive(Deserialize)]
pub(super) struct ModelForm {
    on: Option<String>,
    off: Option<String>,
    /// The list of providers, when the form stands there.
    #[serde(default)]
    back: String,
    #[serde(flatten)]
    filter: ModelFilter,
}

pub(super) async fn switch_model(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<ModelForm>,
) -> Result<Response, PageError> {
    let ModelForm {
        on,
        off,
        back,
        filter,
    } = form;
    let open = open_in(&back);
    let (model, is_on) = match (on, off) {
        (Some(model), None) => (model, true),
        (None, Some(model)) => (model, false),
        _ => return Ok(StatusCode::BAD_REQUEST.into_response()),
    };
    let query = ProviderQuery::default();
    let used = admin.settings.load().await?.users_of(kind, Some(&model));
    if !is_on && !used.is_empty() {
        let refusal = Refusal::Used(used);
        return match open {
            Some(open) => admin.refuse_in_list(open, refusal).await,
            None => admin.refuse_provider(kind, query, filter, refusal).await,
        };
    }
    match admin.providers.switch_model(kind, &model, is_on).await? {
        Switched::Done => {
            admin.queue.resume_over_limit().await?;
            tracing::info!(provider = %kind, model, is_on, "model switched");
            let page = open.map_or_else(
                || filtered_page_of(kind, &filter),
                |open| providers_page(&open),
            );
            Ok(done(&page, Done::Saved))
        }
        Switched::NoPrice => {
            let refusal = Refusal::NoPrice;
            admin.refuse_provider(kind, query, filter, refusal).await
        }
        Switched::Unknown => Ok(Redirect::to(&filtered_page_of(kind, &filter)).into_response()),
    }
}

#[derive(Deserialize)]
pub(super) struct PriceForm {
    model: String,
    /// Without both, the listed price counts again.
    input: Option<String>,
    output: Option<String>,
    #[serde(flatten)]
    filter: ModelFilter,
}

pub(super) async fn save_price(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<PriceForm>,
) -> Result<Response, PageError> {
    let price = match (&form.input, &form.output) {
        (None, None) => None,
        (input, output) => {
            let read = |text: &Option<String>| text.as_ref()?.trim().parse::<f64>().ok();
            let price = read(input).zip(read(output));
            let price = price.map(|(input, output)| Price::flat(input, output));
            let Some(price) = price.filter(Price::is_valid) else {
                let query = ProviderQuery {
                    price: Some(form.model),
                    ..ProviderQuery::default()
                };
                return admin
                    .refuse_provider(kind, query, form.filter, Refusal::Prices)
                    .await;
            };
            Some(price)
        }
    };
    admin
        .providers
        .set_price(kind, &form.model, price.as_ref())
        .await?;
    tracing::info!(provider = %kind, model = form.model, "price changed");
    Ok(done(&filtered_page_of(kind, &form.filter), Done::Saved))
}

#[derive(Deserialize)]
pub(super) struct AddQuery {
    #[serde(default)]
    q: String,
}

pub(super) async fn choose(
    State(admin): State<Admin>,
    Query(AddQuery { q }): Query<AddQuery>,
) -> Result<Response, PageError> {
    let connected = admin.providers.list().await?;
    let wanted = q.trim().to_lowercase();
    let offered = GatewayKind::ALL.into_iter().filter(|kind| {
        !connected.iter().any(|provider| provider.kind == *kind)
            && kind.name().to_lowercase().contains(&wanted)
    });
    let offered = offered.collect();
    admin.dialog(Dialog::Choose { offered, q }).await
}

pub(super) async fn show_connect(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    if admin.providers.find(kind).await?.is_some() {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    }
    admin.key_dialog(kind, String::new(), None).await
}

pub(super) async fn connect(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<KeyForm>,
) -> Result<Response, PageError> {
    match admin.connect(kind, &form).await? {
        Ok(()) => {
            let next = format!("/settings/add/{}/models", kind.id());
            Ok(Redirect::to(&next).into_response())
        }
        Err(refusal) => {
            let page = admin.key_dialog(kind, form.address, Some(refusal)).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
        }
    }
}

pub(super) async fn show_models(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let Some(Provider { promise, .. }) = admin.providers.find(kind).await? else {
        return Ok(Redirect::to("/settings/add").into_response());
    };
    let settings = admin.settings.load().await?;
    let used = settings.used_models(kind).map(str::to_owned).collect();
    let mut models = admin.providers.models(kind).await?;
    models.retain(|model| model.is_listed || model.is_on);
    let dialog = Dialog::Models {
        kind,
        models,
        used,
        promise,
    };
    admin.dialog(dialog).await
}

pub(super) async fn choose_models(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = fields.into_iter().filter(|(name, _)| name == "model");
    let chosen: Vec<_> = fields.map(|(_, model)| model).collect();
    let settings = admin.settings.load().await?;
    let used: Vec<_> = settings.used_models(kind).collect();
    admin.providers.choose_models(kind, &chosen, &used).await?;
    let next = format!("/settings/add/{}/limits", kind.id());
    Ok(Redirect::to(&next).into_response())
}

pub(super) async fn show_limits(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    admin.limits_dialog(kind, None).await
}

pub(super) async fn finish(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<LimitsForm>,
) -> Result<Response, PageError> {
    let Some(limits) = form.read() else {
        let page = admin.limits_dialog(kind, Some(Refusal::Amount)).await?;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response());
    };
    admin.set_limits(kind, limits).await?;
    Ok(done(Section::Providers.page(), Done::Added))
}

pub(super) async fn ask_remove(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let Some(provider) = admin.providers.find(kind).await? else {
        return Ok(Redirect::to(Section::Providers.page()).into_response());
    };
    if provider.source == KeySource::Env {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    }
    let is_in_env = admin.providers.is_in_env(kind);
    let used = if is_in_env {
        Vec::new()
    } else {
        admin.settings.load().await?.users_of(kind, None)
    };
    let dialog = Dialog::Remove {
        kind,
        used,
        is_in_env,
    };
    admin.dialog(dialog).await
}

pub(super) async fn remove(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let used = admin.settings.load().await?.users_of(kind, None);
    if !used.is_empty() && !admin.providers.is_in_env(kind) {
        return ask_remove(State(admin), Kind(kind)).await;
    }
    admin.providers.remove(kind).await?;
    tracing::info!(provider = %kind, "provider removed");
    Ok(done(Section::Providers.page(), Done::Removed))
}

/// What to tell someone about an answer. An account without credit still has a working key, and the
/// page shows that by itself.
fn refusal_of(kind: GatewayKind, answer: Result<(), LlmError>) -> Option<Refusal> {
    let error = answer.err()?;
    match error.problem() {
        CallProblem::OutOfCredit => None,
        CallProblem::KeyRefused => Some(Refusal::KeyRefused(kind)),
        _ => {
            tracing::warn!(provider = %kind, %error, "could not test a provider");
            Some(Refusal::NoAnswer(kind))
        }
    }
}

impl Admin {
    /// Tests a key and saves it only when the provider takes it. The outer error is about the
    /// database.
    pub(super) async fn connect(
        &self,
        kind: GatewayKind,
        form: &KeyForm,
    ) -> Result<Result<(), Refusal>, PageError> {
        let key = form.key.expose_secret().trim();
        let key = (!key.is_empty()).then(|| SecretString::from(key));
        let address = if kind == GatewayKind::OwnServer {
            match own_address(&form.address) {
                Ok(address) => Some(address),
                Err(error) => return Ok(Err(Refusal::BadAddress(error))),
            }
        } else {
            None
        };
        if key.is_none() && address.is_none() {
            return Ok(Err(Refusal::NoKey));
        }
        if key.is_some() && !self.providers.can_save_keys() {
            return Ok(Err(Refusal::NoSecret));
        }
        let connection = self.providers.connection(kind, key, address);
        let answer = self.providers.try_key(&connection).await;
        let problem = answer.as_ref().err().map(LlmError::problem);
        if let Some(refusal) = refusal_of(kind, answer) {
            return Ok(Err(refusal));
        }
        self.providers.save(&connection).await?;
        self.providers.note_key(kind, problem).await?;
        if let Err(error) = self.providers.update_models(&connection).await? {
            // The key works, and the list can be fetched again on the page of the provider.
            tracing::warn!(provider = %kind, %error, "could not get the list of models");
        }
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, "key saved");
        Ok(Ok(()))
    }

    async fn connection(&self, kind: GatewayKind) -> Result<Option<Connection>, PageError> {
        let provider = self.providers.find(kind).await?;
        Ok(provider.and_then(|provider| provider.connection))
    }

    async fn set_limits(&self, kind: GatewayKind, limits: ProviderLimits) -> Result<(), PageError> {
        self.providers.set_limits(kind, limits).await?;
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, ?limits, "provider limits changed");
        Ok(())
    }

    async fn refuse_in_list(
        &self,
        open: Vec<GatewayKind>,
        refusal: Refusal,
    ) -> Result<Response, PageError> {
        let extra = Extra {
            section: Section::Providers,
            open,
            refusal: Some(refusal),
            ..Extra::default()
        };
        Ok(refused(self.settings_page(extra).await?))
    }

    async fn dialog(&self, dialog: Dialog) -> Result<Response, PageError> {
        let extra = Extra {
            section: Section::Providers,
            dialog: Some(dialog),
            ..Extra::default()
        };
        self.settings_page(extra).await
    }

    async fn key_dialog(
        &self,
        kind: GatewayKind,
        address: String,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let can_save_keys = self.providers.can_save_keys();
        let dialog = Dialog::Key {
            kind,
            address,
            can_save_keys,
            refusal,
        };
        self.dialog(dialog).await
    }

    async fn limits_dialog(
        &self,
        kind: GatewayKind,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let Some(Provider { limits, .. }) = self.providers.find(kind).await? else {
            return Ok(Redirect::to("/settings/add").into_response());
        };
        let dialog = Dialog::Limits {
            kind,
            limits,
            refusal,
        };
        self.dialog(dialog).await
    }

    async fn refuse_plainly(
        &self,
        kind: GatewayKind,
        refusal: Refusal,
    ) -> Result<Response, PageError> {
        let (query, filter) = (ProviderQuery::default(), ModelFilter::default());
        self.refuse_provider(kind, query, filter, refusal).await
    }

    async fn refuse_provider(
        &self,
        kind: GatewayKind,
        query: ProviderQuery,
        filter: ModelFilter,
        refusal: Refusal,
    ) -> Result<Response, PageError> {
        let page = self
            .provider_page(kind, query, filter, Some(refusal))
            .await?;
        if page.status().is_redirection() {
            return Ok(page);
        }
        Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
    }

    async fn provider_page(
        &self,
        kind: GatewayKind,
        query: ProviderQuery,
        filter: ModelFilter,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let Some(provider) = self.providers.find(kind).await? else {
            return Ok(Redirect::to(Section::Providers.page()).into_response());
        };
        let settings = self.settings.load().await?;
        let spent = self.spending.by_provider().await?;
        Page {
            nav: Nav::Settings,
            is_live: settings.mode == Mode::Live,
            refresh_seconds: None,
            content: ProviderPage {
                settings,
                spent: spent.get(&kind).copied().unwrap_or_default(),
                models: self.providers.models(kind).await?,
                provider,
                filter,
                edits_key: query.edit.is_some(),
                priced: query.price,
                can_save_keys: self.providers.can_save_keys(),
                done: query.done,
                refusal,
            },
        }
        .respond()
    }
}

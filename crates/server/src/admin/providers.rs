//! The page of one provider, and the steps to add or remove one.

use axum::extract::{Form, FromRequestParts, Path, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use knightsaber_llm::{CallProblem, Connection, GatewayKind, LlmError, Price, own_address};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use super::agent_setup::{Fields, refused};
use super::leaving::Origin;
use super::notice::{Done, Refusal};
use super::pages::add_provider::{self as add, Dialog};
use super::pages::provider::{HIGHEST_MONTH_USD, ModelFilter, ProviderPage};
use super::pages::settings::providers_page;
use super::pages::{Nav, Page};
use super::settings::{Extra, Section, dollars, done, open_in};
use super::{Admin, PageError};
use crate::providers::{KeySource, Promise, Provider, ProviderLimits, Switched};
use crate::replace::{How, Leaving};
use crate::settings::{Limits, Settings};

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

pub(super) fn page_of(kind: GatewayKind) -> String {
    format!("/settings/{}", kind.id())
}

pub(super) fn filtered_page_of(kind: GatewayKind, filter: &ModelFilter) -> String {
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
    admin.provider_page(kind, query, filter, None, None).await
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

/// The page to come back to, and for a model which one.
#[derive(Deserialize)]
pub(super) struct AskQuery {
    #[serde(default)]
    off: String,
    #[serde(default)]
    back: String,
}

pub(super) async fn ask_switch_off(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Query(query): Query<AskQuery>,
) -> Result<Response, PageError> {
    let leaving = Leaving::new(kind, How::SwitchedOff);
    let origin = Origin::read(kind, &query.back);
    admin.show_question(&leaving, origin).await
}

pub(super) async fn switch(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = Fields(fields);
    let origin = Origin::read(kind, &fields.one("back"));
    match fields.one("switch").as_str() {
        "on" => {}
        "off" => {
            let leaving = Leaving::new(kind, How::SwitchedOff);
            return admin.leave(&leaving, origin, &fields).await;
        }
        _ => return Ok(StatusCode::BAD_REQUEST.into_response()),
    }
    let providers = &admin.providers;
    providers.switch(providers.pool(), kind, true).await?;
    admin.queue.resume_over_limit().await?;
    tracing::info!(provider = %kind, "provider switched on");
    Ok(done(&origin.page(kind), Done::Saved))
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

pub(super) async fn ask_model_off(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Query(query): Query<AskQuery>,
) -> Result<Response, PageError> {
    let leaving = Leaving::new(kind, How::Model(query.off));
    let origin = Origin::read(kind, &query.back);
    admin.show_question(&leaving, origin).await
}

/// The form has the name of the model under what should happen to it.
pub(super) async fn switch_model(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = Fields(fields);
    let back = fields.one("back");
    let origin = if back.is_empty() {
        let shown = |name| Some(fields.one(name)).filter(|value| !value.is_empty());
        Origin::Provider(ModelFilter {
            q: fields.one("q"),
            only: shown("only"),
            think: shown("think"),
        })
    } else {
        Origin::read(kind, &back)
    };
    let (on, off) = (fields.one("on"), fields.one("off"));
    let model = match (on.is_empty(), off.is_empty()) {
        (false, true) => on,
        (true, false) => {
            let leaving = Leaving::new(kind, How::Model(off));
            return admin.leave(&leaving, origin, &fields).await;
        }
        _ => return Ok(StatusCode::BAD_REQUEST.into_response()),
    };
    // Prompts may be given this model, so nothing is switched when that cannot be saved.
    admin.settings.load_to_change().await?;
    let providers = &admin.providers;
    let database = providers.pool();
    match providers.switch_model(database, kind, &model, true).await? {
        Switched::Done => {
            admin.start_with(kind).await?;
            admin.queue.resume_over_limit().await?;
            tracing::info!(provider = %kind, model, "model switched on");
            Ok(done(&origin.page(kind), Done::Saved))
        }
        Switched::NoPrice => {
            let filter = match origin {
                Origin::Provider(filter) => filter,
                Origin::List(_) => ModelFilter::default(),
            };
            let query = ProviderQuery::default();
            let refusal = Refusal::NoPrice;
            admin.refuse_provider(kind, query, filter, refusal).await
        }
        Switched::Unknown => Ok(Redirect::to(&origin.page(kind)).into_response()),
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
    let dialog = Dialog::Choose(add::Choose { offered, q });
    admin.dialog(dialog).await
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
    let dialog = Dialog::Models(add::Models {
        kind,
        models,
        used,
        promise,
        is_first: admin.is_first(kind).await? && admin.has_no_models().await?,
    });
    admin.dialog(dialog).await
}

pub(super) async fn choose_models(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let fields = fields.into_iter().filter(|(name, _)| name == "model");
    let chosen: Vec<_> = fields.map(|(_, model)| model).collect();
    let settings = admin.settings.load_to_change().await?;
    let used: Vec<_> = settings.used_models(kind).collect();
    admin.providers.choose_models(kind, &chosen, &used).await?;
    admin.start_with(kind).await?;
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
    Query(query): Query<AskQuery>,
) -> Result<Response, PageError> {
    let provider = admin.providers.find(kind).await?;
    if provider.is_some_and(|provider| provider.source == KeySource::Env) {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    }
    let leaving = Leaving::new(kind, How::Removed);
    let origin = Origin::read(kind, &query.back);
    admin.show_question(&leaving, origin).await
}

pub(super) async fn remove(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let leaving = Leaving::new(kind, How::Removed);
    let fields = Fields(fields);
    let origin = Origin::read(kind, &fields.one("back"));
    admin.leave(&leaving, origin, &fields).await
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
        self.providers.note_key(&connection, problem).await?;
        if let Err(error) = self.providers.update_models(&connection).await? {
            // The key works, and the list can be fetched again on the page of the provider.
            tracing::warn!(provider = %kind, %error, "could not get the list of models");
        }
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, "key saved");
        Ok(Ok(()))
    }

    /// Whether no other provider can answer.
    async fn is_first(&self, kind: GatewayKind) -> Result<bool, PageError> {
        let providers = self.providers.list().await?;
        let mut others = providers.iter().filter(|provider| provider.kind != kind);
        Ok(!others.any(Provider::is_usable))
    }

    /// Gives the first provider all prompts that have no working model yet.
    async fn start_with(&self, kind: GatewayKind) -> Result<(), PageError> {
        if self.is_first(kind).await? {
            self.take_models(kind).await?;
        }
        Ok(())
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
        let dialog = Dialog::Key(add::Key {
            kind,
            address,
            can_save_keys,
            refusal,
        });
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
        let dialog = Dialog::Limits(add::LimitsForm {
            kind,
            limits,
            refusal,
        });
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
            .provider_page(kind, query, filter, Some(refusal), None)
            .await?;
        if page.status().is_redirection() {
            return Ok(page);
        }
        Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
    }

    pub(super) async fn provider_page(
        &self,
        kind: GatewayKind,
        query: ProviderQuery,
        filter: ModelFilter,
        refusal: Option<Refusal>,
        dialog: Option<Dialog>,
    ) -> Result<Response, PageError> {
        let Some(provider) = self.providers.find(kind).await? else {
            return Ok(Redirect::to(Section::Providers.page()).into_response());
        };
        let settings = self.settings.load().await?;
        let spent = self.spending.by_provider().await?;
        Page {
            nav: Nav::Settings,
            refresh_seconds: None,
            starts: self.starts(&settings).await?,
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
                dialog,
            },
        }
        .respond()
    }
}

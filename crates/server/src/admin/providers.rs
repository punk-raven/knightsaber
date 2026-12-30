//! The page of one provider, and the steps to add or remove one.

use std::borrow::Cow;

use axum::extract::{Form, FromRequestParts, Path, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use knightsaber_llm::{
    CallProblem, Connection, GatewayKind, KeyHeader, OwnServer, Price, own_address,
};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use super::agent_setup::{Fields, refused};
use super::leaving::Origin;
use super::notice::{Done, Refusal};
use super::pages::add_provider::{self as add, Dialog, ServerFields};
use super::pages::provider::{Edit, HIGHEST_MONTH_USD, ModelFilter, ProviderPage};
use super::pages::settings::providers_page;
use super::pages::{Nav, Page};
use super::settings::{Extra, Section, dollars, done, open_in};
use super::{Admin, PageError};
use crate::providers::{
    KeySource, KnownServer, Promise, Provider, ProviderLimits, Switched, TestFailure, read_models,
    read_name,
};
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

/// What can be connected, by the name that addresses and forms have for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Provider(GatewayKind),
    /// One more own server.
    New(KnownServer),
}

impl Place {
    pub fn from_id(id: &str) -> Option<Self> {
        let new = || KnownServer::from_id(id).map(Self::New);
        GatewayKind::from_id(id).map(Self::Provider).or_else(new)
    }

    pub fn id(self) -> Cow<'static, str> {
        match self {
            Self::Provider(kind) => kind.id(),
            Self::New(server) => server.id().into(),
        }
    }

    pub fn name(self) -> Cow<'static, str> {
        match self {
            Self::Provider(kind) => kind.name(),
            Self::New(server) => server.name().into(),
        }
    }

    pub fn is_own_server(self) -> bool {
        match self {
            Self::Provider(kind) => kind.is_own_server(),
            Self::New(_) => true,
        }
    }

    /// Whether nothing is known about the server that somebody runs there.
    pub fn is_custom(self) -> bool {
        self.is_own_server() && !matches!(self, Self::New(server) if server != KnownServer::Custom)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Place {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let id = Path::<String>::from_request_parts(parts, state).await;
        let place = id.ok().and_then(|Path(id)| Self::from_id(&id));
        place.ok_or(StatusCode::NOT_FOUND)
    }
}

#[derive(Default, Deserialize)]
pub(super) struct ProviderQuery {
    edit: Option<Edit>,
    price: Option<String>,
    done: Option<Done>,
    /// What a refused form of an own server had.
    #[serde(skip)]
    typed: Option<ServerFields>,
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
    /// Ticked when an own server shall not get its old key any more.
    no_key: Option<String>,
    #[serde(default)]
    address: String,
    // What follows only counts for an own server. It stays as it is when a form does not ask for it.
    name: Option<String>,
    header: Option<String>,
    models: Option<String>,
}

impl KeyForm {
    /// What was entered, with what `shown` has where the form did not ask.
    pub fn fields(&self, shown: ServerFields) -> ServerFields {
        ServerFields {
            name: self.name.clone().unwrap_or(shown.name),
            address: self.address.trim().to_owned(),
            header: self.header.clone().unwrap_or(shown.header),
            models: self.models.clone().unwrap_or(shown.models),
        }
    }
}

/// An own server as a form describes it.
struct Server {
    /// Missing when it keeps its name.
    name: Option<String>,
    address: String,
    key_header: Option<KeyHeader>,
    /// Missing when nobody was asked for them.
    models: Option<Vec<String>>,
}

impl Server {
    /// `current` is the one that it replaces, and `providers` are all that are connected.
    fn read(
        form: &KeyForm,
        current: Option<&Provider>,
        providers: &[Provider],
        needs_name: bool,
    ) -> Result<Self, Refusal> {
        let name = match &form.name {
            None if !needs_name => None,
            name => {
                let kind = current.map(|provider| provider.kind);
                let name = read_name(
                    name.as_deref().unwrap_or_default(),
                    &names_beside(kind, providers),
                );
                Some(name.map_err(Refusal::BadName)?)
            }
        };
        let current = current.and_then(|provider| provider.connection.as_ref());
        let key_header = match form.header.as_deref().map(str::trim) {
            None => current.and_then(|connection| connection.key_header.clone()),
            Some("") => None,
            Some(header) => Some(KeyHeader::parse(header).map_err(Refusal::BadHeader)?),
        };
        let models = form.models.as_deref().map(read_models).transpose();
        Ok(Self {
            name,
            address: own_address(&form.address).map_err(Refusal::BadAddress)?,
            key_header,
            models: models.map_err(Refusal::BadModels)?,
        })
    }
}

/// The names of all other connected providers.
fn names_beside(kind: Option<GatewayKind>, providers: &[Provider]) -> Vec<String> {
    let others = providers
        .iter()
        .filter(|provider| Some(provider.kind) != kind);
    others.map(|provider| provider.name.clone()).collect()
}

pub(super) async fn save_key(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<KeyForm>,
) -> Result<Response, PageError> {
    let Some(provider) = admin.providers.find(kind).await? else {
        return Ok(Redirect::to(Section::Providers.page()).into_response());
    };
    match admin.connect(Place::Provider(kind), &form).await? {
        Ok(_) if kind.is_own_server() => Ok(done(&page_of(kind), Done::ServerSaved)),
        Ok(_) => Ok(done(&page_of(kind), Done::KeySaved)),
        Err(refusal) => {
            let shown = admin.server_fields(&provider).await?;
            let query = ProviderQuery {
                edit: Some(Edit::Key),
                typed: Some(form.fields(shown)),
                ..ProviderQuery::default()
            };
            admin
                .refuse_provider(kind, query, ModelFilter::default(), refusal)
                .await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct NameForm {
    #[serde(default)]
    name: String,
}

pub(super) async fn rename(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<NameForm>,
) -> Result<Response, PageError> {
    let providers = admin.providers.list().await?;
    let is_connected = providers.iter().any(|provider| provider.kind == kind);
    if !is_connected || !kind.is_own_server() {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    }
    match read_name(&form.name, &names_beside(Some(kind), &providers)) {
        Ok(name) => {
            admin.providers.rename(kind, &name).await?;
            tracing::info!(provider = %kind, name, "server renamed");
            Ok(done(&page_of(kind), Done::Saved))
        }
        Err(reason) => {
            let query = ProviderQuery {
                edit: Some(Edit::Name),
                ..ProviderQuery::default()
            };
            let refusal = Refusal::BadName(reason);
            let filter = ModelFilter::default();
            admin.refuse_provider(kind, query, filter, refusal).await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ModelsForm {
    #[serde(default)]
    models: String,
}

/// Tests the models that someone has entered, and saves them in place of those from before.
pub(super) async fn save_by_hand(
    State(admin): State<Admin>,
    Kind(kind): Kind,
    Form(form): Form<ModelsForm>,
) -> Result<Response, PageError> {
    let provider = admin.providers.find(kind).await?;
    let provider = provider.filter(|provider| provider.kind.is_own_server());
    let Some(provider) = provider else {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    };
    let Some(connection) = &provider.connection else {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    };
    let refusal = match read_models(&form.models) {
        Err(reason) => Some(Refusal::BadModels(reason)),
        // Without any, there is nothing to ask for.
        Ok(names) if names.is_empty() => {
            admin.providers.save_by_hand(kind, &names).await?;
            None
        }
        Ok(names) => {
            let answer = admin.providers.test(connection, &names).await;
            let refusal = refusal_of(connection, answer);
            if refusal.is_none() {
                admin.providers.save_by_hand(kind, &names).await?;
            }
            refusal
        }
    };
    let Some(refusal) = refusal else {
        // One that was left out may still be on the list of the server.
        admin.update_models(connection).await?;
        tracing::info!(provider = %kind, "models entered by hand");
        return Ok(done(&page_of(kind), Done::ModelsSaved));
    };
    let shown = admin.server_fields(&provider).await?;
    let query = ProviderQuery {
        typed: Some(ServerFields {
            models: form.models,
            ..shown
        }),
        ..ProviderQuery::default()
    };
    let filter = ModelFilter::default();
    admin.refuse_provider(kind, query, filter, refusal).await
}

pub(super) async fn test_key(
    State(admin): State<Admin>,
    Kind(kind): Kind,
) -> Result<Response, PageError> {
    let Some(connection) = admin.connection(kind).await? else {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    };
    let by_hand = admin.providers.by_hand(kind).await?;
    let answer = admin.providers.test(&connection, &by_hand).await;
    admin.note_test(&connection, &answer).await?;
    match refusal_of(&connection, answer) {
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
    let answer = admin.providers.update(&connection).await?;
    match refusal_of(&connection, answer.map_err(TestFailure::Connection)) {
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
    if let Some(provider) = provider.filter(|one| matches!(one.promise, Promise::Denied)) {
        let connection = provider.connection.as_ref();
        let gateway = connection.map_or_else(|| kind.into(), Connection::gateway);
        let refusal = Refusal::KeepsData(gateway);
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
    admin.settings.load_stored().await?;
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
    let matches = |name: &str| name.to_lowercase().contains(&wanted);
    let offered = GatewayKind::ALL.into_iter().filter(|kind| {
        !kind.is_own_server()
            && !connected.iter().any(|provider| provider.kind == *kind)
            && matches(&kind.name())
    });
    // Somebody may look for a word that stands above them.
    let is_own = matches("your own server") || matches("local");
    let servers = KnownServer::ALL.into_iter();
    let dialog = Dialog::Choose(add::Choose {
        offered: offered.collect(),
        servers: servers
            .filter(|server| is_own || matches(server.name()))
            .collect(),
        q,
    });
    admin.dialog(dialog).await
}

pub(super) async fn show_connect(
    State(admin): State<Admin>,
    place: Place,
) -> Result<Response, PageError> {
    if let Place::Provider(kind) = place
        && admin.providers.find(kind).await?.is_some()
    {
        return Ok(Redirect::to(&page_of(kind)).into_response());
    }
    admin.connect_dialog(place, None, None).await
}

pub(super) async fn connect(
    State(admin): State<Admin>,
    place: Place,
    Form(form): Form<KeyForm>,
) -> Result<Response, PageError> {
    match admin.connect(place, &form).await? {
        Ok(kind) => {
            let next = format!("/settings/add/{}/models", kind.id());
            Ok(Redirect::to(&next).into_response())
        }
        Err(refusal) => {
            let page = admin.connect_dialog(place, Some(&form), Some(refusal));
            let page = page.await?;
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
    let settings = admin.settings.load_stored().await?;
    let used: Vec<_> = settings.used_models(kind).collect();
    if kind.is_own_server() {
        for model in &chosen {
            admin.count_as_free(kind, model).await?;
        }
    }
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
        return Ok(refused(
            admin.limits_dialog(kind, Some(Refusal::Amount)).await?,
        ));
    };
    if admin.providers.find(kind).await?.is_none() {
        return Ok(Redirect::to("/settings/add").into_response());
    }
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
fn refusal_of(connection: &Connection, answer: Result<(), TestFailure>) -> Option<Refusal> {
    let gateway = connection.gateway();
    let error = match answer.err()? {
        TestFailure::Connection(error) => error,
        TestFailure::Model { name, error } => {
            let reason = error.map_or_else(
                || "it took too long to answer.".to_owned(),
                |error| error.to_string(),
            );
            return Some(Refusal::ModelFailed {
                model: name,
                reason,
            });
        }
    };
    match error.problem() {
        CallProblem::OutOfCredit => None,
        CallProblem::KeyRefused => Some(Refusal::KeyRefused(gateway)),
        _ if gateway.kind.is_own_server() && error.is_missing_list() => {
            Some(Refusal::NoList(gateway))
        }
        _ => {
            tracing::warn!(provider = %gateway, %error, "could not test a provider");
            Some(Refusal::NoAnswer(gateway))
        }
    }
}

/// What a test says about the key. A model that fails says nothing about it.
fn problem_of(answer: &Result<(), TestFailure>) -> Option<CallProblem> {
    match answer {
        Ok(()) => None,
        Err(TestFailure::Connection(error)) => Some(error.problem()),
        Err(TestFailure::Model { .. }) => Some(CallProblem::ModelUnavailable),
    }
}

/// What the test of a connection has shown.
struct Tried {
    connection: Connection,
    answer: Result<(), TestFailure>,
    server: Option<Server>,
}

impl Admin {
    /// Tests a key and saves it only when the provider takes it. Returns what is connected now. The
    /// outer error is about the database.
    pub(super) async fn connect(
        &self,
        place: Place,
        form: &KeyForm,
    ) -> Result<Result<GatewayKind, Refusal>, PageError> {
        let Tried {
            mut connection,
            answer,
            server,
        } = match self.try_out(place, form).await? {
            Ok(tried) => tried,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let problem = problem_of(&answer);
        if let Some(refusal) = refusal_of(&connection, answer) {
            return Ok(Err(refusal));
        }
        let name = server.as_ref().and_then(|server| server.name.as_deref());
        match (place, name) {
            // Only one that works gets a number.
            (Place::New(_), name) => {
                let name = name.unwrap_or_default();
                connection.kind = self.providers.number_server(name).await?;
            }
            (Place::Provider(kind), Some(name)) => self.providers.rename(kind, name).await?,
            (Place::Provider(_), None) => {}
        }
        let kind = connection.kind;
        self.providers.save(&connection).await?;
        self.providers.note_key(&connection, problem).await?;
        if let Some(models) = server.and_then(|server| server.models) {
            self.providers.save_by_hand(kind, &models).await?;
        }
        self.update_models(&connection).await?;
        self.queue.resume_over_limit().await?;
        tracing::info!(provider = %kind, "key saved");
        Ok(Ok(kind))
    }

    /// Asks a connection that is not saved yet whether it works.
    async fn try_out(
        &self,
        place: Place,
        form: &KeyForm,
    ) -> Result<Result<Tried, Refusal>, PageError> {
        let providers = self.providers.list().await?;
        let (kind, current) = match place {
            Place::Provider(kind) => {
                let mut providers = providers.iter();
                (kind, providers.find(|provider| provider.kind == kind))
            }
            // It stands for the new one until that has a number.
            Place::New(_) => (GatewayKind::OwnServer(OwnServer::FIRST), None),
        };
        let server = if kind.is_own_server() {
            let needs_name = matches!(place, Place::New(_));
            match Server::read(form, current, &providers, needs_name) {
                Ok(server) => Some(server),
                Err(refusal) => return Ok(Err(refusal)),
            }
        } else {
            None
        };
        let key = form.key.expose_secret().trim();
        let mut key = (!key.is_empty()).then(|| SecretString::from(key));
        if key.is_none() && server.is_none() {
            return Ok(Err(Refusal::NoKey));
        }
        if let Some(server) = &server
            && key.is_none()
            && form.no_key.is_none()
        {
            let old = current.and_then(|provider| provider.connection.as_ref());
            // A key never goes to another address than the one that it was entered for.
            let old = old.filter(|connection| connection.base_url == server.address);
            key = old.and_then(|connection| connection.api_key.clone());
        }
        if key.is_some() && !self.providers.can_save_keys() {
            return Ok(Err(Refusal::NoSecret));
        }
        let address = server.as_ref().map(|server| server.address.clone());
        let mut connection = self.providers.connection(kind, key, address);
        let mut by_hand = Vec::new();
        if let Some(server) = &server {
            let own_name = current.and_then(|provider| provider.connection.as_ref()?.name.clone());
            connection.name = server.name.as_deref().map(Into::into).or(own_name);
            connection.key_header.clone_from(&server.key_header);
            by_hand = match (&server.models, place) {
                (Some(models), _) => models.clone(),
                (None, Place::Provider(kind)) => self.providers.by_hand(kind).await?,
                (None, Place::New(_)) => Vec::new(),
            };
        }
        let answer = self.providers.test(&connection, &by_hand).await;
        Ok(Ok(Tried {
            connection,
            answer,
            server,
        }))
    }

    /// Notes what a test has shown about the key.
    async fn note_test(
        &self,
        connection: &Connection,
        answer: &Result<(), TestFailure>,
    ) -> sqlx::Result<()> {
        self.providers
            .note_key(connection, problem_of(answer))
            .await
    }

    /// Gets the list of models of a connection that works. It can be fetched again on the page of the
    /// provider, and an own server may have none.
    async fn update_models(&self, connection: &Connection) -> Result<(), PageError> {
        if let Err(error) = self.providers.update_models(connection).await?
            && !(connection.kind.is_own_server() && error.is_missing_list())
        {
            tracing::warn!(provider = %connection.kind, %error, "could not get the list of models");
        }
        Ok(())
    }

    /// What the forms of an own server show about one that is connected.
    pub(super) async fn server_fields(&self, provider: &Provider) -> sqlx::Result<ServerFields> {
        if !provider.kind.is_own_server() {
            return Ok(ServerFields::default());
        }
        let connection = provider.connection.as_ref();
        let header = connection.and_then(|connection| connection.key_header.as_ref());
        Ok(ServerFields {
            name: provider.name.clone(),
            address: connection.map_or_else(String::new, |one| one.base_url.clone()),
            header: header.map_or_else(String::new, |header| header.as_str().to_owned()),
            models: self.providers.by_hand(provider.kind).await?.join("\n"),
        })
    }

    /// What the form for a place shows before anyone has typed something.
    pub(super) async fn first_fields(&self, place: Place) -> Result<ServerFields, PageError> {
        let providers = self.providers.list().await?;
        Ok(match place {
            Place::New(server) => ServerFields {
                name: server.free_name(&names_beside(None, &providers)),
                address: server.address().to_owned(),
                ..ServerFields::default()
            },
            Place::Provider(kind) => ServerFields {
                name: kind.name().into_owned(),
                ..ServerFields::default()
            },
        })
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

    async fn connect_dialog(
        &self,
        place: Place,
        typed: Option<&KeyForm>,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let can_save_keys = self.providers.can_save_keys();
        let dialog = match place {
            Place::Provider(kind) if !kind.is_own_server() => Dialog::Key(add::Key {
                kind,
                can_save_keys,
                refusal,
            }),
            place => {
                let first = self.first_fields(place).await?;
                let fields = match typed {
                    Some(form) => form.fields(first),
                    None => first,
                };
                Dialog::Server(Box::new(add::Server {
                    place,
                    fields,
                    can_save_keys,
                    refusal,
                }))
            }
        };
        self.dialog(dialog).await
    }

    async fn limits_dialog(
        &self,
        kind: GatewayKind,
        refusal: Option<Refusal>,
    ) -> Result<Response, PageError> {
        let Some(Provider { limits, name, .. }) = self.providers.find(kind).await? else {
            return Ok(Redirect::to("/settings/add").into_response());
        };
        let dialog = Dialog::Limits(add::LimitsForm {
            kind,
            name,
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
        Ok(refused(page))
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
        let fields = match query.typed {
            Some(typed) => typed,
            None => self.server_fields(&provider).await?,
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
                edits: query.edit,
                fields,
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

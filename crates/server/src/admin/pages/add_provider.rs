//! The dialogs above the settings: four steps to add a provider, and the questions before one goes.

use knightsaber_llm::{GatewayGroup, GatewayKind};
use knightsaber_ui::components::{Button, ButtonColor, ButtonVariant};
use knightsaber_ui::parts::{
    AmountStepper, AmountUnit, LetterTile, Overlay, TextArea, TextField, TextKind, TileTone,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::provider::HIGHEST_MONTH_USD;
use super::provider_parts::{KeepsDataTag, PriceText, tile};
use super::replace::Replace;
use super::settings::{Labeled, PageAlert};
use super::{amount, counted, main_button, quiet_link};
use crate::admin::notice::{NO_SECRET, Refusal};
use crate::admin::providers::Place;
use crate::admin::settings::Section;
use crate::providers::{KnownServer, Model, Promise, ProviderLimits};
use crate::settings::Limits;

const STEPS: [&str; 4] = ["Provider", "Key", "Models", "Limits"];
pub(super) const TITLE: &str = "dialog-title";

pub(in crate::admin) enum Dialog {
    Choose(Choose),
    Key(Key),
    Server(Box<Server>),
    Models(Models),
    Limits(LimitsForm),
    Remove(Remove),
    /// Before something goes that prompts use.
    Replace(Box<Replace>),
}

impl<L: DataLoader> WebRenderSync<L> for Dialog {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_danger = match &self {
            Self::Remove(_) => true,
            Self::Replace(replace) => replace.is_danger(),
            _ => false,
        };
        Overlay {
            labelled_by: TITLE,
            is_danger,
            children: Content(self),
        }
        .render(cx)
    }
}

struct Content(Dialog);

impl<L: DataLoader> WebRenderSync<L> for Content {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self.0 {
            Dialog::Choose(choose) => choose.render(cx),
            Dialog::Key(key) => key.render(cx),
            Dialog::Server(server) => server.render(cx),
            Dialog::Models(models) => models.render(cx),
            Dialog::Limits(limits) => limits.render(cx),
            Dialog::Remove(remove) => remove.render(cx),
            Dialog::Replace(replace) => replace.as_ref().render(cx),
        }
    }
}

struct Header<T> {
    title: T,
    /// Counts from zero.
    step: usize,
}

impl<L: DataLoader, T: WebRenderSync<L>> WebRenderSync<L> for Header<T> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let label = format!("Step {} of {}", self.step + 1, STEPS.len());
        html_sync! {
            <header class="pb-dialog-head">
                <h2 id={TITLE}>{self.title}</h2>
                <ol class="pb-steps" aria-label={label}>
                    {for (index, name) in STEPS.into_iter().enumerate() {
                        let state = match index.cmp(&self.step) {
                            std::cmp::Ordering::Less => "past",
                            std::cmp::Ordering::Equal => "now",
                            std::cmp::Ordering::Greater => "next",
                        };
                        let current = (index == self.step).then_some("step");
                        html_sync! {
                            <li data-state={state} aria-current={current}>{name}</li>
                        }.render(cx)?;
                    }}
                </ol>
            </header>
        }
        .render(cx)
    }
}

pub(super) struct ErrorText<'a>(pub Option<&'a Refusal>);

impl<L: DataLoader> WebRenderSync<L> for ErrorText<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Some(refusal) = self.0 else {
            return Ok(());
        };
        let text = refusal.to_string();
        html_sync! { <p class="pb-form-error" role="alert">{text}</p> }.render(cx)
    }
}

pub(super) fn danger_button<C: Default>(text: C) -> Button<C> {
    Button {
        color: Some(ButtonColor::Destructive),
        variant: Some(ButtonVariant::Solid),
        ..main_button(text)
    }
}

/// Goes back to where a question was asked.
pub(super) struct Cancel<'a> {
    pub back: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Cancel<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div data-close data-inplace>{quiet_link(self.back, "Cancel")}</div>
        }
        .render(cx)
    }
}

pub(in crate::admin) struct Choose {
    /// Those that are not connected yet and match what was typed.
    pub offered: Vec<GatewayKind>,
    /// Those that match what was typed. There can be any number of each.
    pub servers: Vec<KnownServer>,
    pub q: String,
}

impl<L: DataLoader> WebRenderSync<L> for Choose {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let group = |group, title| {
            let kinds = self.offered.iter().copied();
            Group {
                title,
                places: kinds
                    .filter(|kind| kind.group() == group)
                    .map(Place::Provider)
                    .collect(),
            }
        };
        let servers = self.servers.iter().copied().map(Place::New).collect();
        html_sync! {
            {Header { title: "Add a provider", step: 0 }}
            <div class="pb-dialog-body">
                <form method="get" action="/settings/add" data-filter="provider-list" role="search">
                    {TextField {
                        kind: TextKind::Code,
                        id: Some("q"),
                        name: Some("q"),
                        value: Some(&self.q),
                        placeholder: Some("Search providers"),
                        autofocus: true,
                        aria_label: Some("Search providers"),
                        ..TextField::default()
                    }}
                </form>
                <div class="pb-section" id="provider-list">
                    {group(GatewayGroup::Maker, "Direct from the maker")}
                    {Group { title: OWN_SERVERS, places: servers }}
                    {group(GatewayGroup::Platform, "Many models in one place")}
                    {(self.offered.is_empty() && self.servers.is_empty()).then(|| html_sync! {
                        <p class="pb-lead">"No provider matches."</p>
                    })}
                </div>
            </div>
            <footer class="pb-dialog-foot">
                <span class="pb-space"></span>
                <span data-close>{quiet_link(Section::Providers.page(), "Cancel")}</span>
            </footer>
        }
        .render(cx)
    }
}

/// The title above the known servers.
pub(super) const OWN_SERVERS: &str = "On your own computer or server";

struct Group {
    title: &'static str,
    places: Vec<Place>,
}

impl<L: DataLoader> WebRenderSync<L> for Group {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.places.is_empty() {
            return Ok(());
        }
        html_sync! {
            <h3 class="pb-small-title">{self.title}</h3>
            <div class="pb-choices">
                {for place in self.places {
                    let href = format!("/settings/add/{}", place.id());
                    html_sync! {
                        <a href={href}>
                            {place.tile(TileTone::Off)}
                            <span>
                                {place.name().as_ref()}
                                {(place == Place::New(KnownServer::Custom)).then(|| html_sync! {
                                    <small>"Any other server or cloud"</small>
                                })}
                            </span>
                        </a>
                    }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

impl Place {
    pub(super) fn tile(self, tone: TileTone) -> LetterTile<'static> {
        match self {
            Self::Provider(kind) => tile(kind, tone),
            Self::New(server) => LetterTile {
                letters: server.initials(),
                tone,
            },
        }
    }
}

/// What someone has entered about an own server, except its key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::admin) struct ServerFields {
    pub name: String,
    pub address: String,
    /// Carries the key. Empty for the usual one.
    pub header: String,
    /// One name in each line.
    pub models: String,
}

pub(super) const ADDRESS_HINT: &str = "A local address is allowed. knightsaber sends code there. If \
    knightsaber runs in Docker, localhost is its container. Use host.docker.internal for this \
    computer.";
pub(super) const HEADER_HINT: &str = "Leave it empty for the usual Authorization: Bearer. In a named \
    header, such as api-key for Azure, the key stands alone.";
pub(super) const MODELS_HINT: &str = "Only for a server without a list of models. One name in each \
    line. To test it, each model is asked one short question.";

/// How a header is entered.
pub(super) fn header_field(value: &str) -> TextField<'_> {
    TextField {
        kind: TextKind::Code,
        id: Some("header"),
        name: Some("header"),
        value: Some(value),
        placeholder: Some("Authorization"),
        ..TextField::default()
    }
}

/// How the names of models are entered.
pub(super) fn models_area(value: &str) -> TextArea<'_> {
    TextArea {
        id: Some("models"),
        name: Some("models"),
        value,
        placeholder: Some("my-model"),
        required: false,
        invalid: false,
        described_by: None,
    }
}

/// Connects a provider with its key.
pub(in crate::admin) struct Key {
    pub kind: GatewayKind,
    pub can_save_keys: bool,
    pub refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for Key {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let kind = self.kind;
        let title = format!("Connect {kind}");
        let action = format!("/settings/add/{}", kind.id());
        html_sync! {
            {Header {
                title: html_sync! {
                    {tile(kind, TileTone::Off)}
                    {title}
                },
                step: 1,
            }}
            <form class="pb-dialog-form" method="post" action={action} data-inplace>
                <div class="pb-dialog-body">
                    {ErrorText(self.refusal.as_ref())}
                    {(!self.can_save_keys).then_some(PageAlert { text: NO_SECRET, is_error: false })}
                    {if self.can_save_keys {
                        Labeled {
                            id: "key",
                            label: "API key",
                            control: TextField {
                                kind: TextKind::Secret,
                                id: Some("key"),
                                name: Some("key"),
                                placeholder: Some("Paste the key"),
                                required: true,
                                autofocus: true,
                                ..TextField::default()
                            },
                        }.render(cx)?;
                    }}
                    {kind.warning().map(|text| PageAlert { text, is_error: false })}
                    {self.can_save_keys.then_some(StoredEncrypted)}
                </div>
                <footer class="pb-dialog-foot">
                    <span data-close>{quiet_link("/settings/add", "Back")}</span>
                    <span class="pb-space"></span>
                    {self.can_save_keys.then(|| main_button("Test key"))}
                </footer>
            </form>
        }
        .render(cx)
    }
}

struct StoredEncrypted;

impl<L: DataLoader> WebRenderSync<L> for StoredEncrypted {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { <p class="pb-lead">"Stored encrypted and never shown again."</p> }.render(cx)
    }
}

/// After a refusal, because a key is never sent back to the page.
pub(super) const KEY_AGAIN: &str =
    "If it needs a key, enter it again. It is never sent back to this page.";

/// Connects a server of the operator.
pub(in crate::admin) struct Server {
    pub place: Place,
    pub fields: ServerFields,
    pub can_save_keys: bool,
    pub refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for Server {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let fields = &self.fields;
        let title = match self.place {
            Place::New(KnownServer::Custom) | Place::Provider(_) => {
                "Connect your server".to_owned()
            }
            Place::New(server) => format!("Connect {}", server.name()),
        };
        let action = format!("/settings/add/{}", self.place.id());
        let is_custom = self.place.is_custom();
        let asks_models = is_custom || matches!(self.refusal, Some(Refusal::NoList(_)));
        html_sync! {
            {Header {
                title: html_sync! {
                    {self.place.tile(TileTone::Off)}
                    {title}
                },
                step: 1,
            }}
            <form class="pb-dialog-form" method="post" action={action} data-inplace>
                <div class="pb-dialog-body">
                    {ErrorText(self.refusal.as_ref())}
                    {(!self.can_save_keys).then_some(PageAlert { text: NO_SECRET, is_error: false })}
                    {Labeled {
                        id: "name",
                        label: "Name",
                        control: TextField {
                            id: Some("name"),
                            name: Some("name"),
                            value: Some(&fields.name),
                            required: true,
                            ..TextField::default()
                        },
                    }}
                    {Labeled {
                        id: "address",
                        label: "Address",
                        control: TextField {
                            kind: TextKind::Code,
                            id: Some("address"),
                            name: Some("address"),
                            value: Some(&fields.address),
                            placeholder: Some("http://my-server:8000/v1"),
                            required: true,
                            autofocus: true,
                            ..TextField::default()
                        },
                    }}
                    <p class="pb-lead">{ADDRESS_HINT}</p>
                    {if self.can_save_keys {
                        Labeled {
                            id: "key",
                            label: "API key, if it needs one",
                            control: TextField {
                                kind: TextKind::Secret,
                                id: Some("key"),
                                name: Some("key"),
                                placeholder: Some("Paste the key"),
                                ..TextField::default()
                            },
                        }.render(cx)?;
                    }}
                    {match (self.can_save_keys, &self.refusal) {
                        (false, _) => {}
                        (true, None) => StoredEncrypted.render(cx)?,
                        (true, Some(_)) => {
                            html_sync! { <p class="pb-lead">{KEY_AGAIN}</p> }.render(cx)?;
                        }
                    }}
                    {(is_custom && self.can_save_keys).then(|| html_sync! {
                        {Labeled {
                            id: "header",
                            label: "Header for the key",
                            control: header_field(&fields.header),
                        }}
                        <p class="pb-lead">{HEADER_HINT}</p>
                    })}
                    {asks_models.then(|| html_sync! {
                        {Labeled {
                            id: "models",
                            label: "Models, if it does not list them",
                            control: models_area(&fields.models),
                        }}
                        <p class="pb-lead">{MODELS_HINT}</p>
                    })}
                </div>
                <footer class="pb-dialog-foot">
                    <span data-close>{quiet_link("/settings/add", "Back")}</span>
                    <span class="pb-space"></span>
                    {main_button("Test server")}
                </footer>
            </form>
        }
        .render(cx)
    }
}

pub(in crate::admin) struct Models {
    pub kind: GatewayKind,
    pub models: Vec<Model>,
    /// The ids of those that the steps already use, which stay on.
    pub used: Vec<String>,
    /// Marks those that cannot be called while zero data retention is on.
    pub promise: Promise,
    /// Whether all prompts still wait for a model and get theirs from here.
    pub is_first: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Models {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("/settings/add/{}/models", self.kind.id());
        let count = self.models.len();
        let accepted = if self.kind.is_own_server() {
            "Server answered."
        } else {
            "Key accepted."
        };
        let is_chosen = |model: &Model| model.is_on || self.used.contains(&model.id);
        let chosen = self.models.iter().filter(|model| is_chosen(model)).count();
        html_sync! {
            {Header { title: "Choose models", step: 2 }}
            <form class="pb-dialog-form" method="post" action={action} data-inplace>
                <div class="pb-dialog-body">
                    <p class="pb-key-state" data-tone="good">
                        {accepted} " " {counted(count, "model", "models")} " found."
                    </p>
                    {(count > 12).then(|| TextField {
                        kind: TextKind::Code,
                        id: Some("pick-filter"),
                        placeholder: Some("Search models"),
                        aria_label: Some("Search models"),
                        ..TextField::default()
                    })}
                    <div class="pb-picks">
                        {for model in &self.models {
                            Pick {
                                model,
                                is_chosen: is_chosen(model),
                                is_used: self.used.contains(&model.id),
                                can_be_free: self.kind.is_own_server(),
                                keeps_data: self.promise.leaves_out(&model.id),
                            }.render(cx)?;
                        }}
                    </div>
                    {self.is_first.then(|| html_sync! {
                        <p class="pb-lead">
                            "All prompts will use the models you tick. If you tick none, \
                             knightsaber picks them for you."
                        </p>
                    })}
                    <p class="pb-lead">
                        "Prices in and out, for 1 million tokens. You can change this later."
                    </p>
                </div>
                <footer class="pb-dialog-foot">
                    <span class="pb-space" id="chosen-count" aria-live="polite">{chosen} " chosen"</span>
                    {main_button("Next")}
                </footer>
            </form>
        }
        .render(cx)
    }
}

struct Pick<'a> {
    model: &'a Model,
    is_chosen: bool,
    is_used: bool,
    /// Whether it can be used without a price.
    can_be_free: bool,
    keeps_data: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Pick<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let model = self.model;
        let rates = model.price().map(|price| price.rates);
        // One that a step uses stays on whatever is ticked here.
        let is_off = rates.is_none() && !self.can_be_free;
        let is_fixed = self.is_used || is_off;
        let note = match (self.is_used, rates) {
            (true, _) => "Used by your settings",
            (false, None) if self.can_be_free => "Counts as free until you set a price",
            (false, None) => "Set a price later to use it",
            (false, Some(_)) => &model.id,
        };
        html_sync! {
            <label data-off={is_off.then_some("true")}>
                <input
                    type="checkbox"
                    name="model"
                    value={model.id.as_str()}
                    checked={self.is_chosen}
                    disabled={is_fixed}
                />
                <span>
                    {model.name.as_str()}
                    {self.keeps_data.then_some(KeepsDataTag)}
                    <small>{note}</small>
                </span>
                <span class="is-number">{PriceText(rates.map(|rates| rates.input))}</span>
                <span class="is-number">{PriceText(rates.map(|rates| rates.output))}</span>
            </label>
        }
        .render(cx)
    }
}

pub(in crate::admin) struct LimitsForm {
    pub kind: GatewayKind,
    pub name: String,
    pub limits: ProviderLimits,
    pub refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for LimitsForm {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let id = self.kind.id();
        let action = format!("/settings/add/{id}/limits");
        let back = format!("/settings/add/{id}/models");
        let name = within_text(&self.name);
        let add = if self.kind.is_own_server() {
            "Add server".to_owned()
        } else {
            format!("Add {}", self.name)
        };
        let row = |name, label, usd, max| LimitRow {
            name,
            label,
            usd,
            max,
        };
        html_sync! {
            {Header { title: "Set spending limits", step: 3 }}
            <form class="pb-dialog-form" method="post" action={action} data-inplace>
                <div class="pb-dialog-body">
                    {ErrorText(self.refusal.as_ref())}
                    {row("day", "Per day, in US dollars", self.limits.day_usd, Limits::HIGHEST_USD)}
                    {row("month", "Per month, in US dollars", self.limits.month_usd, HIGHEST_MONTH_USD)}
                    <p class="pb-lead">"knightsaber stops using " {name} " when a limit is reached."</p>
                </div>
                <footer class="pb-dialog-foot">
                    {quiet_link(&back, "Back")}
                    <span class="pb-space"></span>
                    {main_button(add)}
                </footer>
            </form>
        }
        .render(cx)
    }
}

struct LimitRow {
    name: &'static str,
    label: &'static str,
    usd: f64,
    max: f64,
}

impl<L: DataLoader> WebRenderSync<L> for LimitRow {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-limit-row">
                <label for={self.name}>{self.label}</label>
                {AmountStepper {
                    id: self.name,
                    name: self.name,
                    label: self.label,
                    value: &amount(self.usd),
                    unit: AmountUnit::Dollars,
                    min: Limits::LOWEST_USD,
                    max: self.max,
                    autofocus: self.name == "day",
                }}
            </div>
        }
        .render(cx)
    }
}

/// The name as it stands inside a sentence.
pub(super) fn within_text(name: &str) -> &str {
    match name {
        // What a server is called before anyone gives it a name.
        "Your own server" => "your own server",
        name => name,
    }
}

pub(in crate::admin) struct Remove {
    pub kind: GatewayKind,
    pub name: String,
    /// Whether the key in the environment takes over.
    pub is_in_env: bool,
    /// The page to come back to.
    pub back: String,
}

impl<L: DataLoader> WebRenderSync<L> for Remove {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let name = within_text(&self.name);
        let action = format!("/settings/{}/remove", self.kind.id());
        let text = if self.is_in_env {
            format!(
                "knightsaber deletes the saved key and uses the key for {name} from .env again."
            )
        } else {
            format!(
                "knightsaber deletes the key and stops using {name}. Past reviews and logs stay."
            )
        };
        html_sync! {
            <header class="pb-dialog-head">
                <h2 id={TITLE}>"Remove " {name} "?"</h2>
            </header>
            <div class="pb-dialog-body"><p class="pb-lead">{text}</p></div>
            <form class="pb-dialog-foot" method="post" action={action} data-inplace>
                <span class="pb-space"></span>
                {Cancel { back: &self.back }}
                {danger_button("Remove")}
                <input type="hidden" name="back" value={self.back.as_str()} />
            </form>
        }
        .render(cx)
    }
}

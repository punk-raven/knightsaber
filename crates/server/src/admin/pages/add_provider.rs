//! The dialogs above the settings: four steps to add a provider, and the questions before one goes.

use knightsaber_llm::{GatewayGroup, GatewayKind};
use knightsaber_ui::components::{Button, ButtonColor, ButtonType, ButtonVariant};
use knightsaber_ui::parts::{
    AmountStepper, AmountUnit, ButtonLink, Overlay, TextField, TextKind, TileTone,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::provider::HIGHEST_MONTH_USD;
use super::provider_parts::{KeepsDataTag, PriceText, tile};
use super::replace::Replace;
use super::settings::{Labeled, PageAlert};
use super::{amount, counted};
use crate::admin::notice::{NO_SECRET, Refusal};
use crate::admin::settings::Section;
use crate::providers::{Model, Promise, ProviderLimits};
use crate::settings::Limits;

const STEPS: [&str; 4] = ["Provider", "Key", "Models", "Limits"];
pub(super) const TITLE: &str = "dialog-title";

pub(in crate::admin) enum Dialog {
    Choose {
        /// Those that are not connected yet and match what was typed.
        offered: Vec<GatewayKind>,
        q: String,
    },
    Key {
        kind: GatewayKind,
        address: String,
        can_save_keys: bool,
        refusal: Option<Refusal>,
    },
    Models {
        kind: GatewayKind,
        models: Vec<Model>,
        /// The ids of those that the steps already use, which stay on.
        used: Vec<String>,
        /// Marks those that cannot be called while zero data retention is on.
        promise: Promise,
        /// Whether all prompts still wait for a model and get theirs from here.
        is_first: bool,
    },
    Limits {
        kind: GatewayKind,
        limits: ProviderLimits,
        refusal: Option<Refusal>,
    },
    Remove {
        kind: GatewayKind,
        /// Whether the key in the environment takes over.
        is_in_env: bool,
        /// The page to come back to.
        back: String,
    },
    /// Before something goes that prompts use.
    Replace(Box<Replace>),
}

impl<L: DataLoader> WebRenderSync<L> for Dialog {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_danger = match &self {
            Self::Remove { .. } => true,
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
            Dialog::Choose { offered, q } => Choose { offered, q }.render(cx),
            Dialog::Key {
                kind,
                address,
                can_save_keys,
                refusal,
            } => Key {
                kind,
                address,
                can_save_keys,
                refusal,
            }
            .render(cx),
            Dialog::Models {
                kind,
                models,
                used,
                promise,
                is_first,
            } => Models {
                kind,
                models,
                used,
                promise,
                is_first,
            }
            .render(cx),
            Dialog::Limits {
                kind,
                limits,
                refusal,
            } => LimitsForm {
                kind,
                limits,
                refusal,
            }
            .render(cx),
            Dialog::Remove {
                kind,
                is_in_env,
                back,
            } => Remove {
                kind,
                is_in_env,
                back,
            }
            .render(cx),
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

pub(super) fn quiet_link<'a>(href: &'a str, text: &'a str) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        href,
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        children: text,
        ..ButtonLink::default()
    }
}

pub(super) fn main_button<C: Default>(text: C) -> Button<C> {
    Button {
        button_type: ButtonType::Submit,
        children: Some(text),
        ..Button::default()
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

struct Choose {
    offered: Vec<GatewayKind>,
    q: String,
}

impl<L: DataLoader> WebRenderSync<L> for Choose {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let group = |group, title| Group {
            title,
            kinds: self
                .offered
                .iter()
                .copied()
                .filter(|kind| kind.group() == group)
                .collect(),
        };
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
                    {group(GatewayGroup::Platform, "Many models in one place")}
                    {self.offered.is_empty().then(|| html_sync! {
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

struct Group {
    title: &'static str,
    kinds: Vec<GatewayKind>,
}

impl<L: DataLoader> WebRenderSync<L> for Group {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.kinds.is_empty() {
            return Ok(());
        }
        html_sync! {
            <h3 class="pb-small-title">{self.title}</h3>
            <div class="pb-choices">
                {for kind in self.kinds {
                    let href = format!("/settings/add/{}", kind.id());
                    html_sync! {
                        <a href={href}>
                            {tile(kind, TileTone::Off)}
                            <span>
                                {kind.name()}
                                {(kind == GatewayKind::OwnServer).then(|| html_sync! {
                                    <small>"Ollama, vLLM and others"</small>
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

struct Key {
    kind: GatewayKind,
    address: String,
    can_save_keys: bool,
    refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for Key {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let kind = self.kind;
        let is_own_server = kind == GatewayKind::OwnServer;
        let title = if is_own_server {
            "Connect your server".to_owned()
        } else {
            format!("Connect {kind}")
        };
        let action = format!("/settings/add/{}", kind.id());
        let can_continue = self.can_save_keys || is_own_server;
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
                    {is_own_server.then(|| html_sync! {
                        {Labeled {
                            id: "address",
                            label: "Address",
                            control: TextField {
                                kind: TextKind::Code,
                                id: Some("address"),
                                name: Some("address"),
                                value: Some(&self.address),
                                placeholder: Some("http://my-server:8000/v1"),
                                required: true,
                                autofocus: true,
                                ..TextField::default()
                            },
                        }}
                        <p class="pb-lead">"A local address is allowed. knightsaber sends code there."</p>
                    })}
                    {if self.can_save_keys {
                        Labeled {
                            id: "key",
                            label: if is_own_server { "API key, if it needs one" } else { "API key" },
                            control: TextField {
                                kind: TextKind::Secret,
                                id: Some("key"),
                                name: Some("key"),
                                placeholder: Some("Paste the key"),
                                required: !is_own_server,
                                autofocus: !is_own_server,
                                ..TextField::default()
                            },
                        }.render(cx)?;
                    }}
                    {kind.warning().map(|text| PageAlert { text, is_error: false })}
                    {self.can_save_keys.then(|| html_sync! {
                        <p class="pb-lead">"Stored encrypted and never shown again."</p>
                    })}
                </div>
                <footer class="pb-dialog-foot">
                    <span data-close>{quiet_link("/settings/add", "Back")}</span>
                    <span class="pb-space"></span>
                    {can_continue.then(|| main_button(if is_own_server { "Test server" } else { "Test key" }))}
                </footer>
            </form>
        }
        .render(cx)
    }
}

struct Models {
    kind: GatewayKind,
    models: Vec<Model>,
    used: Vec<String>,
    promise: Promise,
    is_first: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Models {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("/settings/add/{}/models", self.kind.id());
        let count = i64::try_from(self.models.len()).unwrap_or(i64::MAX);
        let accepted = if self.kind == GatewayKind::OwnServer {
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
    keeps_data: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Pick<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let model = self.model;
        let rates = model.price().map(|price| price.rates);
        // One that a step uses stays on whatever is ticked here.
        let is_fixed = self.is_used || rates.is_none();
        let note = match (self.is_used, rates) {
            (true, _) => "Used by your settings",
            (false, None) => "Set a price later to use it",
            (false, Some(_)) => &model.id,
        };
        html_sync! {
            <label data-off={rates.is_none().then_some("true")}>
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

struct LimitsForm {
    kind: GatewayKind,
    limits: ProviderLimits,
    refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for LimitsForm {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let id = self.kind.id();
        let action = format!("/settings/add/{id}/limits");
        let back = format!("/settings/add/{id}/models");
        let name = within_text(self.kind);
        let add = match self.kind {
            GatewayKind::OwnServer => "Add server".to_owned(),
            kind => format!("Add {kind}"),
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
pub(super) fn within_text(kind: GatewayKind) -> &'static str {
    match kind {
        GatewayKind::OwnServer => "your own server",
        kind => kind.name(),
    }
}

struct Remove {
    kind: GatewayKind,
    is_in_env: bool,
    back: String,
}

impl<L: DataLoader> WebRenderSync<L> for Remove {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let name = within_text(self.kind);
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

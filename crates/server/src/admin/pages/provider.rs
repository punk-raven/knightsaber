use knightsaber_ui::components::{Button, ButtonSize, Card, TableCell, TableRow};
use knightsaber_ui::parts::{
    ActionButton, AmountStepper, AmountUnit, Checkbox, Column, EmptyState, FramedTable, PhoneLabel,
    SwitchButton, TextField, TextKind,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::add_provider::{
    Dialog, HEADER_HINT, MODELS_HINT, ServerFields, header_field, models_area,
};
use super::columns::Told;
use super::provider_parts::{
    ConfirmData, DataPromise, KeepsDataTag, Meter, PriceText, SaveWithoutScript, State, UsedBy,
    quiet_button, tile, tokens,
};
use super::settings::{Labeled, PageAlert, RefusedTag, SwitchAndRemove};
use super::{age, amount, dollars, main_button, quiet_link};
use crate::admin::notice::{Done, NO_SECRET, Refusal};
use crate::admin::settings::Section;
use crate::providers::{KeySource, Model, Provider};
use crate::settings::{Limits, Settings};
use crate::spending::ProviderSpending;

/// The most that a provider may cost in a month, which is every day of it at the highest limit.
pub(in crate::admin) const HIGHEST_MONTH_USD: f64 = 31.0 * Limits::HIGHEST_USD;

/// Which models are shown. Travels in the address and in the forms of the list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(in crate::admin) struct ModelFilter {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub q: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub think: Option<String>,
}

impl ModelFilter {
    fn shows_only_on(&self) -> bool {
        self.only.as_deref() == Some("on")
    }

    pub fn matches(&self, model: &Model) -> bool {
        let wanted = self.q.trim().to_lowercase();
        let has_text = |text: &str| text.to_lowercase().contains(&wanted);
        (has_text(&model.name) || has_text(&model.id))
            && (model.is_on || !self.shows_only_on())
            && (model.can_think || self.think.is_none())
    }
}

pub(in crate::admin) struct ProviderPage {
    pub settings: Settings,
    pub provider: Provider,
    pub spent: ProviderSpending,
    /// All of them, by name.
    pub models: Vec<Model>,
    pub filter: ModelFilter,
    /// The form that is open above the key.
    pub edits: Option<Edit>,
    /// What the forms of an own server show.
    pub fields: ServerFields,
    /// The model whose price is being entered.
    pub priced: Option<String>,
    pub can_save_keys: bool,
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
    /// Lies above the page.
    pub dialog: Option<Dialog>,
}

impl<L: DataLoader> WebRenderSync<L> for ProviderPage {
    fn render(mut self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let kind = self.provider.kind;
        let base = format!("/settings/{}", kind.id());
        let dialog = self.dialog.take();
        let is_covered = dialog.is_some();
        let told = Told {
            done: self.done,
            refusal: self.refusal.take(),
        };
        html_sync! {
            <div class="pb-stack" inert={is_covered}>
                <a class="pb-back" href={Section::Providers.page()}>"Back to providers"</a>
                <h1 class="pb-title pb-provider-title">
                    {tile(kind, self.provider.tone())}
                    {self.provider.name.as_str()}
                    {self.provider.state()}
                </h1>
            </div>
            <div class="pb-provider-page" inert={is_covered}>
                <div class="pb-section">
                    {KeyCard {
                        provider: &self.provider,
                        base: &base,
                        edits: self.edits,
                        fields: &self.fields,
                        can_save_keys: self.can_save_keys,
                    }}
                    {LimitsCard { provider: &self.provider, base: &base, spent: self.spent }}
                    {self.provider.is_usable().then_some(DataCard { provider: &self.provider })}
                </div>
                {ModelsSection { page: &self, base: &base }}
            </div>
            {dialog}
            {told}
        }
        .render(cx)
    }
}

struct KeyCard<'a> {
    provider: &'a Provider,
    base: &'a str,
    edits: Option<Edit>,
    fields: &'a ServerFields,
    can_save_keys: bool,
}

impl<L: DataLoader> WebRenderSync<L> for KeyCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let provider = self.provider;
        let state = provider.state();
        let is_own_server = provider.kind.is_own_server();
        let shows_form = self.can_save_keys || is_own_server;
        let test = format!("{}/test", self.base);
        let edit = format!("{}?edit=key", self.base);
        let key_end = match provider.source {
            KeySource::NotNeeded => "No key",
            _ if provider.key_end.is_empty() => "Hidden",
            _ => &provider.key_end,
        };
        let is_editing = (self.edits == Some(Edit::Key) || state.needs_key()) && shows_form;
        let address = provider.connection.as_ref();
        let address = address.filter(|_| is_own_server && !is_editing);
        Card {
            children: Some(html_sync! {
                <div class="pb-head">
                    <h2 class="pb-panel-title">
                        {if is_own_server { "Server" } else { "API key" }}
                    </h2>
                    {(provider.source == KeySource::Env).then(|| html_sync! {
                        <span class="pb-tag">"From .env"</span>
                    })}
                </div>
                {if let Some(connection) = address {
                    html_sync! { <p class="pb-mono">{connection.base_url.as_str()}</p> }.render(cx)?;
                    if let Some(header) = &connection.key_header {
                        html_sync! {
                            <p class="pb-lead">"Key in the header " <code>{header.as_str()}</code></p>
                        }.render(cx)?;
                    }
                }}
                {if is_own_server && self.edits == Some(Edit::Name) {
                    NameForm { base: self.base, name: &self.fields.name }.render(cx)?;
                }}
                {if is_editing {
                    KeyForm {
                        provider,
                        fields: self.fields,
                        action: &format!("{}/key", self.base),
                        autofocus: self.edits == Some(Edit::Key),
                    }.render(cx)?;
                } else {
                    html_sync! {
                        <p class="pb-key-field">
                            <span aria-label="Hidden key">
                                {if provider.source != KeySource::NotNeeded { "••••••••••••".render(cx)?; }}
                            </span>
                            <b>{key_end}</b>
                        </p>
                        <div class="pb-pair">
                            {if shows_form {
                                let text = if is_own_server { "Change" } else { "Replace key" };
                                quiet_link(&edit, text).render(cx)?;
                            }}
                            {if is_own_server && self.edits != Some(Edit::Name) {
                                quiet_link(&format!("{}?edit=name", self.base), "Rename").render(cx)?;
                            }}
                            <form method="post" action={test} data-inplace>
                                {quiet_button(if is_own_server { "Test server" } else { "Test key" })}
                            </form>
                        </div>
                    }.render(cx)?;
                }}
                {if !shows_form {
                    html_sync! { <p class="pb-lead">{NO_SECRET}</p> }.render(cx)?;
                }}
                {KeyState { provider }}
                {provider.kind.warning().map(|text| PageAlert { text, is_error: false })}
                <div class="pb-remove">{SwitchAndRemove { provider, back: None }}</div>
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

/// Which form of a provider is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Edit {
    Key,
    Name,
}

struct NameForm<'a> {
    base: &'a str,
    name: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for NameForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("{}/name", self.base);
        html_sync! {
            <form class="pb-fields" method="post" action={action} data-inplace>
                {Labeled {
                    id: "name",
                    label: "Name",
                    control: TextField {
                        id: Some("name"),
                        name: Some("name"),
                        value: Some(self.name),
                        required: true,
                        autofocus: true,
                        ..TextField::default()
                    },
                }}
                {main_button("Save name")}
            </form>
        }
        .render(cx)
    }
}

struct KeyForm<'a> {
    provider: &'a Provider,
    fields: &'a ServerFields,
    action: &'a str,
    autofocus: bool,
}

impl<L: DataLoader> WebRenderSync<L> for KeyForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_own_server = self.provider.kind.is_own_server();
        let has_key = self.provider.source != KeySource::NotNeeded;
        let key_hint = match (is_own_server, has_key) {
            (false, _) => "Paste the new key",
            (true, true) => "Paste a new key",
            (true, false) => "Paste a key, if it needs one",
        };
        html_sync! {
            <form class="pb-fields" method="post" action={self.action} data-inplace>
                {is_own_server.then(|| Labeled {
                    id: "address",
                    label: "Address",
                    control: TextField {
                        kind: TextKind::Code,
                        id: Some("address"),
                        name: Some("address"),
                        value: Some(&self.fields.address),
                        required: true,
                        ..TextField::default()
                    },
                })}
                {TextField {
                    kind: TextKind::Secret,
                    id: Some("key"),
                    name: Some("key"),
                    placeholder: Some(key_hint),
                    required: !is_own_server,
                    autofocus: self.autofocus,
                    aria_label: Some("New API key"),
                    ..TextField::default()
                }}
                {(is_own_server && has_key).then(|| html_sync! {
                    <p class="pb-lead">
                        "Without a new key, the old one stays as long as the address stays."
                    </p>
                    {Checkbox { name: "no_key", checked: false, children: "Send no key" }}
                })}
                {is_own_server.then(|| html_sync! {
                    {Labeled {
                        id: "header",
                        label: "Header for the key",
                        control: header_field(&self.fields.header),
                    }}
                    <p class="pb-lead">{HEADER_HINT}</p>
                })}
                {main_button(if is_own_server { "Save server" } else { "Save key" })}
            </form>
        }
        .render(cx)
    }
}

/// What the provider last said to the key.
struct KeyState<'a> {
    provider: &'a Provider,
}

impl<L: DataLoader> WebRenderSync<L> for KeyState<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let provider = self.provider;
        let name = &provider.name;
        let is_own_server = provider.kind.is_own_server();
        let (tone, text) = match (provider.key_state(), provider.accepted_at) {
            (State::KeyRefused, _) => ("bad", format!("{name} did not accept this key.")),
            (State::Unreadable, _) => (
                "bad",
                "The saved key cannot be read. KNIGHTSABER_SECRET_KEY has changed or is missing."
                    .to_owned(),
            ),
            (State::OutOfCredit, _) => ("warn", format!("{name} is out of credit.")),
            (_, Some(at)) => {
                let answer = if is_own_server {
                    "Server answered"
                } else {
                    "Key accepted"
                };
                let ago = age(OffsetDateTime::now_utc() - at);
                ("good", format!("{answer}, {ago}"))
            }
            (_, None) => ("plain", "Not tested yet".to_owned()),
        };
        html_sync! { <p class="pb-key-state" data-tone={tone}>{text}</p> }.render(cx)
    }
}

struct LimitsCard<'a> {
    provider: &'a Provider,
    base: &'a str,
    spent: ProviderSpending,
}

impl<L: DataLoader> WebRenderSync<L> for LimitsCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let limits = self.provider.limits;
        let action = format!("{}/limits", self.base);
        let choice = |value, label, is_chosen| AtLimitOption {
            value,
            label,
            is_chosen,
        };
        Card {
            children: Some(html_sync! {
                <h2 class="pb-panel-title">"Spending limits"</h2>
                <form class="pb-fields pb-provider-limits" method="post" action={action} data-inplace="change">
                    {LimitRow {
                        name: "day",
                        label: "Per day",
                        spent_usd: self.spent.today,
                        limit_usd: limits.day_usd,
                        max: Limits::HIGHEST_USD,
                    }}
                    {LimitRow {
                        name: "month",
                        label: "Per month",
                        spent_usd: self.spent.month,
                        limit_usd: limits.month_usd,
                        max: HIGHEST_MONTH_USD,
                    }}
                    <fieldset class="pb-options">
                        <legend>"When the limit is reached"</legend>
                        {choice("backup", "Use the backup provider", !limits.waits)}
                        {choice("wait", "Wait until the limit resets", limits.waits)}
                    </fieldset>
                    {SaveWithoutScript}
                </form>
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

/// What the provider promises about code, whether or not the switch for it is on.
struct DataCard<'a> {
    provider: &'a Provider,
}

impl<L: DataLoader> WebRenderSync<L> for DataCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let provider = self.provider;
        Card {
            children: Some(html_sync! {
                <h2 class="pb-panel-title">"Zero data retention"</h2>
                <div>{DataPromise(provider)}</div>
                {ConfirmData { provider, back: None }}
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

struct AtLimitOption {
    value: &'static str,
    label: &'static str,
    is_chosen: bool,
}

impl<L: DataLoader> WebRenderSync<L> for AtLimitOption {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <label class="pb-option">
                <input type="radio" name="at_limit" value={self.value} checked={self.is_chosen} />
                {self.label}
            </label>
        }
        .render(cx)
    }
}

struct LimitRow {
    name: &'static str,
    label: &'static str,
    spent_usd: f64,
    limit_usd: f64,
    max: f64,
}

impl<L: DataLoader> WebRenderSync<L> for LimitRow {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let meter = Meter {
            spent_usd: self.spent_usd,
            limit_usd: self.limit_usd,
            label: self.label,
        };
        let percent = meter.percent();
        html_sync! {
            <div class="pb-spent">
                <div class="pb-limit-row">
                    <label for={self.name}>{self.label}</label>
                    {AmountStepper {
                        id: self.name,
                        name: self.name,
                        label: self.label,
                        value: &amount(self.limit_usd),
                        unit: AmountUnit::Dollars,
                        min: Limits::LOWEST_USD,
                        max: self.max,
                        autofocus: false,
                    }}
                </div>
                {meter}
                <p>
                    <span>{dollars(self.spent_usd)} " spent"</span>
                    <span>{percent} "%"</span>
                </p>
            </div>
        }
        .render(cx)
    }
}

struct ModelsSection<'a> {
    page: &'a ProviderPage,
    base: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for ModelsSection<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { page, base } = self;
        let updated = page.provider.listed_at;
        let updated = updated.map(|at| format!("Updated {}", age(OffsetDateTime::now_utc() - at)));
        let needs_key = page.provider.state().needs_key();
        let refresh = format!("{base}/refresh");
        html_sync! {
            <section class="pb-section" aria-labelledby="models-heading">
                <div class="pb-head">
                    <h2 class="pb-heading" id="models-heading">
                        "Models "
                        <span class="pb-hint">{page.models.len()}</span>
                    </h2>
                    {(!needs_key).then(|| html_sync! {
                        <form class="pb-refresh" method="post" action={refresh} data-inplace>
                            <span class="pb-hint">{updated.as_deref()}</span>
                            {quiet_button("Refresh list")}
                        </form>
                    })}
                </div>
                {if needs_key && page.models.is_empty() {
                    EmptyState {
                        title: "No models yet",
                        description: "Add a working key to see the models.",
                    }.render(cx)?;
                } else {
                    ModelsList { page, base }.render(cx)?;
                }}
                <p class="pb-hint">"Prices are for 1 million tokens in US dollars."</p>
                {(page.provider.kind.is_own_server() && !needs_key).then(|| ByHand {
                    base,
                    models: &page.fields.models,
                })}
            </section>
        }
        .render(cx)
    }
}

/// The names of models that the server does not list.
struct ByHand<'a> {
    base: &'a str,
    models: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for ByHand<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("{}/by-hand", self.base);
        Card {
            children: Some(html_sync! {
                <form class="pb-fields" method="post" action={action} data-inplace>
                    {Labeled {
                        id: "models",
                        label: "Models entered by hand",
                        control: models_area(self.models),
                    }}
                    <p class="pb-lead">{MODELS_HINT}</p>
                    <div>{quiet_button("Test and save")}</div>
                </form>
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

struct ModelsList<'a> {
    page: &'a ProviderPage,
    base: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for ModelsList<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { page, base } = self;
        let filter = &page.filter;
        let only = |value, label, is_chosen| ActionButton {
            size: Some(ButtonSize::Sm),
            pressed: Some(is_chosen),
            ..ActionButton::new("only", value, label)
        };
        let action = format!("{base}/model");
        let shown: Vec<_> = page
            .models
            .iter()
            .filter(|model| filter.matches(model))
            .collect();
        let is_only_on = filter.shows_only_on();
        html_sync! {
            <form class="pb-filters" method="get" action={base} data-filter="models-list" role="search">
                {TextField {
                    kind: TextKind::Code,
                    id: Some("q"),
                    name: Some("q"),
                    value: Some(&filter.q),
                    placeholder: Some("Search models"),
                    aria_label: Some("Search models"),
                    ..TextField::default()
                }}
                <div class="pb-segments" role="group" aria-label="Show">
                    {only("all", "All", !is_only_on)}
                    {only("on", "Only on", is_only_on)}
                </div>
                {Checkbox { name: "think", checked: filter.think.is_some(), children: "Can think" }}
                <div class="pb-no-script">{quiet_button("Search")}</div>
            </form>
            <div class="pb-models" id="models-list">
                <form id="switch-model" method="post" action={action} data-inplace>
                    {HiddenFilter(filter)}
                </form>
                {if shown.is_empty() {
                    EmptyState {
                        title: "No model matches",
                        description: if page.models.is_empty() {
                            "The list is empty. Refresh it to try again."
                        } else {
                            "Try another name or fewer filters."
                        },
                    }.render(cx)?;
                } else {
                    let text = |label| Column { label, at_end: false };
                    let number = |label| Column { label, at_end: true };
                    FramedTable {
                        columns: &[
                            text("On"), text("Model"), number("Reads up to"), number("In"),
                            number("Out"), text("Used by"),
                        ],
                        rows: ModelRows { page, base, shown },
                    }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

/// Keeps the list as it was filtered after a form was sent.
struct HiddenFilter<'a>(&'a ModelFilter);

impl<L: DataLoader> WebRenderSync<L> for HiddenFilter<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ModelFilter { q, only, think } = self.0;
        let fields = [
            ("q", Some(q.as_str()).filter(|q| !q.is_empty())),
            ("only", only.as_deref()),
            ("think", think.as_deref()),
        ];
        for (name, value) in fields {
            if let Some(value) = value {
                html_sync! { <input type="hidden" name={name} value={value} /> }.render(cx)?;
            }
        }
        Ok(())
    }
}

struct ModelRows<'a> {
    page: &'a ProviderPage,
    base: &'a str,
    shown: Vec<&'a Model>,
}

impl<L: DataLoader> WebRenderSync<L> for ModelRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        for model in &self.shown {
            ModelRow {
                page: self.page,
                base: self.base,
                model,
            }
            .render(cx)?;
        }
        Ok(())
    }
}

struct ModelRow<'a> {
    page: &'a ProviderPage,
    base: &'a str,
    model: &'a Model,
}

impl<L: DataLoader> WebRenderSync<L> for ModelRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { page, base, model } = self;
        let kind = page.provider.kind;
        let rates = model.price().map(|price| price.rates);
        let context = model.context.map(tokens);
        TableRow {
            class: None,
            children: Some(html_sync! {
                {TableCell {
                    children: Some(SwitchButton {
                        is_on: model.is_on,
                        form: Some("switch-model"),
                        name: if model.is_on { "off" } else { "on" },
                        value: &model.id,
                        aria_label: &model.name,
                        disabled: false,
                    }),
                    ..TableCell::default()
                }}
                {TableCell {
                    class: Some("is-model"),
                    children: Some(html_sync! {
                        <b>{model.name.as_str()}</b>
                        {model.can_think.then(|| html_sync! {
                            " " <span class="pb-tag" data-tone="minor">"Thinks"</span>
                        })}
                        {model.is_refused.then_some(RefusedTag)}
                        {page.provider.promise.leaves_out(&model.id).then_some(KeepsDataTag)}
                        {model.is_by_hand.then(|| html_sync! {
                            " " <span class="pb-tag" data-tone="minor">"By hand"</span>
                        })}
                        {(!model.is_listed).then(|| html_sync! {
                            " " <span class="pb-tag" data-tone="should">"Not listed any more"</span>
                        })}
                        {(model.name != model.id).then(|| html_sync! { <small>{model.id.as_str()}</small> })}
                        {if page.priced.as_deref() == Some(&model.id) {
                            PriceForm { page, base, model }.render(cx)?;
                        } else if rates.is_none() || model.has_own_price() {
                            PriceLink { page, base, model }.render(cx)?;
                        }}
                    }),
                }}
                {TableCell {
                    class: Some(if context.is_some() { "is-number" } else { "is-number is-empty" }),
                    children: Some(html_sync! {
                        {PhoneLabel("Reads")}
                        {context.as_deref().unwrap_or("-")}
                    }),
                }}
                {RateCell { label: "In", usd: rates.map(|rates| rates.input) }}
                {RateCell { label: "Out", usd: rates.map(|rates| rates.output) }}
                {TableCell {
                    class: Some("is-wide"),
                    children: Some(UsedBy::of(&page.settings, kind, model)),
                }}
            }),
        }
        .render(cx)
    }
}

struct RateCell {
    label: &'static str,
    usd: Option<f64>,
}

impl<L: DataLoader> WebRenderSync<L> for RateCell {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        TableCell {
            class: Some("is-number"),
            children: Some(html_sync! {
                {PhoneLabel(self.label)}
                {PriceText(self.usd)}
            }),
        }
        .render(cx)
    }
}

/// Opens the form for a price. Listed prices need none.
struct PriceLink<'a> {
    page: &'a ProviderPage,
    base: &'a str,
    model: &'a Model,
}

impl<L: DataLoader> WebRenderSync<L> for PriceLink<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        #[derive(Serialize)]
        struct Address<'a> {
            q: &'a str,
            only: Option<&'a str>,
            think: Option<&'a str>,
            price: &'a str,
        }
        let ModelFilter { q, only, think } = &self.page.filter;
        let query = serde_urlencoded::to_string(Address {
            q,
            only: only.as_deref(),
            think: think.as_deref(),
            price: &self.model.id,
        });
        let href = format!("{}?{}", self.base, query.unwrap_or_default());
        let (note, text) = if self.model.has_own_price() {
            ("Your own price.", "Change price")
        } else {
            ("No price known.", "Set price")
        };
        let label = format!("{text}: {}", self.model.name);
        html_sync! {
            <span class="pb-price-note">
                {note}
                " "
                <a class="pb-more" href={href} aria-label={label} data-inplace>{text}</a>
            </span>
        }
        .render(cx)
    }
}

struct PriceForm<'a> {
    page: &'a ProviderPage,
    base: &'a str,
    model: &'a Model,
}

impl<L: DataLoader> WebRenderSync<L> for PriceForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let model = self.model;
        let action = format!("{}/price", self.base);
        let own = model.price().filter(|_| model.has_own_price());
        let input = |name, label, placeholder, usd: Option<f64>| PriceInput {
            name,
            label,
            placeholder,
            value: usd.map(|usd| usd.to_string()),
        };
        html_sync! {
            <form class="pb-price-form" method="post" action={action} data-inplace>
                {HiddenFilter(&self.page.filter)}
                <input type="hidden" name="model" value={model.id.as_str()} />
                {input("input", "Price in", "In", own.map(|price| price.rates.input))}
                {input("output", "Price out", "Out", own.map(|price| price.rates.output))}
                {Button { size: Some(ButtonSize::Sm), ..quiet_button("Save") }}
            </form>
            {(model.has_own_price() && model.has_listed_price()).then(|| html_sync! {
                <form class="pb-price-form" method="post" action={action.as_str()} data-inplace>
                    {HiddenFilter(&self.page.filter)}
                    <input type="hidden" name="model" value={model.id.as_str()} />
                    {Button { size: Some(ButtonSize::Sm), ..quiet_button("Use the listed price") }}
                </form>
            })}
        }
        .render(cx)
    }
}

struct PriceInput {
    name: &'static str,
    label: &'static str,
    placeholder: &'static str,
    value: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for PriceInput {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <input
                class="pb-price"
                type="number"
                step="any"
                min="0"
                inputmode="decimal"
                autocomplete="off"
                name={self.name}
                value={self.value.as_deref()}
                placeholder={self.placeholder}
                aria-label={self.label}
                autofocus={self.name == "input"}
                required
            />
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_found_by_any_part_of_their_names() {
        let mut model = Model::named("acme/Coder-large");
        model.is_on = false;
        let filter = |q: &str, only: Option<&str>, think: Option<&str>| ModelFilter {
            q: q.to_owned(),
            only: only.map(str::to_owned),
            think: think.map(str::to_owned),
        };
        assert!(filter("", None, None).matches(&model));
        assert!(filter(" coder ", Some("all"), None).matches(&model));
        assert!(!filter("small", None, None).matches(&model));
        assert!(!filter("", Some("on"), None).matches(&model));
        assert!(!filter("", None, Some("on")).matches(&model));
    }
}

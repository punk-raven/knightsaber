use knightsaber_engine::DocChecks;
use knightsaber_llm::GatewayKind;
use knightsaber_ui::components::{
    Alert, AlertDescription, AlertVariant, ButtonColor, ButtonSize, ButtonVariant, Card, Field,
    FieldLabel, TableCell, TableRow,
};
use knightsaber_ui::icons;
use knightsaber_ui::parts::{
    ActionButton, AmountStepper, ButtonLink, Column, EmptyState, Fold, FoldLook, FramedTable,
    FullRow, PhoneLabel, SwitchButton,
};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::github::GitHubSection;
use super::provider_parts::{Meter, Note, PriceText, SaveWithoutScript, UsedBy, tile};
use super::{amount, dollars, link_button};
use crate::admin::notice::{Done, NO_SECRET, Refusal};
use crate::providers::{KeySource, Provider};
use crate::settings::{Limits, MissingModel, Mode, Settings};
use crate::spending::{ModelSpending, ProviderSpending};

pub(in crate::admin) struct SettingsPage<D = ()> {
    pub settings: Settings,
    pub github: GitHubSection,
    pub providers: Vec<ProviderRow>,
    /// Since midnight UTC.
    pub spending: Vec<ModelSpending>,
    pub missing: Vec<MissingModel>,
    pub can_save_keys: bool,
    /// Whether to ask before reviews are posted from now on.
    pub asks_live: bool,
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
    /// Lies above the page.
    pub dialog: Option<D>,
}

pub(in crate::admin) struct ProviderRow {
    pub provider: Provider,
    pub spent: ProviderSpending,
}

impl<L: DataLoader, D: WebRenderSync<L>> WebRenderSync<L> for SettingsPage<D> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            github,
            providers,
            spending,
            missing,
            can_save_keys,
            asks_live,
            done,
            refusal,
            dialog,
        } = self;
        let is_covered = dialog.is_some();
        html_sync! {
            <div class="pb-stack-page" inert={is_covered}>
                <div class="pb-stack">
                    <h1 class="pb-title">"Settings"</h1>
                    <p class="pb-lead">"Changes are saved right away."</p>
                </div>
                {ModeCard { mode: settings.mode, asks_live }}
                {ChecksCard(settings.docs)}
                {LimitsSection {
                    settings: &settings,
                    spent_usd: spending.iter().map(|model| model.usd).sum(),
                }}
                {ProvidersSection { settings: &settings, providers: &providers, can_save_keys }}
                {PromptsLink { missing }}
                {github}
                {Spending { models: &spending }}
            </div>
            {dialog}
            {Note { done, refusal: refusal.as_ref() }}
        }
        .render(cx)
    }
}

/// Something that the admin should know before anything else on the page.
pub(super) struct PageAlert<'a> {
    pub text: &'a str,
    pub is_error: bool,
}

impl<L: DataLoader> WebRenderSync<L> for PageAlert<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let text = self.text;
        Alert {
            variant: if self.is_error {
                AlertVariant::Destructive
            } else {
                AlertVariant::Default
            },
            class: (!self.is_error).then_some("is-warning"),
            children: Some(html_sync! {
                {StaticRaw(icons::WARNING)}
                {AlertDescription { children: Some(text), ..AlertDescription::default() }}
            }),
        }
        .render(cx)
    }
}

/// A control under its label. The label needs the id of the control.
pub(super) struct Labeled<'a, C> {
    pub id: &'static str,
    pub label: &'a str,
    pub control: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Labeled<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { id, label, control } = self;
        Field {
            children: Some(html_sync! {
                {FieldLabel { for_id: Some(id), children: Some(label), ..FieldLabel::default() }}
                {control}
            }),
            ..Field::default()
        }
        .render(cx)
    }
}

struct ModeCard {
    mode: Mode,
    asks_live: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ModeCard {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_live = self.mode == Mode::Live;
        let choice = |value, label, is_chosen| ActionButton {
            size: Some(ButtonSize::Sm),
            pressed: Some(is_chosen),
            ..ActionButton::new("mode", value, label)
        };
        Card {
            children: Some(html_sync! {
                <form class="pb-head" method="post" action="/settings/mode" data-inplace>
                    <div class="pb-stack">
                        <h2 class="pb-panel-title">"Review mode"</h2>
                        <p class="pb-lead">
                            {if is_live {
                                "Reviews are posted on pull requests."
                            } else {
                                "Reviews are saved here. Nothing is posted on pull requests."
                            }}
                        </p>
                    </div>
                    <div class="pb-segments pb-modes" role="group" aria-label="Review mode">
                        {choice("silent", "Silent", !is_live)}
                        {choice("live", "Live", is_live)}
                    </div>
                </form>
                {(self.asks_live && !is_live).then(|| html_sync! {
                    <form class="pb-ask" method="post" action="/settings/mode" role="alert" data-inplace>
                        <span>"Knightsaber will post on every new pull request from now on."</span>
                        {ActionButton {
                            color: Some(ButtonColor::Primary),
                            variant: Some(ButtonVariant::Solid),
                            ..ActionButton::new("mode", "live_for_sure", "Go live")
                        }}
                        {ButtonLink {
                            href: "/settings",
                            color: Some(ButtonColor::Secondary),
                            variant: Some(ButtonVariant::Outline),
                            children: "Cancel",
                            ..ButtonLink::default()
                        }}
                    </form>
                })}
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

/// The checks of text that a pull request can leave behind wrong.
struct ChecksCard(DocChecks);

impl<L: DataLoader> WebRenderSync<L> for ChecksCard {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let checks = [
            (
                "rules",
                "Check changed rules",
                "Compares new rules in files such as AGENTS.md with the code.",
                self.0.rules,
            ),
            (
                "comments",
                "Check comments",
                "Finds comments and docstrings that no longer fit their code.",
                self.0.comments,
            ),
        ];
        Card {
            children: Some(html_sync! {
                {for (name, label, description, is_on) in checks {
                    html_sync! {
                        <form class="pb-head" method="post" action="/settings/checks" data-inplace>
                            <div class="pb-stack">
                                <h2 class="pb-panel-title">{label}</h2>
                                <p class="pb-lead">{description}</p>
                            </div>
                            {SwitchButton {
                                is_on,
                                form: None,
                                name,
                                value: if is_on { "false" } else { "true" },
                                aria_label: label,
                        disabled: false,
                            }}
                        </form>
                    }
                    .render(cx)?;
                }}
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

struct LimitsSection<'a> {
    settings: &'a Settings,
    spent_usd: f64,
}

impl<L: DataLoader> WebRenderSync<L> for LimitsSection<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Settings {
            limits,
            reading_usd,
            ..
        } = *self.settings;
        let fields = [
            (
                "daily_usd",
                "For one day",
                "All providers together.",
                limits.daily_usd,
            ),
            (
                "review_usd",
                "For one review",
                "The rest of a big change is not reviewed.",
                limits.review_usd,
            ),
            (
                "reading_usd",
                "For reading the rules once",
                "Reads files such as AGENTS.md.",
                reading_usd,
            ),
        ];
        html_sync! {
            <section class="pb-section" aria-labelledby="limits-heading">
                <div class="pb-head">
                    <h2 class="pb-heading" id="limits-heading">"Spending limits"</h2>
                    <span class="pb-hint">{dollars(self.spent_usd)} " spent today"</span>
                </div>
                <form class="pb-section" method="post" action="/settings/limits" data-inplace="change">
                    <div class="pb-grid-3 pb-limits">
                        {for (name, label, description, usd) in fields {
                            LimitCard { name, label, description, value: amount(usd) }.render(cx)?;
                        }}
                    </div>
                    {SaveWithoutScript}
                </form>
            </section>
        }
        .render(cx)
    }
}

struct LimitCard {
    name: &'static str,
    label: &'static str,
    description: &'static str,
    value: String,
}

impl<L: DataLoader> WebRenderSync<L> for LimitCard {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Card {
            children: Some(html_sync! {
                <h3 class="pb-panel-title">{self.label}</h3>
                <p class="pb-lead">{self.description}</p>
                {AmountStepper {
                    id: self.name,
                    name: self.name,
                    label: self.label,
                    value: &self.value,
                    min: Limits::LOWEST_USD,
                    max: Limits::HIGHEST_USD,
                    autofocus: false,
                }}
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

struct ProvidersSection<'a> {
    settings: &'a Settings,
    providers: &'a [ProviderRow],
    can_save_keys: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ProvidersSection<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-section" id="providers" aria-labelledby="providers-heading">
                <div class="pb-head">
                    <h2 class="pb-heading" id="providers-heading">"Your providers"</h2>
                    {ButtonLink {
                        href: "/settings/add",
                        children: "Add provider",
                        ..ButtonLink::default()
                    }}
                </div>
                {(!self.can_save_keys).then_some(PageAlert { text: NO_SECRET, is_error: false })}
                {if self.providers.is_empty() {
                    EmptyState::<()> {
                        title: "No provider yet",
                        description: "Add one to start reviewing.",
                        action: None,
                    }.render(cx)?;
                }}
                <div class="pb-providers">
                    {for row in self.providers {
                        ProviderCard { settings: self.settings, row }.render(cx)?;
                    }}
                </div>
                <p class="pb-hint">"Prices are for 1 million tokens."</p>
            </section>
        }
        .render(cx)
    }
}

struct ProviderCard<'a> {
    settings: &'a Settings,
    row: &'a ProviderRow,
}

impl<L: DataLoader> WebRenderSync<L> for ProviderCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ProviderRow { provider, spent } = self.row;
        let kind = provider.kind;
        let name = kind.name();
        let state = provider.state();
        let meter = Meter {
            spent_usd: spent.today,
            limit_usd: provider.limits.day_usd,
            label: "Spent today",
        };
        let percent = meter.percent();
        let models = format!(
            "{} of {} models on",
            provider.models.len(),
            provider.model_count
        );
        let page = format!("/settings/{}", kind.id());
        let (action, action_name) = if state.needs_key() {
            ("Fix", format!("Fix {name}"))
        } else {
            ("Manage", format!("Manage {name}"))
        };
        html_sync! {
            <article
                class="pb-provider pb-cut"
                data-tone={if state.needs_key() { "bad" } else { "plain" }}
                aria-label={name}
            >
                <div class="pb-provider-name">
                    {tile(kind, provider.tone())}
                    <div>
                        <b>{name}</b>
                        <small>{models}</small>
                    </div>
                    {state}
                    {(provider.source == KeySource::Env).then(|| html_sync! {
                        <span class="pb-tag">"From .env"</span>
                    })}
                </div>
                <div class="pb-spent">
                    <p>
                        <span>
                            <b>{dollars(spent.today)}</b>
                            " of "
                            {dollars(provider.limits.day_usd)}
                            " today"
                        </span>
                        <span>{percent} "%"</span>
                    </p>
                    {meter}
                </div>
                <div class="pb-provider-actions">
                    {link_button(&page, action, Some(&action_name))}
                    {RemoveOrSwitch { provider }}
                </div>
                <div class="pb-provider-models">
                    {if provider.models.is_empty() {
                        let text = if state.needs_key() {
                            "Models appear once the key works."
                        } else {
                            "No model is on yet."
                        };
                        html_sync! { <p class="pb-lead">{text}</p> }.render(cx)?;
                    } else {
                        ModelsFold { settings: self.settings, provider }.render(cx)?;
                    }}
                </div>
            </article>
        }
        .render(cx)
    }
}

/// A key from the environment cannot be removed here, so its provider can be switched off.
pub(super) struct RemoveOrSwitch<'a> {
    pub provider: &'a Provider,
}

impl<L: DataLoader> WebRenderSync<L> for RemoveOrSwitch<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Provider {
            kind,
            source,
            is_on,
            ..
        } = self.provider;
        let name = kind.name();
        if *source != KeySource::Env {
            let href = format!("/settings/{}/remove", kind.id());
            let label = format!("Remove {name}");
            return ButtonLink {
                href: &href,
                size: Some(ButtonSize::Sm),
                color: Some(ButtonColor::Destructive),
                variant: Some(ButtonVariant::Outline),
                aria_label: Some(&label),
                children: "Remove",
            }
            .render(cx);
        }
        let action = format!("/settings/{}/switch", kind.id());
        let (value, text) = if *is_on {
            ("off", "Switch off")
        } else {
            ("on", "Switch on")
        };
        html_sync! {
            <form method="post" action={action} data-inplace>
                {ActionButton {
                    size: Some(ButtonSize::Sm),
                    ..ActionButton::new("switch", value, html_sync! {
                        {text}
                        <span class="pb-sr">" " {name}</span>
                    })
                }}
            </form>
        }
        .render(cx)
    }
}

struct ModelsFold<'a> {
    settings: &'a Settings,
    provider: &'a Provider,
}

impl<L: DataLoader> WebRenderSync<L> for ModelsFold<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Provider { kind, models, .. } = self.provider;
        let names: Vec<_> = models.iter().map(|model| model.name.as_str()).collect();
        let names = names.join(", ");
        let id = format!("models-{}", kind.id());
        Fold {
            id: Some(&id),
            look: FoldLook::Line,
            title: html_sync! {
                <b data-when="closed">"Show models"</b>
                <b data-when="open">"Hide models"</b>
                <span class="pb-fold-hint">{names.as_str()}</span>
            },
            children: html_sync! {
                <table class="pb-mini-table">
                    <thead>
                        <tr>
                            <th>"Models on"</th>
                            <th class="is-number">"In"</th>
                            <th class="is-number">"Out"</th>
                            <th class="is-user">"Used by"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {for model in models {
                            let rates = model.price().map(|price| &price.rates);
                            html_sync! {
                                <tr>
                                    <td>
                                        {model.name.as_str()}
                                        {if model.is_refused { RefusedTag.render(cx)?; }}
                                    </td>
                                    <td class="is-number">{PriceText(rates.map(|rates| rates.input))}</td>
                                    <td class="is-number">{PriceText(rates.map(|rates| rates.output))}</td>
                                    <td class="is-user">{UsedBy::of(self.settings, *kind, model)}</td>
                                </tr>
                            }.render(cx)?;
                        }}
                    </tbody>
                </table>
            },
        }
        .render(cx)
    }
}

/// For a model that is listed but was refused when it was called.
pub(super) struct RefusedTag;

impl<L: DataLoader> WebRenderSync<L> for RefusedTag {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { " " <span class="pb-tag" data-tone="must">"Not available for this key"</span> }
            .render(cx)
    }
}

/// Where the models are chosen, and what cannot run for want of one.
struct PromptsLink {
    missing: Vec<MissingModel>,
}

impl<L: DataLoader> WebRenderSync<L> for PromptsLink {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-stack">
                {for missing in self.missing {
                    PageAlert { text: &format!("{missing}."), is_error: false }.render(cx)?;
                }}
                <p class="pb-lead">
                    "Choose the model for each step on "
                    <a class="pb-link" href="/prompts">"Prompts"</a>
                    "."
                </p>
            </section>
        }
        .render(cx)
    }
}

struct Spending<'a> {
    models: &'a [ModelSpending],
}

impl<L: DataLoader> WebRenderSync<L> for Spending<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let column = |label, at_end| Column { label, at_end };
        html_sync! {
            <section class="pb-section" aria-labelledby="spending-heading">
                <div class="pb-stack">
                    <h2 class="pb-heading" id="spending-heading">"Spent today"</h2>
                    <p class="pb-lead">
                        "Since midnight UTC. A cost that the provider does not report is estimated from the price."
                    </p>
                </div>
                {FramedTable {
                    columns: &[
                        column("Model", false),
                        column("Provider", false),
                        column("Spent", true),
                        column("Of it estimated", true),
                    ],
                    rows: SpendingRows { models: self.models },
                }}
            </section>
        }
        .render(cx)
    }
}

struct SpendingRows<'a> {
    models: &'a [ModelSpending],
}

impl<L: DataLoader> WebRenderSync<L> for SpendingRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.models.is_empty() {
            return FullRow {
                columns: 4,
                children: "Nothing spent yet today.",
            }
            .render(cx);
        }
        for spent in self.models {
            let provider = provider_name(&spent.gateway);
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! { <b>{spent.model.as_str()}</b> }),
                        ..TableCell::default()
                    }}
                    {TableCell { class: Some("is-wide"), children: Some(provider) }}
                    {MoneyCell { label: "Spent", usd: spent.usd }}
                    {MoneyCell { label: "Of it estimated", usd: spent.estimated_usd }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// The name for people of what is stored.
pub(super) fn provider_name(id: &str) -> &str {
    GatewayKind::from_id(id).map_or(id, |kind| kind.name())
}

struct MoneyCell {
    label: &'static str,
    usd: f64,
}

impl<L: DataLoader> WebRenderSync<L> for MoneyCell {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        TableCell {
            class: Some("is-number"),
            children: Some(html_sync! {
                {PhoneLabel(self.label)}
                {dollars(self.usd)}
            }),
        }
        .render(cx)
    }
}

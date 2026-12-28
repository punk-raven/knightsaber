//! The page with all guides, where rules are picked for a prompt.

use knightsaber_engine::knowledge::{PACKS, Pack, PackRule};
use knightsaber_llm::CallStep;
use knightsaber_ui::components::{BadgeVariant, Button, ButtonType};
use knightsaber_ui::parts::{Checkbox, Fold, FoldLook, ValueGroup, ValueOption, ValueSelect};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::columns::{DetailHead, Group, List, Row, RowSwitch, tag_of};
use super::settings::Labeled;
use super::words;
use crate::admin::agent_setup::{KNOWLEDGE, Place};
use crate::settings::Settings;
use crate::steps;

/// The default prompts in which a rule changes what is found. The others only sort and write.
const STEPS: [CallStep; 2] = [CallStep::Find, CallStep::Verify];

/// The prompt that the picked rules go into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum Target {
    New,
    Custom(i64),
    Step(CallStep),
}

impl Target {
    pub fn read(value: &str) -> Option<Self> {
        if value == "new" {
            return Some(Self::New);
        }
        if let Some(id) = value.strip_prefix("custom-") {
            return id.parse().ok().map(Self::Custom);
        }
        let mut steps = STEPS.into_iter();
        steps.find(|step| step.name() == value).map(Self::Step)
    }
}

/// A row for each guide, which leads to its rules and has its switch.
pub(in crate::admin) fn list(settings: &Settings, here: String) -> List {
    let rows = PACKS.iter().map(|pack| Row {
        href: format!("#{}", pack.key),
        name: pack.name.to_owned(),
        switch: Some(RowSwitch {
            action: format!("{KNOWLEDGE}/packs/{}/switch", pack.key),
            is_on: settings.packs.contains(pack.key),
            is_fixed: false,
        }),
        ..Row::default()
    });
    List {
        groups: vec![Group {
            rows: rows.collect(),
            ..Group::default()
        }],
        here,
        is_menu: true,
        ..List::default()
    }
}

pub(in crate::admin) struct GuidesDetail<'a> {
    pub settings: &'a Settings,
    pub action: String,
    pub place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for GuidesDetail<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            action,
            place,
        } = self;
        html_sync! {
            {DetailHead { title: "Pick rules for a prompt", children: "" }}
            <p class="tc-quiet">
                "Every review already follows the guides that are switched on, and gets only the rules that the changed lines can break. Pick rules here to use them in a prompt of your own, or to stress them in a default prompt."
            </p>
            <form class="tc-form" method="post" action={action}>
                {for pack in PACKS {
                    Guide { pack, settings, place }.render(cx)?;
                }}
                {AddTo { settings, place }}
            </form>
        }
        .render(cx)
    }
}

/// Names whose advice the rules of a pack are, with links.
pub(super) struct Sources(pub &'static Pack);

impl<L: DataLoader> WebRenderSync<L> for Sources {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self(pack) = self;
        if pack.sources.is_empty() {
            return Ok(());
        }
        html_sync! {
            " Based on "
            {for (at, source) in pack.sources.iter().enumerate() {
                let before = if at == 0 { "" } else { ", " };
                html_sync! {
                    {before}
                    <a class="pb-link" href={source.url} target="_blank" rel="noreferrer">{source.name}</a>
                }.render(cx)?;
            }}
            "."
        }
        .render(cx)
    }
}

/// A link to the page that a rule comes from, when its pack names several.
pub(super) struct SourceOf(pub &'static PackRule);

impl<L: DataLoader> WebRenderSync<L> for SourceOf {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Some(url) = self.0.source else {
            return Ok(());
        };
        html_sync! {
            <p><a class="pb-link" href={url} target="_blank" rel="noreferrer">"Where this comes from"</a></p>
        }
        .render(cx)
    }
}

/// One guide with a box to tick for each of its rules.
struct Guide<'a> {
    pack: &'static Pack,
    settings: &'a Settings,
    place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for Guide<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            pack,
            settings,
            place,
        } = self;
        let is_on = settings.packs.contains(pack.key);
        let files = pack.files.join(", ");
        html_sync! {
            <section class="tc-guide" id={pack.key} aria-label={pack.name}>
                <h3>{pack.name}</h3>
                <p class="tc-quiet">
                    {pack.rules.len()} " rules for " <span class="pb-mono">{files}</span> ". "
                    {if is_on { "Every review follows them." } else { "Off, so no review follows them." }}
                    {Sources(pack)}
                </p>
                <ul class="tc-picks">
                    {for rule in pack.rules {
                        let is_off = settings.pack_rules_off.contains(rule.id);
                        Pick { rule, is_off, place }.render(cx)?;
                    }}
                </ul>
            </section>
        }
        .render(cx)
    }
}

struct Pick {
    rule: &'static PackRule,
    is_off: bool,
    place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for Pick {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            rule,
            is_off,
            place,
        } = self;
        let page = place.at(&format!("{KNOWLEDGE}/packs/{}", rule.id));
        html_sync! {
            <li>
                {Checkbox {
                    name: rule.id,
                    checked: false,
                    children: html_sync! {
                        {rule.text}
                        {is_off.then(|| html_sync! { " " {tag_of(BadgeVariant::Secondary, "Off")} })}
                    },
                }}
                {Fold {
                    id: None,
                    look: FoldLook::Line,
                    title: html_sync! { <span class="pb-mono">{rule.id}</span> },
                    children: html_sync! {
                        <p class="tc-quiet">{rule.reason}</p>
                        <p class="tc-quiet">"Bad example"</p>
                        <pre class="pb-prompt-text">{rule.bad}</pre>
                        <p class="tc-quiet">"Good example"</p>
                        <pre class="pb-prompt-text">{rule.good}</pre>
                        {SourceOf(rule)}
                        <p><a class="pb-link" href={page}>"Numbers and switch"</a></p>
                    },
                }}
            </li>
        }
        .render(cx)
    }
}

/// Stays in sight below the rules.
struct AddTo<'a> {
    settings: &'a Settings,
    place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for AddTo<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { settings, place } = self;
        let is_here = |prompt: &&crate::prompts::CustomPrompt| {
            place.repo.is_none_or(|repo| prompt.repos.includes(repo))
        };
        let own: Vec<(String, String)> = settings
            .prompts
            .custom
            .iter()
            .filter(is_here)
            .map(|own| {
                let value = format!("custom-{}", own.id);
                (value, words::name(&own.name).into_owned())
            })
            .collect();
        let mut custom = vec![ValueOption {
            value: "new",
            label: "New custom prompt",
            disabled: false,
        }];
        custom.extend(own.iter().map(|(value, label)| ValueOption {
            value,
            label,
            disabled: false,
        }));
        let default = STEPS.map(|step| ValueOption {
            value: step.name(),
            label: steps::name(step),
            disabled: false,
        });
        let groups = [
            ValueGroup {
                label: Some("Custom prompts"),
                options: &custom,
            },
            ValueGroup {
                label: Some("Default prompts"),
                options: &default,
            },
        ];
        html_sync! {
            <div class="tc-add-to">
                {Labeled {
                    id: "target",
                    label: "Add the ticked rules to",
                    control: ValueSelect {
                        id: Some("target"),
                        name: Some("target"),
                        groups: &groups,
                        value: Some("new"),
                        described_by: Some("target-hint"),
                        ..ValueSelect::default()
                    },
                }}
                {Button {
                    button_type: ButtonType::Submit,
                    children: Some("Add to prompt"),
                    ..Button::default()
                }}
                <p class="tc-quiet" id="target-hint">
                    "You see the text before anything is saved. For a rule about style, add it to both Find and Verify, because Verify otherwise drops it as a matter of taste."
                </p>
            </div>
        }
        .render(cx)
    }
}

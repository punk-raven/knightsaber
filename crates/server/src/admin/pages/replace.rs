//! The dialog that asks what prompts use instead of a model that goes.

use std::collections::BTreeMap;

use knightsaber_ui::icons::CHEVRON;
use knightsaber_ui::parts::{ButtonLink, Combobox, ComboboxOption};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::add_provider::{
    Cancel, ErrorText, TITLE, danger_button, main_button, quiet_link, within_text,
};
use super::counted;
use super::model_fields::value_of;
use super::settings::{Labeled, PageAlert};
use crate::admin::leaving::address_of;
use crate::admin::notice::Refusal;
use crate::replace::{Affected, Candidate, How, Leaving, Proposal, Reason};
use crate::settings::{ModelChoice, PromptKey};

/// What a form sends for a prompt that goes on without a backup.
pub(in crate::admin) const NO_BACKUP: &str = "none";
const NO_MATCH: &str = "No model with this name";

/// The field with the model of a single prompt.
pub(in crate::admin) fn own_field(prompt: PromptKey) -> String {
    format!("for-{prompt}")
}

pub(in crate::admin) struct Replace {
    pub leaving: Leaving,
    pub affected: Vec<Affected>,
    /// How many of them have no other model that works.
    pub stopped: usize,
    /// How many prompts that are off use it too.
    pub off: usize,
    /// The state of the prompts, to notice a change.
    pub seen: String,
    /// The names of the models of the provider, by their ids.
    pub names: BTreeMap<String, String>,
    pub candidates: Vec<Candidate>,
    /// Missing when there is no candidate.
    pub proposal: Option<Proposal>,
    /// What was chosen before the form was refused.
    pub common: Option<String>,
    /// The same for single prompts, by the name of the field.
    pub own: BTreeMap<String, String>,
    /// The page to come back to.
    pub back: String,
    pub refusal: Option<Refusal>,
}

impl Replace {
    pub(super) fn is_danger(&self) -> bool {
        self.leaving.how == How::Removed || self.candidates.is_empty()
    }

    fn name_of<'a>(&'a self, id: &'a str) -> &'a str {
        self.names.get(id).map_or(id, String::as_str)
    }

    fn options(&self) -> Vec<(String, &Candidate)> {
        let candidates = self.candidates.iter();
        candidates
            .map(|candidate| (value_of(&candidate.choice), candidate))
            .collect()
    }

    /// Says why the proposed model is the first choice.
    fn reason(&self, proposal: &Proposal) -> String {
        let mut candidates = self.candidates.iter();
        let chosen = candidates.find(|candidate| candidate.choice == proposal.choice);
        let name = chosen.map_or(proposal.choice.model(), |candidate| &candidate.name);
        match &proposal.reason {
            Reason::Backup if self.affected.len() == 1 => {
                format!("Proposed: {name}, because it is already the backup.")
            }
            Reason::Backup => {
                format!("Proposed: {name}, because most of them have it as their backup.")
            }
            Reason::Price(old) => {
                format!("Proposed: {name}, because its price is closest to {old}.")
            }
            Reason::UnknownPrice => format!("Proposed: {name}, because of its price."),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for &Replace {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let provider = within_text(self.leaving.provider);
        let count = i64::try_from(self.affected.len()).unwrap_or(i64::MAX);
        let prompts = counted(count, "prompt uses", "prompts use");
        let (verb, thing, used) = match &self.leaving.how {
            How::SwitchedOff => ("Switch off", provider, format!("a model from {provider}")),
            How::Removed => ("Remove", provider, format!("a model from {provider}")),
            How::Model(id) => ("Switch off", self.name_of(id), "this model".to_owned()),
        };
        let (hidden_name, hidden_value) = match &self.leaving.how {
            How::SwitchedOff => ("switch", "off"),
            How::Model(id) => ("off", id.as_str()),
            How::Removed => ("remove", "yes"),
        };
        let has_choice = !self.candidates.is_empty();
        let is_removed = self.leaving.how == How::Removed;
        html_sync! {
            <header class="pb-dialog-head">
                <h2 id={TITLE}>{verb} " " {thing} "?"</h2>
            </header>
            <form class="pb-dialog-form" method="post" action={address_of(&self.leaving)} data-inplace>
                <div class="pb-dialog-body">
                    {ErrorText(self.refusal.as_ref())}
                    <p class="pb-lead">{prompts} " " {used} "."</p>
                    {if has_choice { CommonChoice(self).render(cx)?; } else { NoChoice(self).render(cx)?; }}
                    <section class="pb-affected" aria-labelledby="affected-title">
                        <h3 class="pb-small-title" id="affected-title">"Prompts that use it"</h3>
                        <ul>
                            {for prompt in &self.affected {
                                Row { replace: self, prompt }.render(cx)?;
                            }}
                        </ul>
                    </section>
                    {is_removed.then(|| html_sync! {
                        <p class="pb-lead">"The key is deleted. Past reviews and logs stay."</p>
                    })}
                </div>
                <footer class="pb-dialog-foot">
                    <span class="pb-space"></span>
                    {Cancel { back: &self.back }}
                    {if has_choice && is_removed {
                        danger_button(verb).render(cx)?;
                    } else if has_choice {
                        main_button(verb).render(cx)?;
                    } else {
                        danger_button(format!("{verb} anyway")).render(cx)?;
                    }}
                </footer>
                <input type="hidden" name={hidden_name} value={hidden_value} />
                <input type="hidden" name="back" value={self.back.as_str()} />
                <input type="hidden" name="seen" value={self.seen.as_str()} />
                {(!has_choice).then(|| html_sync! { <input type="hidden" name="sure" value="yes" /> })}
            </form>
        }
        .render(cx)
    }
}

/// The model for all prompts.
struct CommonChoice<'a>(&'a Replace);

impl<L: DataLoader> WebRenderSync<L> for CommonChoice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let replace = self.0;
        let candidates = replace.options();
        let options: Vec<_> = candidates.iter().map(option).collect();
        let proposal = replace.proposal.as_ref();
        let proposed = proposal.map(|proposal| value_of(&proposal.choice));
        let value = replace.common.as_deref().or(proposed.as_deref());
        let keeps_one = |prompt: &Affected| {
            prompt.models.backup().is_some() && prompt.loses_first != prompt.loses_backup
        };
        let off = i64::try_from(replace.off).unwrap_or(i64::MAX);
        html_sync! {
            {Labeled {
                id: "replacement",
                label: "Use this model instead",
                control: Combobox {
                    id: "replacement",
                    name: "replacement",
                    options: &options,
                    value: value.unwrap_or_default(),
                    empty: NO_MATCH,
                    autofocus: true,
                    described_by: Some("replacement-hint"),
                    ..Combobox::default()
                },
            }}
            <p class="pb-lead" id="replacement-hint">
                {proposal.map(|proposal| replace.reason(proposal))}
                {if replace.affected.iter().any(keeps_one) {
                    " A prompt that already has the model you choose goes on without a backup.".render(cx)?;
                }}
                {if off > 0 {
                    let text = counted(off, "prompt that is off gets", "prompts that are off get");
                    html_sync! { " " {text} " it too." }.render(cx)?;
                }}
            </p>
        }
        .render(cx)
    }
}

fn option<'a>((value, candidate): &'a (String, &'a Candidate)) -> ComboboxOption<'a> {
    ComboboxOption {
        value,
        label: &candidate.name,
        note: Some(candidate.choice.provider().name()),
    }
}

/// Says what happens when nothing can take over.
struct NoChoice<'a>(&'a Replace);

impl<L: DataLoader> WebRenderSync<L> for NoChoice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let stopped = i64::try_from(self.0.stopped).unwrap_or(i64::MAX);
        let text = if stopped == 0 {
            "No other model can take over. The prompts go on with the models that they have left."
                .to_owned()
        } else {
            format!(
                "No other model can take over. {} run then, and a review that needs one of them \
                 fails. Add a provider or switch on another model first.",
                counted(stopped, "prompt cannot", "prompts cannot")
            )
        };
        html_sync! {
            {PageAlert { text: &text, is_error: stopped > 0 }}
            <div class="pb-answers">
                {ButtonLink {
                    href: "/settings/add",
                    children: "Add provider",
                    ..quiet_link("", "")
                }}
            </div>
        }
        .render(cx)
    }
}

/// One prompt. Its own choice is folded away.
struct Row<'a> {
    replace: &'a Replace,
    prompt: &'a Affected,
}

impl<L: DataLoader> WebRenderSync<L> for Row<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { replace, prompt } = self;
        if replace.candidates.is_empty() {
            return html_sync! { <li><p>{PromptFacts { replace, prompt }}</p></li> }.render(cx);
        }
        let field = own_field(prompt.prompt);
        let candidates = replace.options();
        let mut options = vec![ComboboxOption {
            value: "",
            label: "Same as above",
            note: None,
        }];
        if prompt.loses_only_backup() {
            options.push(ComboboxOption {
                value: NO_BACKUP,
                label: "No backup",
                note: None,
            });
        }
        options.extend(candidates.iter().map(option));
        let own = replace.own.get(&field);
        let label = format!("Model for {}", prompt.name);
        html_sync! {
            <li>
                <details open={own.is_some()}>
                    <summary>
                        {PromptFacts { replace, prompt }}
                        <span class="pb-affected-change">"Change" {StaticRaw(CHEVRON)}</span>
                    </summary>
                    {Combobox {
                        id: &field,
                        name: &field,
                        options: &options,
                        value: own.map_or("", String::as_str),
                        empty: NO_MATCH,
                        aria_label: Some(&label),
                        ..Combobox::default()
                    }}
                </details>
            </li>
        }
        .render(cx)
    }
}

/// The name and kind of a prompt, and what it uses now.
struct PromptFacts<'a> {
    replace: &'a Replace,
    prompt: &'a Affected,
}

impl<L: DataLoader> WebRenderSync<L> for PromptFacts<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { replace, prompt } = self;
        let kind = match prompt.prompt {
            PromptKey::Custom(_) => "Custom",
            PromptKey::Step(_) | PromptKey::Version(..) => "Default",
        };
        let first = prompt.loses_first.then(|| prompt.models.first());
        let backup = prompt.models.backup().filter(|_| prompt.loses_backup);
        let uses = [(first, "first model"), (backup, "backup")];
        let uses = uses
            .into_iter()
            .filter_map(|(choice, role)| Some((choice.map(ModelChoice::model)?, role)));
        html_sync! {
            <span class="pb-affected-facts">
                <span class="pb-affected-name">
                    <b>{prompt.name.as_str()}</b>
                    " "
                    <span class="pb-tag">{kind}</span>
                </span>
                {for (id, role) in uses {
                    html_sync! {
                        <small>{replace.name_of(id)} ", " {role}</small>
                    }.render(cx)?;
                }}
            </span>
        }
        .render(cx)
    }
}

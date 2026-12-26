//! The list of all prompts, and the forms to edit one.

use std::collections::HashMap;

use knightsaber_engine::{DefaultPrompt, Role, custom_frame};
use knightsaber_llm::CallStep;
use knightsaber_ui::components::{
    Button, ButtonColor, ButtonSize, ButtonType, ButtonVariant, Card,
};
use knightsaber_ui::parts::{
    ActionButton, ButtonLink, Checkbox, EmptyState, Fold, FoldLook, FolderSearch, Overlay,
    PromptEditor, SwitchButton, TextField,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

pub(in crate::admin) use super::model_fields::Chosen;
use super::model_fields::{ModelFields, Offered};
use super::provider_parts::Note;
use super::settings::{Labeled, PageAlert};
use super::words;
use super::{counted, dollars};
use crate::admin::notice::{Done, Refusal};
use crate::knowledge::KnownRepo;
use crate::prompts::{self, CustomPrompt, MAX_NAME_CHARS, MAX_TEXT_CHARS};
use crate::providers::Provider;
use crate::runs::PromptCost;
use crate::settings::{MissingModel, Settings, StepModels, names};
use crate::steps::{self, StepGroup, Switching};

/// Before a custom prompt is deleted.
pub(in crate::admin) struct Question {
    pub id: i64,
    pub name: String,
}

pub(in crate::admin) struct ListPage {
    pub settings: Settings,
    pub missing: Vec<MissingModel>,
    /// Of the last 30 days, by the number of the prompt.
    pub costs: HashMap<i64, PromptCost>,
    pub known: Vec<KnownRepo>,
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
    pub question: Option<Question>,
}

impl<L: DataLoader> WebRenderSync<L> for ListPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            missing,
            costs,
            known,
            done,
            refusal,
            question,
        } = self;
        let custom = &settings.prompts.custom;
        let limits = prompts::limits();
        html_sync! {
            <div class="pb-stack-page" inert={question.is_some()}>
                <div class="pb-prompts-head">
                    <div class="pb-stack">
                        <h1 class="pb-title">"Prompts"</h1>
                        <p class="pb-lead">
                            "What each step tells its model. Changes apply to the next review."
                        </p>
                    </div>
                    {new_prompt()}
                </div>
                {for missing in missing {
                    PageAlert { text: &format!("{missing}."), is_error: false }.render(cx)?;
                }}
                <section class="pb-section" aria-labelledby="default-heading">
                    <h2 class="pb-heading" id="default-heading">"Default prompts"</h2>
                    <div class="pb-prompts pb-cut">
                        {for group in StepGroup::ALL {
                            Group { group, settings: &settings }.render(cx)?;
                        }}
                    </div>
                </section>
                <section class="pb-section" aria-labelledby="custom-heading">
                    <div class="pb-stack">
                        <h2 class="pb-heading" id="custom-heading">"Custom prompts"</h2>
                        <p class="pb-lead">
                            "Each active prompt adds a search and costs extra. " {limits}
                        </p>
                    </div>
                    {if custom.is_empty() {
                        EmptyState::<()> {
                            title: "No custom prompts yet",
                            description: "Write one to look for something of your own in every review.",
                            action: None,
                        }.render(cx)?;
                    } else {
                        html_sync! {
                            <ul class="pb-prompts pb-cut">
                                {for prompt in custom {
                                    CustomRow {
                                        prompt,
                                        known: &known,
                                        cost: costs.get(&prompt.id).copied(),
                                    }.render(cx)?;
                                }}
                            </ul>
                        }.render(cx)?;
                    }}
                </section>
            </div>
            {question}
            {Note { done, refusal: refusal.as_ref() }}
        }
        .render(cx)
    }
}

fn new_prompt() -> ButtonLink<'static, &'static str> {
    ButtonLink {
        href: "/prompts/new",
        children: "New prompt",
        ..ButtonLink::default()
    }
}

struct Group<'a> {
    group: StepGroup,
    settings: &'a Settings,
}

impl<L: DataLoader> WebRenderSync<L> for Group<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let title = self.group.title();
        html_sync! {
            <h3>{title}</h3>
            <ul aria-label={title}>
                {for step in self.group.steps() {
                    StepRow { step: *step, settings: self.settings }.render(cx)?;
                }}
            </ul>
        }
        .render(cx)
    }
}

struct StepRow<'a> {
    step: CallStep,
    settings: &'a Settings,
}

impl<L: DataLoader> WebRenderSync<L> for StepRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { step, settings } = self;
        let (id, name) = (step.name(), steps::name(step));
        let is_on = settings.is_on(step);
        let switching = steps::switching(step);
        let action = format!("/prompts/steps/{id}/switch");
        let page = format!("/prompts/steps/{id}");
        let (why, is_fixed) = match switching {
            Switching::Never(reason) => (Some(reason), true),
            Switching::Allowed(loss) => ((!is_on).then_some(loss), false),
        };
        let edit = format!("Edit {name}");
        html_sync! {
            <li class="pb-prompt is-step" data-off={(!is_on).then_some("true")}>
                <form method="post" action={action} data-inplace>
                    {SwitchButton {
                        is_on,
                        form: None,
                        name: "switch",
                        value: if is_on { "off" } else { "on" },
                        aria_label: name,
                        disabled: is_fixed,
                    }}
                </form>
                <div class="pb-prompt-name">
                    <b>
                        {name}
                        {settings.prompts.steps.contains_key(&step).then(|| html_sync! {
                            " " <em>"Edited"</em>
                        })}
                        {settings.has_new_default(step).then(|| html_sync! {
                            " " <em data-tone="warn">"New default"</em>
                        })}
                    </b>
                    <small>
                        {steps::does(step)}
                        {if let Some(why) = why {
                            let tone = (!is_fixed).then_some("warn");
                            html_sync! { ". " <span data-tone={tone}>{why}</span> }.render(cx)?;
                        }}
                    </small>
                </div>
                {ModelName(settings.models(step))}
                <div class="pb-prompt-acts">{edit_button(&page, &edit)}</div>
            </li>
        }
        .render(cx)
    }
}

fn edit_button<'a>(href: &'a str, label: &'a str) -> ButtonLink<'a, &'static str> {
    ButtonLink {
        href,
        size: Some(ButtonSize::Sm),
        color: Some(ButtonColor::Primary),
        variant: Some(ButtonVariant::Outline),
        aria_label: Some(label),
        children: "Edit",
    }
}

struct ModelName<'a>(&'a StepModels);

impl<L: DataLoader> WebRenderSync<L> for ModelName<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let first = self.0.first();
        let provider = first.provider().name();
        let backup = self.0.backup();
        html_sync! {
            <div class="pb-prompt-facts">
                <span>{first.model()}</span>
                <small>
                    {provider}
                    {backup.map(|backup| html_sync! { ", backup " {backup.model()} })}
                </small>
            </div>
        }
        .render(cx)
    }
}

struct CustomRow<'a> {
    prompt: &'a CustomPrompt,
    known: &'a [KnownRepo],
    cost: Option<PromptCost>,
}

/// More than this would make the row higher than the others.
const SHOWN_PATTERNS: usize = 2;

impl<L: DataLoader> WebRenderSync<L> for CustomRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let CustomPrompt {
            id,
            is_on,
            models,
            patterns,
            ..
        } = self.prompt;
        let name = words::name(&self.prompt.name);
        let page = format!("/prompts/custom/{id}");
        let (switch, delete) = (format!("{page}/switch"), format!("{page}/delete"));
        let (edit, remove) = (format!("Edit {name}"), format!("Delete {name}"));
        let files = match &patterns[..] {
            [] => "All files".to_owned(),
            all if all.len() <= SHOWN_PATTERNS => all.join(", "),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        };
        let all_files = patterns.join(", ");
        let repos = repo_names(self.prompt, self.known);
        let repos = if repos.is_empty() {
            "All repositories".to_owned()
        } else {
            names(&repos)
        };
        let state = if *is_on { "On" } else { "Off" };
        let cost = self.cost.map(|cost| {
            let reviews = counted(cost.reviews, "review", "reviews");
            format!(". {} for {reviews} in 30 days", dollars(cost.usd))
        });
        html_sync! {
            <li class="pb-prompt is-custom" data-off={(!is_on).then_some("true")}>
                <form method="post" action={switch} data-inplace>
                    {SwitchButton {
                        is_on: *is_on,
                        form: None,
                        name: "switch",
                        value: if *is_on { "off" } else { "on" },
                        aria_label: &name,
                        disabled: false,
                    }}
                </form>
                <div class="pb-prompt-name">
                    <b>{&*name}</b>
                    <small>{state} {cost}</small>
                </div>
                <div class="pb-prompt-facts">
                    <span title={all_files}>{files}</span>
                    <small>{repos}</small>
                </div>
                {ModelName(models)}
                <div class="pb-prompt-acts">
                    {edit_button(&page, &edit)}
                    {delete_button(&delete, Some(&remove), Some(ButtonSize::Sm))}
                </div>
            </li>
        }
        .render(cx)
    }
}

fn delete_button<'a>(
    href: &'a str,
    label: Option<&'a str>,
    size: Option<ButtonSize>,
) -> ButtonLink<'a, &'static str> {
    ButtonLink {
        href,
        size,
        color: Some(ButtonColor::Destructive),
        variant: Some(ButtonVariant::Outline),
        aria_label: label,
        children: "Delete",
    }
}

/// The repositories of a prompt under the names they have now.
fn repo_names(prompt: &CustomPrompt, known: &[KnownRepo]) -> Vec<String> {
    let repos = prompt.repos.iter();
    repos
        .map(|repo| {
            let now = known.iter().find(|known| known.repo_id == repo.id);
            now.map_or(&repo.name, |known| &known.repo).clone()
        })
        .collect()
}

const TITLE: &str = "question-title";

impl<L: DataLoader> WebRenderSync<L> for Question {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("/prompts/custom/{}/delete", self.id);
        let name = words::name(&self.name);
        Dialog {
            title: format!("Delete {name}?"),
            text: "It no longer runs in reviews. Its findings, costs and logs stay.",
            action: &action,
            back: "/prompts",
            children: main_button("Delete"),
        }
        .render(cx)
    }
}

/// A question before something is lost.
struct Dialog<'a, C> {
    title: String,
    text: &'static str,
    action: &'a str,
    back: &'a str,
    /// The button that does it, with what else the form has to send.
    children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Dialog<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Overlay {
            labelled_by: TITLE,
            is_danger: true,
            children: html_sync! {
                <header class="pb-dialog-head"><h2 id={TITLE}>{self.title}</h2></header>
                <div class="pb-dialog-body"><p class="pb-lead">{self.text}</p></div>
                <form class="pb-dialog-foot" method="post" action={self.action}>
                    <span class="pb-space"></span>
                    <span data-close>{quiet_link(self.back, "Cancel")}</span>
                    {self.children}
                </form>
            },
        }
        .render(cx)
    }
}

/// The red button of a question.
fn main_button(text: &'static str) -> Button<&'static str> {
    Button {
        button_type: ButtonType::Submit,
        color: Some(ButtonColor::Destructive),
        variant: Some(ButtonVariant::Solid),
        children: Some(text),
        ..Button::default()
    }
}

fn quiet_link<'a>(href: &'a str, text: &'static str) -> ButtonLink<'a, &'static str> {
    ButtonLink {
        href,
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        children: text,
        ..ButtonLink::default()
    }
}

/// What the form of a step shows, which after a mistake is what was typed.
#[derive(Default)]
pub(in crate::admin) struct StepForm {
    /// The state that it was made from.
    pub seen: String,
    pub text: String,
    pub is_shared: bool,
    pub chosen: Chosen,
    pub refusal: Option<Refusal>,
    /// The text that someone else has saved in the meantime.
    pub theirs: Option<String>,
}

impl StepForm {
    pub fn stored(settings: &Settings, step: CallStep) -> Self {
        Self {
            seen: settings.step_state(step),
            text: settings.step_text(step),
            chosen: Chosen::from(settings.models(step)),
            ..Self::default()
        }
    }
}

pub(in crate::admin) struct StepPage {
    pub settings: Settings,
    pub step: CallStep,
    pub default: &'static DefaultPrompt,
    pub providers: Vec<Provider>,
    pub form: StepForm,
    pub asks_reset: bool,
}

impl<L: DataLoader> WebRenderSync<L> for StepPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            step,
            default,
            providers,
            form,
            asks_reset,
        } = self;
        let name = steps::name(step);
        let page = format!("/prompts/steps/{}", step.name());
        let (reset, choose) = (format!("{page}/reset"), format!("{page}/default"));
        let is_on = settings.is_on(step);
        let note = match steps::switching(step) {
            Switching::Never(reason) => Some(reason),
            Switching::Allowed(loss) => (!is_on).then_some(loss),
        };
        let is_edited = settings.prompts.steps.contains_key(&step);
        let has_new_default = settings.has_new_default(step) && form.theirs.is_none();
        let offered = Offered::all(&providers);
        let others: Vec<_> = steps::all()
            .filter(|other| *other != step && Role::of(*other) == Role::of(step))
            .map(steps::name)
            .collect();
        html_sync! {
            <div class="pb-stack-page" inert={asks_reset}>
                <div class="pb-stack">
                    <a class="pb-back" href="/prompts">"Back to prompts"</a>
                    <h1 class="pb-title">{name}</h1>
                    <p class="pb-lead">{steps::does(step)} "." {note.map(|_| " ")} {note}</p>
                </div>
                {Problem { refusal: form.refusal.as_ref(), theirs: form.theirs.as_deref() }}
                {has_new_default.then(|| NewDefault { action: &choose, seen: &form.seen, text: default.guidance() })}
                <form class="pb-prompt-form" method="post" action={page.as_str()} data-guard={guard(form.refusal.is_some())}>
                    <input type="hidden" name="seen" value={form.seen.as_str()} />
                    {Card {
                        children: Some(html_sync! {
                            <div class="pb-grid-2">
                                {ModelFields { offered: &offered, chosen: &form.chosen }}
                            </div>
                            {(!others.is_empty()).then(|| Checkbox {
                                name: "shared",
                                checked: form.is_shared,
                                children: format!("Use these models for {} too", all_names(&others)),
                            })}
                        }),
                        ..Card::default()
                    }}
                    {PromptEditor {
                        id: "text",
                        name: "text",
                        label: "Prompt",
                        value: &form.text,
                        preview_url: "/prompts/preview",
                        invalid: matches!(form.refusal, Some(Refusal::Prompt(_))),
                        described_by: Some("text-limit"),
                    }}
                    {TextLimit}
                    {Fixed {
                        input: steps::input(step),
                        parts: [Some(default.fixed()), default.rules.map(|rules| rules.trim().to_owned())],
                        is_around: false,
                    }}
                    <div class="pb-form-end">
                        {save_button()}
                        {quiet_link("/prompts", "Cancel")}
                        {is_edited.then(|| html_sync! {
                            <span class="pb-space"></span>
                            {quiet_link(&reset, "Reset to default")}
                        })}
                    </div>
                </form>
            </div>
            {asks_reset.then(|| Dialog {
                title: format!("Reset {name}?"),
                text: "Your text is deleted and the default is used again. The models stay.",
                action: &choose,
                back: &page,
                children: html_sync! {
                    <input type="hidden" name="seen" value={form.seen.as_str()} />
                    <input type="hidden" name="choice" value="take" />
                    {main_button("Reset")}
                },
            })}
        }
        .render(cx)
    }
}

/// Every name, because the box decides about all of them.
fn all_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Tells the script to ask before unsaved text is left. After a mistake there is always some.
fn guard(has_unsaved: bool) -> &'static str {
    if has_unsaved { "unsaved" } else { "saved" }
}

fn save_button() -> Button<&'static str> {
    Button {
        button_type: ButtonType::Submit,
        children: Some("Save"),
        ..Button::default()
    }
}

struct TextLimit;

impl<L: DataLoader> WebRenderSync<L> for TextLimit {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let most = words::number(i64::try_from(MAX_TEXT_CHARS).unwrap_or(i64::MAX));
        html_sync! {
            <p class="pb-text-limit" id="text-limit">
                "Markdown. At most " {most} " characters."
            </p>
        }
        .render(cx)
    }
}

/// Why the form was not saved, and what someone else has written.
struct Problem<'a> {
    refusal: Option<&'a Refusal>,
    theirs: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for Problem<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Some(refusal) = self.refusal else {
            return Ok(());
        };
        PageAlert {
            text: &refusal.to_string(),
            is_error: true,
        }
        .render(cx)?;
        let Some(theirs) = self.theirs else {
            return Ok(());
        };
        Fold {
            id: Some("theirs"),
            look: FoldLook::Box,
            title: html_sync! { <b>"Show their text"</b> },
            children: html_sync! { <pre class="pb-prompt-text">{theirs}</pre> },
        }
        .render(cx)
    }
}

struct NewDefault<'a> {
    action: &'a str,
    seen: &'a str,
    text: String,
}

impl<L: DataLoader> WebRenderSync<L> for NewDefault<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-new-default" aria-label="New default">
                <p>
                    <b>"The default has changed."</b>
                    " Knightsaber comes with a new text for this step. Yours is still in use."
                </p>
                {Fold {
                    id: Some("new-default"),
                    look: FoldLook::Line,
                    title: html_sync! {
                        <b data-when="closed">"Show the new default"</b>
                        <b data-when="open">"Hide the new default"</b>
                    },
                    children: html_sync! { <pre class="pb-prompt-text">{self.text}</pre> },
                }}
                <form class="pb-answers" method="post" action={self.action}>
                    <input type="hidden" name="seen" value={self.seen} />
                    {ActionButton::new("choice", "take", "Take the new default")}
                    {ActionButton::new("choice", "keep", "Keep my text")}
                </form>
            </section>
        }
        .render(cx)
    }
}

/// The part of the instructions that always stays.
struct Fixed<const N: usize> {
    /// What the model gets to read, to follow "The model also gets".
    input: &'static str,
    parts: [Option<String>; N],
    /// The own text comes between the parts, not before them.
    is_around: bool,
}

impl<L: DataLoader, const N: usize> WebRenderSync<L> for Fixed<N> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-fixed pb-cut" aria-labelledby="fixed-title">
                <h2 id="fixed-title">"Always added, cannot be changed"</h2>
                <p>"The model also gets " {self.input} ", and the form its answer must have."</p>
                <div class="pb-fixed-text" tabindex="0" role="region" aria-labelledby="fixed-title">
                    {for (index, part) in self.parts.into_iter().enumerate() {
                        if index > 0 && self.is_around {
                            html_sync! { <p>"Your text comes here."</p> }.render(cx)?;
                        }
                        if let Some(part) = part {
                            html_sync! { <pre class="pb-prompt-text">{part}</pre> }.render(cx)?;
                        }
                    }}
                </div>
            </section>
        }
        .render(cx)
    }
}

/// What the form of a custom prompt shows, which after a mistake is what was typed.
#[derive(Default)]
pub(in crate::admin) struct CustomForm {
    pub seen: String,
    pub name: String,
    pub text: String,
    pub repos: Vec<String>,
    pub patterns: Vec<String>,
    pub chosen: Chosen,
    pub refusal: Option<Refusal>,
    pub theirs: Option<String>,
}

impl CustomForm {
    pub fn stored(prompt: &CustomPrompt, known: &[KnownRepo]) -> Self {
        Self {
            seen: prompt.state(),
            name: prompt.name.clone(),
            text: prompt.text.clone(),
            repos: repo_names(prompt, known),
            patterns: prompt.patterns.clone(),
            chosen: Chosen::from(&prompt.models),
            refusal: None,
            theirs: None,
        }
    }
}

pub(in crate::admin) struct CustomPage {
    /// Missing for a new one.
    pub id: Option<i64>,
    pub providers: Vec<Provider>,
    pub repos: Vec<KnownRepo>,
    pub form: CustomForm,
}

impl<L: DataLoader> WebRenderSync<L> for CustomPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            id,
            providers,
            repos,
            form,
        } = self;
        let action = id.map_or("/prompts/new".to_owned(), |id| {
            format!("/prompts/custom/{id}")
        });
        let delete = format!("{action}/delete");
        let title = match id {
            Some(_) if !form.name.trim().is_empty() => words::name(&form.name),
            Some(_) => "Edit prompt".into(),
            None => "New prompt".into(),
        };
        let offered = Offered::all(&providers);
        let known: Vec<String> = repos.into_iter().map(|repo| repo.repo).collect();
        let (head, limits) = custom_frame();
        let name_error = matches!(
            form.refusal,
            Some(
                Refusal::Prompt(prompts::InvalidPrompt::NoName | prompts::InvalidPrompt::LongName)
                    | Refusal::Refused(prompts::Refused::NameTaken)
            )
        );
        let text_error = matches!(
            form.refusal,
            Some(Refusal::Prompt(
                prompts::InvalidPrompt::NoText | prompts::InvalidPrompt::LongText(_)
            ))
        );
        html_sync! {
            <div class="pb-stack">
                <a class="pb-back" href="/prompts">"Back to prompts"</a>
                <h1 class="pb-title">{&*title}</h1>
                <p class="pb-lead">{prompts::limits()}</p>
            </div>
            {Problem { refusal: form.refusal.as_ref(), theirs: form.theirs.as_deref() }}
            <form class="pb-prompt-form" method="post" action={action.as_str()} data-guard={guard(form.refusal.is_some())}>
                <input type="hidden" name="seen" value={form.seen.as_str()} />
                {Card {
                    class: Some("pb-prompt-scope"),
                    children: Some(html_sync! {
                        <div class="pb-grid-3">
                            {Labeled {
                                id: "name",
                                label: "Name",
                                control: TextField {
                                    id: Some("name"),
                                    name: Some("name"),
                                    value: Some(&form.name),
                                    max_length: u32::try_from(MAX_NAME_CHARS).ok(),
                                    required: true,
                                    invalid: name_error,
                                    ..TextField::default()
                                },
                            }}
                            <div class="pb-pick">
                                {Labeled {
                                    id: "repos",
                                    label: "Repositories, empty for all",
                                    control: FolderSearch {
                                        id: "repos",
                                        name: "repos",
                                        picked: &form.repos,
                                        folders: &known,
                                        placeholder: "Search repositories",
                                        noun: ("repository", "repositories"),
                                        ..FolderSearch::default()
                                    },
                                }}
                                {(!form.repos.is_empty()).then_some(Clear { name: "clear_repos", what: "Remove these repositories" })}
                            </div>
                            <div class="pb-pick" data-folders="/prompts/folders">
                                {Labeled {
                                    id: "folders",
                                    label: "Folders or files, empty for all",
                                    control: FolderSearch {
                                        id: "folders",
                                        name: "folders",
                                        picked: &form.patterns,
                                        folders: &[],
                                        placeholder: "Search folders",
                                        ..FolderSearch::default()
                                    },
                                }}
                                {(!form.patterns.is_empty()).then_some(Clear { name: "clear_folders", what: "Remove these folders" })}
                            </div>
                        </div>
                        <div class="pb-grid-2">
                            {ModelFields { offered: &offered, chosen: &form.chosen }}
                        </div>
                    }),
                }}
                {PromptEditor {
                    id: "text",
                    name: "text",
                    label: "What should it look for?",
                    value: &form.text,
                    preview_url: "/prompts/preview",
                    invalid: text_error,
                    described_by: Some("text-limit"),
                }}
                {TextLimit}
                {Fixed {
                    input: steps::input(CallStep::Custom),
                    parts: [Some(head.to_owned()), Some(limits.to_owned())],
                    is_around: true,
                }}
                <div class="pb-form-end">
                    {save_button()}
                    {quiet_link("/prompts", "Cancel")}
                    {id.map(|_| html_sync! {
                        <span class="pb-space"></span>
                        {delete_button(&delete, None, None)}
                    })}
                </div>
            </form>
        }
        .render(cx)
    }
}

/// Without a script, a chip has no other way to go.
struct Clear {
    name: &'static str,
    what: &'static str,
}

impl<L: DataLoader> WebRenderSync<L> for Clear {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-no-script">
                {Checkbox { name: self.name, checked: false, children: self.what }}
            </div>
        }
        .render(cx)
    }
}

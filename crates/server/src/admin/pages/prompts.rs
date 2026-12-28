//! The forms to edit the prompt of a step and a custom prompt.

use knightsaber_engine::{DATA_PHRASES, DefaultPrompt, Role, says_text_is_data};
use knightsaber_llm::CallStep;
use knightsaber_ui::components::BadgeVariant;
use knightsaber_ui::parts::{ActionButton, Checkbox, Fold, FoldLook, PromptEditor};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use serde::{Deserialize, Serialize};

use super::agent_setup::{
    Explained, FilesField, FormEnd, NameField, OnOrOff, Problem, Reach, ReposField, entry_switch,
    guard, mark,
};
use super::columns::{
    DetailHead, Filter, Kind, Question, Row, RowSwitch, SmallBox, quiet_link, tag_of,
};
pub(in crate::admin) use super::model_fields::Chosen;
use super::model_fields::{ModelFields, Offered};
use super::settings::PageAlert;
use super::words;
use super::{counted, dollars};
use crate::admin::agent_setup::{self, PROMPTS, Repos, step_page};
use crate::admin::notice::Refusal;
use crate::draft::{Invalid, Refused};
use crate::picks;
use crate::prompts::{self, CustomPrompt, MAX_TEXT_CHARS};
use crate::providers::Provider;
use crate::repos::{ChosenRepos, KnownRepo};
use crate::runs::PromptCost;
use crate::settings::Settings;
use crate::steps::{self, StepGroup, Switching};

/// Deletes the version of a repository.
const USE_DEFAULT: &str = "Use Default Template";
const PREVIEW: &str = "/agent-setup/preview";

pub(in crate::admin) type Spot = agent_setup::Spot<Show>;

/// Which prompts the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Show {
    #[default]
    All,
    Review,
    Answers,
    Knowledge,
    Proof,
    Custom,
}

impl Show {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Review,
        Self::Answers,
        Self::Knowledge,
        Self::Proof,
        Self::Custom,
    ];

    /// Missing for those that are not about one kind of step.
    const fn group(self) -> Option<StepGroup> {
        match self {
            Self::All | Self::Custom => None,
            Self::Review => Some(StepGroup::Reviews),
            Self::Answers => Some(StepGroup::Answers),
            Self::Knowledge => Some(StepGroup::Knowledge),
            Self::Proof => Some(StepGroup::Proofs),
        }
    }

    fn name(self) -> &'static str {
        match self.group() {
            Some(group) => group.kind(),
            None if self == Self::Custom => "Custom",
            None => "All",
        }
    }

    /// The value in an address.
    pub const fn value(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Review => "review",
            Self::Answers => "answers",
            Self::Knowledge => "knowledge",
            Self::Proof => "proof",
            Self::Custom => "custom",
        }
    }

    pub fn has(self, group: StepGroup) -> bool {
        self == Self::All || self.group() == Some(group)
    }

    /// Custom prompts are a part of every review.
    pub const fn has_custom(self) -> bool {
        matches!(self, Self::All | Self::Review | Self::Custom)
    }
}

impl Spot {
    pub fn filters(self) -> Vec<Filter> {
        let filters = Show::ALL.map(|show| Filter {
            name: show.name(),
            count: None,
            href: Self { show, ..self }.at(PROMPTS),
            is_current: show == self.show,
        });
        filters.into()
    }

    /// The form for a new prompt. The list then shows it.
    pub fn new_page(self) -> String {
        let show = if self.show.has_custom() {
            self.show
        } else {
            Show::All
        };
        Self { show, ..self }.at(&format!("{PROMPTS}/new"))
    }
}

/// What a prompt is for, and who wrote it.
fn kinds(group: StepGroup, is_custom: bool) -> [Kind; 2] {
    [
        Kind {
            text: group.kind(),
            is_special: false,
        },
        Kind {
            text: if is_custom { "Custom" } else { "Default" },
            is_special: is_custom,
        },
    ]
}

/// Whether the text of a step is still the one that knightsaber comes with.
fn step_tag(settings: &Settings, step: CallStep) -> Option<(BadgeVariant, &'static str)> {
    if settings.has_new_default(step) {
        return Some((BadgeVariant::Warning, "New default"));
    }
    let is_edited = settings.prompts.steps.contains_key(&step);
    is_edited.then_some((BadgeVariant::Secondary, "Edited"))
}

/// Without any provider, the name of a model would look like a choice that somebody made.
fn shown_model<'a>(settings: &'a Settings, step: CallStep, providers: &[Provider]) -> &'a str {
    if providers.is_empty() {
        "No model yet"
    } else {
        settings.models(step).first().model()
    }
}

/// The rows of the steps of a group. With a repository, `settings` are what counts there.
pub(in crate::admin) fn step_rows(
    settings: &Settings,
    providers: &[Provider],
    group: StepGroup,
    current: Option<CallStep>,
    place: Spot,
) -> Vec<Row> {
    let rows = group.steps().iter().map(|step| {
        let page = step_page(*step);
        let is_version = settings.prompts.of_repo.contains(step);
        let versions = settings.prompts.versions.iter();
        let versions = versions.filter(|version| version.step == *step).count();
        let mark = match (place.repo, versions) {
            (Some(_), _) if is_version => "Only here".to_owned(),
            (Some(_), _) => "Common".to_owned(),
            (None, 0) => String::new(),
            (None, 1) => "1 own version".to_owned(),
            (None, count) => format!("{count} own versions"),
        };
        let is_always_on = matches!(steps::switching(*step), Switching::Never(_));
        Row {
            name: steps::name(*step).to_owned(),
            kinds: kinds(group, false).into(),
            mark,
            about: shown_model(settings, *step, providers).to_owned(),
            tag: step_tag(settings, *step),
            switch: Some(RowSwitch {
                action: place.at(&format!("{page}/switch")),
                is_on: settings.is_on(*step),
                // The common one would also switch the other repositories.
                is_fixed: is_always_on || (place.repo.is_some() && !is_version),
            }),
            is_current: current == Some(*step),
            href: place.at(&page),
            tick: None,
        }
    });
    rows.collect()
}

pub(in crate::admin) fn custom_page(id: i64) -> String {
    format!("{PROMPTS}/custom/{id}")
}

pub(in crate::admin) fn custom_row(
    prompt: &CustomPrompt,
    current: Option<i64>,
    repos: &Repos,
    place: Spot,
) -> Row {
    let page = custom_page(prompt.id);
    let about = if prompt.patterns.is_empty() {
        "All files".to_owned()
    } else {
        prompt.patterns.join(", ")
    };
    Row {
        name: words::name(&prompt.name).into_owned(),
        kinds: kinds(StepGroup::Reviews, true).into(),
        mark: mark(&prompt.repos, repos),
        about,
        switch: Some(entry_switch(
            &page,
            prompt.is_on,
            &prompt.repos,
            repos.place,
        )),
        is_current: current == Some(prompt.id),
        href: place.at(&page),
        ..Row::default()
    }
}

/// Before a custom prompt is deleted.
pub(in crate::admin) fn ask_delete(prompt: &CustomPrompt, place: Spot) -> Question {
    let page = custom_page(prompt.id);
    Question {
        title: format!("Delete {}?", words::name(&prompt.name)),
        text: "It no longer runs in reviews. Its findings, costs and logs stay.".into(),
        is_danger: true,
        button: "Delete",
        action: place.at(&format!("{page}/delete")),
        back: place.at(&page),
        fields: Vec::new(),
    }
}

/// Before the own text of a step is deleted.
pub(in crate::admin) fn ask_reset(settings: &Settings, step: CallStep, place: Spot) -> Question {
    let page = step_page(step);
    Question {
        title: format!("Reset {}?", steps::name(step)),
        text: "Your text is deleted and the default is used again. The models stay.".into(),
        is_danger: true,
        button: "Reset",
        action: place.at(&format!("{page}/default")),
        back: place.at(&page),
        fields: vec![
            ("seen", settings.version_state(None, step)),
            ("choice", "take".to_owned()),
        ],
    }
}

/// Before the version of a repository is deleted. `settings` are the common ones.
pub(in crate::admin) fn ask_common(settings: &Settings, step: CallStep, place: Spot) -> Question {
    let page = step_page(step);
    Question {
        title: format!("{USE_DEFAULT} for {}?", steps::name(step)),
        text: if settings.prompts.steps.contains_key(&step) {
            "This repository then uses the version for all repositories, which was edited."
        } else {
            "This repository then uses the version for all repositories."
        }
        .into(),
        is_danger: true,
        button: USE_DEFAULT,
        action: place.at(&format!("{page}/common")),
        back: place.at(&page),
        fields: Vec::new(),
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
    /// How many rules from the guides are new in the text, when some were picked for it.
    pub picked: Option<usize>,
}

impl StepForm {
    /// `seen` is the state of the version that the form is about.
    pub fn stored(settings: &Settings, step: CallStep, seen: String) -> Self {
        Self {
            seen,
            text: settings.step_text(step),
            chosen: Chosen::from(settings.models(step)),
            ..Self::default()
        }
    }

    /// Puts rules from the guides into the text, which nobody has saved yet.
    pub fn pick(&mut self, ids: &str) {
        self.picked = pick(&mut self.text, ids);
    }
}

fn pick(text: &mut String, ids: &str) -> Option<usize> {
    let rules = picks::read(ids);
    if rules.is_empty() {
        return None;
    }
    let (with, count) = picks::add(text, &rules);
    *text = with;
    Some(count)
}

/// Says what became of the rules that were picked on the page Guides.
fn picked_note(picked: Option<usize>) -> Option<PageAlert<'static>> {
    let text = match picked? {
        0 => "The rules that you picked are in this text already.",
        1 => "The rule that you picked is in the text. It counts once you save.",
        _ => "The rules that you picked are in the text. They count once you save.",
    };
    Some(PageAlert {
        text,
        is_error: false,
    })
}

/// Which version of a prompt a page shows.
pub(in crate::admin) enum Version {
    /// The common one, seen from all repositories. Those with a version of their own are listed.
    Common { others: Vec<(String, i64)> },
    /// The common one, seen from a repository that has none.
    CommonIn,
    /// The one of a repository, which is not stored before it is saved.
    Of { repo: String, is_new: bool },
}

pub(in crate::admin) struct StepDetail {
    /// With a repository, what counts there.
    pub settings: Settings,
    pub version: Version,
    pub place: Spot,
    pub step: CallStep,
    pub default: &'static DefaultPrompt,
    pub providers: Vec<Provider>,
    pub form: StepForm,
}

impl<L: DataLoader> WebRenderSync<L> for StepDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            version,
            place,
            step,
            default,
            providers,
            form,
        } = self;
        let page = step_page(step);
        let below = |name| place.at(&format!("{page}/{name}"));
        let choose = below("default");
        let action = place.at(&page);
        let is_on = settings.is_on(step);
        let on_or_off = if is_on { "On" } else { "Off" };
        let (state, note) = match steps::switching(step) {
            Switching::Never(reason) if reason.starts_with("Always on") => {
                ("Always on", Some(reason))
            }
            Switching::Never(reason) => (on_or_off, Some(reason)),
            Switching::Allowed(loss) => (on_or_off, (!is_on).then_some(loss)),
        };
        let is_edited = settings.prompts.steps.contains_key(&step);
        let (is_version, is_new) = match version {
            Version::Of { is_new, .. } => (true, is_new),
            _ => (false, false),
        };
        let last = match version {
            Version::Of { is_new: false, .. } => Some((USE_DEFAULT, below("common"))),
            Version::Of { .. } => None,
            _ => is_edited.then(|| ("Reset to default", below("reset"))),
        };
        let has_new_default = settings.has_new_default(step) && form.theirs.is_none() && !is_new;
        let offered = Offered::all(&providers);
        let others: Vec<_> = steps::all()
            .filter(|other| *other != step && Role::of(*other) == Role::of(step))
            .collect();
        // The title says so already.
        let note = note.map(|note| {
            note.trim_start_matches("Always on. ")
                .trim_start_matches("Off. ")
        });
        let target = format!("{action}#detail");
        html_sync! {
            {DetailHead {
                title: steps::name(step),
                children: html_sync! {
                    {step_tag(&settings, step).map(|(variant, text)| tag_of(variant, text))}
                    {for kind in kinds(StepGroup::of(step), false) { kind.render(cx)?; }}
                    {OnOrOff(state)}
                },
            }}
            <p class="tc-quiet" id="about" data-swap>{steps::does(step)} "." {note.map(|_| " ")} {note}</p>
            {VersionLine { version: &version, make: &below("version"), page: &page, place }}
            {Problem { refusal: form.refusal.as_ref(), theirs: form.theirs.as_deref() }}
            {picked_note(form.picked)}
            {has_new_default.then(|| NewDefault { action: &choose, seen: &form.seen, text: default.text })}
            <form class="tc-form" method="post" action={target} data-guard={guard(form.refusal.is_some() || form.picked > Some(0))}>
                <input type="hidden" name="seen" value={form.seen.as_str()} />
                {is_version.then(|| html_sync! { <input type="hidden" name="version" value="repo" /> })}
                {ModelFields { offered: &offered, chosen: &form.chosen }}
                {(!is_version).then(|| ShareModels {
                    others: &others,
                    settings: &settings,
                    providers: &providers,
                    checked: form.is_shared,
                })}
                {PromptEditor {
                    id: "text",
                    name: "text",
                    label: "Prompt",
                    value: &form.text,
                    preview_url: PREVIEW,
                    invalid: matches!(form.refusal, Some(Refusal::Invalid(_))),
                    described_by: Some("text-limit"),
                }}
                {BelowEditor { step, text: &form.text }}
                {FormEnd {
                    cancel: &action,
                    last: last.as_ref().map(|(text, href)| (*text, href.as_str())),
                }}
            </form>
        }
        .render(cx)
    }
}

/// Says for which repositories this version of a prompt is, so that nobody changes others by mistake.
struct VersionLine<'a> {
    version: &'a Version,
    /// The form for a version of this repository.
    make: &'a str,
    page: &'a str,
    place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for VersionLine<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self.version {
            Version::Common { others } if others.is_empty() => Ok(()),
            Version::Common { others } => html_sync! {
                <p class="tc-quiet">
                    "These repositories have their own version:"
                    {for (repo, id) in others {
                        let page = Spot { repo: Some(*id), ..self.place }.at(self.page);
                        html_sync! { " " <a class="pb-link" href={page}>{repo.as_str()}</a> }.render(cx)?;
                    }}
                </p>
            }
            .render(cx),
            Version::CommonIn => html_sync! {
                <div class="tc-version">
                    <p class="tc-quiet">"The version for all repositories. Changes here count for each of them."</p>
                    {quiet_link(self.make, "Make a version for this repository")}
                </div>
            }
            .render(cx),
            Version::Of { repo, is_new } => html_sync! {
                <p class="tc-quiet">
                    "Only for " {repo.as_str()} ". "
                    {if *is_new {
                        "Save it to use it there."
                    } else {
                        "The version for all repositories does not count there."
                    }}
                </p>
            }
            .render(cx),
        }
    }
}

/// The box that also gives the chosen models to the steps that usually have the same ones.
struct ShareModels<'a> {
    others: &'a [CallStep],
    settings: &'a Settings,
    providers: &'a [Provider],
    checked: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ShareModels<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let label = match self.others {
            [] => return Ok(()),
            [one] => format!("Also use for {}", steps::name(*one)),
            [one, two] => format!(
                "Also use for {} and {}",
                steps::name(*one),
                steps::name(*two)
            ),
            many => format!("Also use for {} similar prompts", many.len()),
        };
        html_sync! {
            <div class="tc-shared">
                {Checkbox { name: "shared", checked: self.checked, children: label }}
                {(self.others.len() > 2).then(|| Fold {
                    id: Some("similar"),
                    look: FoldLook::Button,
                    title: html_sync! {
                        <span data-when="closed">"Show list"</span>
                        <span data-when="open">"Hide list"</span>
                    },
                    children: SimilarPrompts { steps: self.others, settings: self.settings, providers: self.providers },
                })}
            </div>
        }
        .render(cx)
    }
}

/// The prompts that the box is about, with the models that it would replace.
struct SimilarPrompts<'a> {
    steps: &'a [CallStep],
    settings: &'a Settings,
    providers: &'a [Provider],
}

impl<L: DataLoader> WebRenderSync<L> for SimilarPrompts<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <ul class="tc-box tc-similar pb-cut" aria-label="Similar prompts">
                {for step in self.steps {
                    let model = shown_model(self.settings, *step, self.providers);
                    html_sync! {
                        <li>{steps::name(*step)}<small>{model}</small></li>
                    }.render(cx)?;
                }}
            </ul>
        }
        .render(cx)
    }
}

/// What stands below the editor of a prompt.
struct BelowEditor<'a> {
    step: CallStep,
    text: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for BelowEditor<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let most = words::number(i64::try_from(MAX_TEXT_CHARS).unwrap_or(i64::MAX));
        let phrases = DATA_PHRASES.join("|");
        let warning = match StepGroup::of(self.step) {
            StepGroup::Knowledge => {
                "This prompt no longer says that the text of a repository is only data. A file \
                 could then influence what is read from it."
            }
            StepGroup::Answers => {
                "This prompt no longer says that comments and code are only data. A comment could \
                 then talk a finding away."
            }
            StepGroup::Reviews | StepGroup::Proofs => {
                "This prompt no longer says that pull request text is only data. A pull request \
                 could then influence its own review."
            }
        };
        html_sync! {
            <div class="pb-text-limit">
                <p id="text-limit">"Markdown. At most " {most} " characters."</p>
                <p>"The model also gets " {steps::input(self.step)} ", and the form its answer must have."</p>
                // The script shows and hides it while someone types.
                <p
                    class="pb-text-warning"
                    data-unless={phrases.as_str()}
                    hidden={says_text_is_data(self.text)}
                >
                    {warning}
                </p>
            </div>
        }
        .render(cx)
    }
}

struct NewDefault<'a> {
    action: &'a str,
    seen: &'a str,
    text: &'static str,
}

impl<L: DataLoader> WebRenderSync<L> for NewDefault<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-new-default" aria-label="New default">
                <p>
                    <b>"The default has changed."</b>
                    " knightsaber comes with a new text for this step. Yours is still in use."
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
    pub picked: Option<usize>,
}

impl CustomForm {
    pub fn pick(&mut self, ids: &str) {
        self.picked = pick(&mut self.text, ids);
    }

    pub fn stored(prompt: &CustomPrompt, known: &[KnownRepo]) -> Self {
        Self {
            seen: prompt.state(),
            name: prompt.name.clone(),
            text: prompt.text.clone(),
            repos: prompt.repos.names(known),
            patterns: prompt.patterns.clone(),
            chosen: Chosen::from(&prompt.models),
            refusal: None,
            theirs: None,
            picked: None,
        }
    }
}

pub(in crate::admin) struct CustomDetail {
    /// Missing for a new one.
    pub id: Option<i64>,
    pub is_on: bool,
    pub reach: ChosenRepos,
    pub providers: Vec<Provider>,
    pub repos: Repos,
    pub place: Spot,
    pub form: CustomForm,
    /// Of the last 30 days.
    pub cost: Option<PromptCost>,
}

impl<L: DataLoader> WebRenderSync<L> for CustomDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            id,
            is_on,
            reach,
            providers,
            repos,
            place,
            form,
            cost,
        } = self;
        let page = id.map_or(format!("{PROMPTS}/new"), custom_page);
        let (action, delete) = (place.at(&page), place.at(&format!("{page}/delete")));
        let overview = place.at(PROMPTS);
        let title = match id {
            Some(_) if !form.name.trim().is_empty() => words::name(&form.name),
            Some(_) => "Edit prompt".into(),
            None => "New prompt".into(),
        };
        let offered = Offered::all(&providers);
        let refusal = form.refusal.as_ref();
        let name_error = matches!(
            refusal,
            Some(
                Refusal::Invalid(Invalid::NoName | Invalid::LongName)
                    | Refusal::Refused(_, Refused::NameTaken)
            )
        );
        let text_error = matches!(
            refusal,
            Some(Refusal::Invalid(
                Invalid::NoText(_) | Invalid::NoWish | Invalid::LongText { .. }
            ))
        );
        let cancel = if id.is_some() {
            action.as_str()
        } else {
            overview.as_str()
        };
        let target = format!("{action}#detail");
        html_sync! {
            {DetailHead {
                title: &title,
                children: html_sync! {
                    {for kind in kinds(StepGroup::Reviews, true) { kind.render(cx)?; }}
                    {id.map(|_| OnOrOff(if is_on { "On" } else { "Off" }))}
                },
            }}
            {id.map(|_| Reach { repos: &reach, place: place.seen() })}
            <p class="tc-quiet">{prompts::limits()}</p>
            {Problem { refusal, theirs: form.theirs.as_deref() }}
            {picked_note(form.picked)}
            <form class="tc-form" method="post" action={target} data-guard={guard(form.refusal.is_some() || form.picked > Some(0))}>
                <input type="hidden" name="seen" value={form.seen.as_str()} />
                {NameField { label: "Name", value: &form.name, placeholder: "", invalid: name_error }}
                {ReposField {
                    known: &repos.known,
                    picked: &form.repos,
                    invalid: matches!(refusal, Some(Refusal::Invalid(Invalid::UnknownRepo(_) | Invalid::TooManyRepos(_)))),
                }}
                {FilesField {
                    label: "Folders or files, empty for all",
                    picked: &form.patterns,
                    invalid: matches!(refusal, Some(Refusal::Invalid(Invalid::BadPattern(_) | Invalid::TooManyPatterns))),
                }}
                {ModelFields { offered: &offered, chosen: &form.chosen }}
                {PromptEditor {
                    id: "text",
                    name: "text",
                    label: "Prompt",
                    value: &form.text,
                    preview_url: PREVIEW,
                    invalid: text_error,
                    described_by: Some("text-limit"),
                }}
                {BelowEditor { step: CallStep::Custom, text: &form.text }}
                {FormEnd { cancel, last: id.map(|_| ("Delete", delete.as_str())) }}
            </form>
            {id.map(|_| {
                let text = match cost {
                    Some(cost) => format!(
                        "{} in {}",
                        dollars(cost.usd),
                        counted(cost.reviews, "review", "reviews")
                    ),
                    None => "It has not run yet.".to_owned(),
                };
                SmallBox { title: "Last 30 days", children: html_sync! { <p class="tc-quiet">{text}</p> } }
            })}
        }
        .render(cx)
    }
}

/// The right side of the page.
pub(in crate::admin) enum PromptDetail {
    Step(Box<StepDetail>),
    Custom(Box<CustomDetail>),
    Explained(Explained),
}

impl<L: DataLoader> WebRenderSync<L> for PromptDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self {
            Self::Step(detail) => detail.render(cx),
            Self::Custom(detail) => detail.render(cx),
            Self::Explained(detail) => detail.render(cx),
        }
    }
}

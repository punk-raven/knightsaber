//! The settings, one part at a time.

use knightsaber_engine::DocChecks;
use knightsaber_llm::{GatewayKind, SUGGESTED_EMBEDDINGS};
use knightsaber_ui::components::{
    Alert, AlertDescription, AlertVariant, ButtonColor, ButtonSize, ButtonVariant, Field,
    FieldLabel, TableCell, TableRow,
};
use knightsaber_ui::icons;
use knightsaber_ui::parts::{
    ActionButton, AmountStepper, AmountUnit, ButtonLink, Column, FramedTable, FullRow, PhoneLabel,
    SwitchButton, TextArea, TextField, TextKind, ValueGroup, ValueOption, ValueSelect,
};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::agent_setup::ReposField;
use super::columns::{Columns, DetailHead, Group, List, Row, Setting, Told};
use super::finding::tag;
use super::github::GitHubSection;
use super::model_fields::value_of;
use super::provider_parts::{
    ConfirmData, DataPromise, KeepsDataTag, Meter, PriceText, SaveWithoutScript, UsedBy, tile,
};
use super::{amount, dollars, link_button, main_button, quiet_link};
use crate::admin::agent_setup::PROMPTS;
use crate::admin::notice::NO_SECRET;
use crate::admin::settings::{HIGHEST_PROOF_USD, LOWEST_PROOF_USD, Section};
use crate::memory::ByMeaning;
use crate::proofs::{AutomaticProofs, ProofSettings, RunnerChoice};
use crate::providers::{KeySource, Model, Names, Provider};
use crate::repos::KnownRepo;
use crate::scans::ScanSettings;
use crate::settings::{AnswersMode, BY_MEANING, Limits, MemorySettings, Mode, Settings};
use crate::spending::{ModelSpending, ProviderSpending};

pub(in crate::admin) struct SettingsPage<D = ()> {
    pub section: Section,
    pub content: SectionContent,
    /// What cannot run for want of a model.
    pub alerts: Vec<String>,
    pub told: Told,
    /// Lies above the page.
    pub dialog: Option<D>,
}

/// The part of the settings that is shown.
pub(in crate::admin) enum SectionContent {
    Reviews(ReviewSettings),
    Automation(AutomationSettings),
    ProofsAndRules(ProofAndRuleSettings),
    Memory(MemoryPage),
    Spending(SpendingSettings),
    Providers(Box<ProviderList>),
    GitHub(GitHubSection),
}

impl<L: DataLoader> WebRenderSync<L> for SectionContent {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self {
            Self::Reviews(content) => content.render(cx),
            Self::Automation(content) => content.render(cx),
            Self::ProofsAndRules(content) => content.render(cx),
            Self::Memory(content) => content.render(cx),
            Self::Spending(content) => content.render(cx),
            Self::Providers(content) => content.render(cx),
            Self::GitHub(content) => content.render(cx),
        }
    }
}

impl<L: DataLoader, D: WebRenderSync<L>> WebRenderSync<L> for SettingsPage<D> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let rows = Section::ALL.map(|section| Row {
            href: section.page().to_owned(),
            name: section.title().to_owned(),
            is_current: section == self.section,
            ..Row::default()
        });
        html_sync! {
            {Columns {
                title: "Settings",
                actions: (),
                alerts: self.alerts,
                select: None,
                list_id: "settings",
                list: List {
                    groups: vec![Group { rows: rows.into(), ..Group::default() }],
                    is_menu: true,
                    ..List::default()
                },
                detail: self.content,
                is_covered: self.dialog.is_some(),
            }}
            {self.dialog}
            {self.told}
        }
        .render(cx)
    }
}

/// What an App from before there were answers still needs.
pub(super) const MISSES_REPLIES: &str = "Your GitHub App does not report replies yet, so an answer \
     can take up to an hour. On GitHub, open the App, then Permissions & events, and tick \
     \"Pull request review comment\". No new permission is needed.";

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

/// What reviews do, and whether anyone sees it.
pub(in crate::admin) struct ReviewSettings {
    pub mode: Mode,
    /// Whether to ask before reviews are posted from now on.
    pub asks_live: bool,
    /// Whether reviews only start when someone asks.
    pub is_manual: bool,
    pub answers: AnswersMode,
    /// Whether to ask before replies are answered on GitHub from now on.
    pub asks_live_answers: bool,
    /// Whether GitHub does not tell the App about replies.
    pub misses_replies: bool,
    pub docs: DocChecks,
    pub shows_callers: bool,
    pub finds_copies: bool,
    pub looks_up: bool,
    pub checks_ticket: bool,
    pub scans: ScanSettings,
    /// Whether the program for code patterns is on this server.
    pub has_opengrep: bool,
    /// The same for setup files.
    pub has_trivy: bool,
    /// The names in the field, one on each line. They can differ from what is saved.
    pub private_packages: String,
    pub has_bad_names: bool,
    /// The same for the files that no model reads.
    pub ignored_paths: String,
    pub has_bad_paths: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ReviewSettings {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_live = self.mode == Mode::Live;
        let page = Section::Reviews.page();
        html_sync! {
            {DetailHead { title: "Reviews", children: () }}
            <form class="tc-choices" method="post" action="/settings/mode" data-inplace>
                {ModeButton {
                    value: "silent",
                    name: "Silent",
                    about: "Reviews are saved here. Nothing is posted.",
                    is_chosen: !is_live,
                }}
                {ModeButton {
                    value: "live",
                    name: "Live",
                    about: "Findings are posted on pull requests.",
                    is_chosen: is_live,
                }}
            </form>
            {(self.asks_live && !is_live).then(|| html_sync! {
                <form class="pb-ask" method="post" action="/settings/mode" role="alert" data-inplace>
                    <span>
                        {if self.is_manual {
                            "knightsaber will post every review that someone starts from now on."
                        } else {
                            "knightsaber will post on every new pull request from now on."
                        }}
                    </span>
                    {ActionButton {
                        color: Some(ButtonColor::Primary),
                        variant: Some(ButtonVariant::Solid),
                        ..ActionButton::new("mode", "live_for_sure", "Go live")
                    }}
                    {quiet_link(page, "Cancel")}
                </form>
            })}
            {AnswersChoice {
                mode: self.answers,
                asks_live: self.asks_live_answers,
                is_review_live: is_live,
                misses_replies: self.misses_replies,
            }}
            <div>
                {Check {
                    name: "rules",
                    label: "Check changed rules",
                    about: "Compares new rules in files such as AGENTS.md with the code.",
                    is_on: self.docs.rules,
                }}
                {Check {
                    name: "comments",
                    label: "Check comments",
                    about: "Finds comments and docstrings that no longer fit their code.",
                    is_on: self.docs.comments,
                }}
                {Check {
                    name: "callers",
                    label: "Look at callers",
                    about: "Shows the bug search who uses the changed code. Still being tested.",
                    is_on: self.shows_callers,
                }}
                {Check {
                    name: "copies",
                    label: "Look for copies",
                    about: "Tells the bug search about functions built like a changed one that were \
                            left alone. Costs no extra call. Still being tested.",
                    is_on: self.finds_copies,
                }}
                {Check {
                    name: "lookups",
                    label: "Look up unclear findings",
                    about: "Lets the check read more of the repository. Costs up to two more model \
                            calls for each part of a change. Still being tested.",
                    is_on: self.looks_up,
                }}
                {Check {
                    name: "ticket",
                    label: "Check the ticket",
                    about: "Compares the change with the linked GitHub issue. Costs one more model call.",
                    is_on: self.checks_ticket,
                }}
                {Check {
                    name: "secrets",
                    label: "Check for secrets",
                    about: "Finds keys and passwords in new code. Nothing leaves this server.",
                    is_on: self.scans.secrets,
                }}
                {Check {
                    name: "shortcuts",
                    label: "Check for shortcuts",
                    about: "Finds skipped or removed tests, loosened builds and \
                            unfinished code, as AI agents leave them. Nothing leaves this server.",
                    is_on: self.scans.shortcuts,
                }}
                {ProgramCheck {
                    check: Check {
                        name: "patterns",
                        label: "Check code patterns",
                        about: "Finds insecure code with Opengrep. Nothing leaves this server.",
                        is_on: self.scans.patterns,
                    },
                    is_installed: self.has_opengrep,
                }}
                {ProgramCheck {
                    check: Check {
                        name: "setup",
                        label: "Check setup files",
                        about: "Finds insecure settings in Dockerfiles, Kubernetes and Terraform \
                                with Trivy. Nothing leaves this server.",
                        is_on: self.scans.setup,
                    },
                    is_installed: self.has_trivy,
                }}
                {Check {
                    name: "packages",
                    label: "Check packages",
                    about: "Finds known security holes. Sends package names and versions to osv.dev.",
                    is_on: self.scans.packages,
                }}
                {Check {
                    name: "names",
                    label: "Check package names",
                    about: "Finds new packages that do not exist, as AI tools invent them. Sends \
                            package names and versions to npm, PyPI and crates.io.",
                    is_on: self.scans.names,
                }}
                {LineList {
                    id: "private-packages",
                    about_id: "private-packages-about",
                    action: "/settings/private-packages",
                    name: "names",
                    label: "Private packages",
                    about: "Their names are never sent. Write one on each line, such as @acme/*.",
                    lines: &self.private_packages,
                    is_bad: self.has_bad_names,
                }}
                {LineList {
                    id: "ignored-paths",
                    about_id: "ignored-paths-about",
                    action: "/settings/ignored-paths",
                    name: "paths",
                    label: "Files to leave out",
                    about: "No model reviews them, in any repository. The checks for secrets and \
                            packages still do. Write one folder or pattern on each line, such as \
                            gen/** or *.pb.go.",
                    lines: &self.ignored_paths,
                    is_bad: self.has_bad_paths,
                }}
            </div>
        }
        .render(cx)
    }
}

/// Whether replies to findings get an answer, and who sees it.
struct AnswersChoice {
    mode: AnswersMode,
    asks_live: bool,
    is_review_live: bool,
    misses_replies: bool,
}

impl<L: DataLoader> WebRenderSync<L> for AnswersChoice {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            mode,
            asks_live,
            is_review_live,
            misses_replies,
        } = self;
        html_sync! {
            <h3 id="answers">"Answers to comments"</h3>
            <form
                class="tc-choices is-three"
                method="post"
                action="/settings/answers"
                aria-labelledby="answers"
                data-inplace
            >
                {ModeButton {
                    value: "off",
                    name: "Off",
                    about: "Replies to findings are not read.",
                    is_chosen: mode == AnswersMode::Off,
                }}
                {ModeButton {
                    value: "silent",
                    name: "Silent",
                    about: "Answers are saved with the review. Nothing is posted.",
                    is_chosen: mode == AnswersMode::Silent,
                }}
                {ModeButton {
                    value: "live",
                    name: "Live",
                    about: "Answers are posted, and people can drop findings.",
                    is_chosen: mode == AnswersMode::Live,
                }}
            </form>
            {(asks_live && mode != AnswersMode::Live).then(|| html_sync! {
                <form class="pb-ask" method="post" action="/settings/answers" role="alert" data-inplace>
                    <span>"knightsaber will answer people with write access from now on."</span>
                    {ActionButton {
                        color: Some(ButtonColor::Primary),
                        variant: Some(ButtonVariant::Solid),
                        ..ActionButton::new("mode", "live_for_sure", "Go live")
                    }}
                    {quiet_link(Section::Reviews.page(), "Cancel")}
                </form>
            })}
            {(mode == AnswersMode::Live && !is_review_live).then(|| html_sync! {
                <p class="tc-quiet">"While reviews are silent, answers are not posted either."</p>
            })}
            {misses_replies.then_some(PageAlert { text: MISSES_REPLIES, is_error: false })}
        }
        .render(cx)
    }
}

/// A list to write, with one entry on each line.
struct LineList<'a> {
    id: &'static str,
    about_id: &'static str,
    action: &'static str,
    name: &'static str,
    label: &'static str,
    about: &'static str,
    lines: &'a str,
    is_bad: bool,
}

impl<L: DataLoader> WebRenderSync<L> for LineList<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <form class="tc-lines" method="post" action={self.action} data-inplace>
                <label for={self.id}>{self.label}</label>
                <p id={self.about_id}>{self.about}</p>
                {TextArea {
                    id: Some(self.id),
                    name: Some(self.name),
                    value: self.lines,
                    invalid: self.is_bad,
                    described_by: Some(self.about_id),
                    ..TextArea::default()
                }}
                {main_button("Save")}
            </form>
        }
        .render(cx)
    }
}

struct ModeButton {
    value: &'static str,
    name: &'static str,
    about: &'static str,
    is_chosen: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ModeButton {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let pressed = self.is_chosen.to_string();
        html_sync! {
            <button
                class="tc-choice pb-cut"
                type="submit"
                name="mode"
                value={self.value}
                aria-pressed={pressed}
            >
                <b>{self.name}</b>
                <small>{self.about}</small>
            </button>
        }
        .render(cx)
    }
}

struct Check {
    name: &'static str,
    label: &'static str,
    about: &'static str,
    is_on: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Check {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            name,
            label,
            about,
            is_on,
        } = self;
        Setting {
            name: label,
            about,
            control: SwitchForm {
                action: "/settings/checks",
                name,
                label,
                is_on,
            },
        }
        .render(cx)
    }
}

/// A check that needs a program from elsewhere.
struct ProgramCheck {
    check: Check,
    is_installed: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ProgramCheck {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            check,
            is_installed,
        } = self;
        if is_installed {
            check.render(cx)
        } else if check.is_on {
            // It can still be switched off.
            let about = "Not installed, so it does not run. The README says how to add it.";
            Check { about, ..check }.render(cx)
        } else {
            Setting {
                name: check.label,
                about: check.about,
                control: tag("Not installed"),
            }
            .render(cx)
        }
    }
}

/// A switch that is saved as soon as it is pressed.
struct SwitchForm {
    action: &'static str,
    name: &'static str,
    label: &'static str,
    is_on: bool,
}

impl<L: DataLoader> WebRenderSync<L> for SwitchForm {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <form method="post" action={self.action} data-inplace>
                {SwitchButton {
                    is_on: self.is_on,
                    form: None,
                    name: self.name,
                    value: if self.is_on { "false" } else { "true" },
                    aria_label: self.label,
                    disabled: false,
                }}
            </form>
        }
        .render(cx)
    }
}

fn stepper<'a>(id: &'static str, label: &'static str, value: &'a str) -> AmountStepper<'a> {
    AmountStepper {
        id,
        name: id,
        label,
        value,
        unit: AmountUnit::Dollars,
        min: Limits::LOWEST_USD,
        max: Limits::HIGHEST_USD,
        autofocus: false,
    }
}

/// What starts by itself, and what only starts when someone asks.
pub(in crate::admin) struct AutomationSettings {
    pub reviews_are_manual: bool,
    pub proofs: AutomaticProofs,
    /// The repositories to choose from.
    pub known: Vec<KnownRepo>,
}

impl<L: DataLoader> WebRenderSync<L> for AutomationSettings {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            reviews_are_manual,
            proofs,
            known,
        } = self;
        let a_day = proofs.a_day.to_string();
        let picked = proofs.repos.names(&known);
        html_sync! {
            {DetailHead { title: "Automation", children: () }}
            <h3 id="review-start">"Reviews"</h3>
            {StartForm {
                action: "/settings/automatic-reviews",
                labelled_by: "review-start",
                is_automatic: !reviews_are_manual,
                automatic: "New pull requests and pushes are reviewed at once.",
                manual: "Comment /review on the pull request, or start one under Reviews.",
            }}
            {reviews_are_manual.then(|| html_sync! {
                <p class="tc-quiet">
                    "New pull requests wait under "
                    <a class="pb-link" href="/reviews">"Reviews"</a>
                    " and cost nothing. After you go back to Automatic, they wait until the next push."
                </p>
            })}
            <h3 id="proof-start">"Proofs"</h3>
            {StartForm {
                action: "/settings/automatic-proofs",
                labelled_by: "proof-start",
                is_automatic: proofs.is_on,
                automatic: "After the review, when code that runs has changed. Each one costs money.",
                manual: "Comment /prove on the pull request, or press \"Start a proof\" on its review.",
            }}
            {(proofs.is_on && reviews_are_manual).then(|| html_sync! {
                <p class="tc-quiet">
                    "Reviews are Manual, so a proof only follows a review that someone has started."
                </p>
            })}
            <form method="post" action="/settings/automatic-proofs/scope" data-inplace="change">
                {Setting {
                    name: "At most a day",
                    about: "Proofs that start by themselves. /prove always works",
                    control: AmountStepper {
                        unit: AmountUnit::Count,
                        min: 1.0,
                        max: AutomaticProofs::HIGHEST_A_DAY.into(),
                        ..stepper("a_day", "At most a day", &a_day)
                    },
                }}
                <div class="tc-picker">
                    {ReposField { known: &known, picked: &picked, invalid: false }}
                </div>
                {SaveWithoutScript}
            </form>
        }
        .render(cx)
    }
}

/// The choice between work that starts by itself and work that someone starts.
struct StartForm {
    action: &'static str,
    labelled_by: &'static str,
    is_automatic: bool,
    automatic: &'static str,
    manual: &'static str,
}

impl<L: DataLoader> WebRenderSync<L> for StartForm {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <form
                class="tc-choices is-two"
                method="post"
                action={self.action}
                aria-labelledby={self.labelled_by}
                data-inplace
            >
                {ModeButton {
                    value: "automatic",
                    name: "Automatic",
                    about: self.automatic,
                    is_chosen: self.is_automatic,
                }}
                {ModeButton {
                    value: "manual",
                    name: "Manual",
                    about: self.manual,
                    is_chosen: !self.is_automatic,
                }}
            </form>
        }
        .render(cx)
    }
}

/// The limits for proofs and for reading the rules, and where proofs run.
pub(in crate::admin) struct ProofAndRuleSettings {
    pub reading_usd: f64,
    pub proofs: ProofSettings,
    /// Without a public address, GitHub cannot load the previews.
    pub can_be_public: bool,
}

const fn runner_value(choice: RunnerChoice) -> &'static str {
    match choice {
        RunnerChoice::Auto => "auto",
        RunnerChoice::GitHub => "git_hub",
        RunnerChoice::Blacksmith => "blacksmith",
    }
}

impl<L: DataLoader> WebRenderSync<L> for ProofAndRuleSettings {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ProofSettings {
            runner,
            public_previews,
            limit_usd,
            limit_minutes,
            ..
        } = self.proofs;
        let options = [
            (RunnerChoice::Auto, "Automatic"),
            (RunnerChoice::Blacksmith, "Blacksmith"),
            (RunnerChoice::GitHub, "GitHub"),
        ];
        let options = options.map(|(choice, label)| ValueOption {
            value: runner_value(choice),
            label,
        });
        let groups = [ValueGroup {
            label: None,
            options: &options,
        }];
        let (proof_limit, reading_limit) = (amount(limit_usd), amount(self.reading_usd));
        let minutes = limit_minutes.to_string();
        html_sync! {
            {DetailHead { title: Section::ProofsAndRules.title(), children: () }}
            <div>
                <form method="post" action={Section::ProofsAndRules.page()} data-inplace="change">
                    {Setting {
                        name: "Limit for one proof",
                        about: "For its model calls",
                        control: AmountStepper {
                            min: LOWEST_PROOF_USD,
                            max: HIGHEST_PROOF_USD,
                            ..stepper("proof_usd", "Limit for one proof", &proof_limit)
                        },
                    }}
                    {Setting {
                        name: "Time limit",
                        about: "Minutes for one proof",
                        control: AmountStepper {
                            unit: AmountUnit::Minutes,
                            min: ProofSettings::LOWEST_MINUTES.into(),
                            max: ProofSettings::HIGHEST_MINUTES.into(),
                            ..stepper("proof_minutes", "Time limit for one proof", &minutes)
                        },
                    }}
                    {Setting {
                        name: "Limit for reading the rules once",
                        about: "Reads files such as AGENTS.md",
                        control: stepper("reading_usd", "Limit for reading the rules once", &reading_limit),
                    }}
                    {Setting {
                        name: "Proofs run on",
                        about: "Automatic uses Blacksmith where it is set up, otherwise GitHub",
                        control: ValueSelect {
                            id: Some("runner"),
                            name: Some("runner"),
                            groups: &groups,
                            value: Some(runner_value(runner)),
                            aria_label: Some("Proofs run on"),
                            ..ValueSelect::default()
                        },
                    }}
                    {SaveWithoutScript}
                </form>
                {Setting {
                    name: "Show previews in comments",
                    about: if self.can_be_public {
                        "A short preview by secret link. The full video needs sign-in."
                    } else {
                        "This needs a public address. Set PUBLIC_URL in the .env file first."
                    },
                    control: SwitchForm {
                        action: "/settings/previews",
                        name: "previews",
                        label: "Show previews in comments",
                        is_on: public_previews,
                    },
                }}
            </div>
        }
        .render(cx)
    }
}

/// What later reviews get to know about merged pull requests.
pub(in crate::admin) struct MemoryPage {
    pub settings: MemorySettings,
    pub names: Names,
    pub progress: ByMeaning,
    /// Those that are on and can make vectors.
    pub providers: Vec<(GatewayKind, String)>,
}

/// How the form writes that no model is wanted.
pub(in crate::admin) const NO_MODEL: &str = "none";

impl MemoryPage {
    fn status(&self) -> String {
        let ByMeaning {
            memories,
            ready,
            error,
            ..
        } = &self.progress;
        let prepared = match memories {
            0 => "Nothing has been remembered yet.".to_owned(),
            1 if *ready == 1 => "The only memory is prepared.".to_owned(),
            memories if ready >= memories => format!("All {memories} memories are prepared."),
            memories => format!("{ready} of {memories} memories are prepared."),
        };
        match error {
            Some(error) => format!("{prepared} The last try failed: {error}."),
            None => prepared,
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for MemoryPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let chosen = self.settings.embedding.as_ref();
        let current = chosen.map_or_else(|| NO_MODEL.to_owned(), value_of);
        let suggested = self.providers.iter().map(|(kind, name)| {
            let models = SUGGESTED_EMBEDDINGS.iter();
            let models = models.filter(|model| model.provider == *kind);
            let models =
                models.map(|model| (format!("{} {}", kind.id(), model.model), model.model));
            (name.clone(), models.collect::<Vec<_>>())
        });
        let mut offered: Vec<_> = suggested.filter(|(_, models)| !models.is_empty()).collect();
        let is_offered = |(_, models): &(String, Vec<(String, &str)>)| {
            models.iter().any(|(value, _)| *value == current)
        };
        if let Some(choice) = chosen.filter(|_| !offered.iter().any(is_offered)) {
            let other = (current.clone(), choice.model());
            offered.push((self.names.of(choice.provider()).into_owned(), vec![other]));
        }
        let option = |value, label| ValueOption { value, label };
        let none = [option(NO_MODEL, "Off")];
        let options = offered.iter().map(|(_, models)| {
            let models = models.iter();
            models.map(|(value, label)| option(value, label)).collect()
        });
        let options: Vec<Vec<_>> = options.collect();
        let mut groups = vec![ValueGroup {
            label: None,
            options: &none,
        }];
        groups.extend(
            offered
                .iter()
                .zip(&options)
                .map(|((name, _), options)| ValueGroup {
                    label: Some(name),
                    options,
                }),
        );
        let kinds = self.providers.iter();
        let kinds: Vec<_> = kinds.map(|(kind, name)| (kind.id(), name)).collect();
        let kinds = kinds.iter().map(|(id, name)| option(id, name));
        let kinds: Vec<_> = kinds.collect();
        let kinds = [ValueGroup {
            label: None,
            options: &kinds,
        }];
        let status = self.status();
        html_sync! {
            {DetailHead { title: Section::Memory.title(), children: () }}
            <p class="tc-quiet">
                "When a reviewed pull request is merged, its summary is kept. Later reviews of the same repository see up to five that fit. They can only lead to more findings, never to fewer."
            </p>
            <div>
                {Setting {
                    name: "Remember merged pull requests",
                    about: "You can look at them under Knowledge and forget any. Still being tested.",
                    control: SwitchForm {
                        action: Section::Memory.page(),
                        name: "memory",
                        label: "Remember merged pull requests",
                        is_on: self.settings.is_on,
                    },
                }}
                {Setting {
                    name: "Learn from review comments",
                    about: "After a merge, a model reads what people with write access wrote on the code. What comes up in two pull requests is suggested under Knowledge. Costs at most one call for each merge.",
                    control: SwitchForm {
                        action: "/settings/memory/comments",
                        name: "comments",
                        label: "Learn from review comments",
                        is_on: self.settings.comments.is_on,
                    },
                }}
            </div>
            {self.settings.is_on.then(|| html_sync! {
                <h3>{BY_MEANING}</h3>
                {if !self.progress.is_possible {
                    html_sync! {
                        <p class="tc-quiet">
                            "Files and words are compared. To find changes that say the same in other words, the database needs pgvector. The image of Postgres in the current compose.yaml has it."
                        </p>
                    }.render(cx)?;
                } else if self.providers.is_empty() && chosen.is_none() {
                    html_sync! {
                        <p class="tc-quiet">
                            "Files and words are compared. To find changes that say the same in other words, first add OpenAI, Mistral, OpenRouter, Vercel, Together, Fireworks, DeepInfra or your own server under Providers."
                        </p>
                    }.render(cx)?;
                } else {
                    html_sync! {
                        <p class="tc-quiet">
                            "Finds changes that say the same in other words. The summaries, and the title and description of each new pull request, go to this provider."
                        </p>
                        <form method="post" action="/settings/memory/model" data-inplace="change">
                            {Setting {
                                name: "Model",
                                about: if chosen.is_some() { &status } else { "Files and words are always compared" },
                                control: ValueSelect {
                                    id: Some("embedding"),
                                    name: Some("provider"),
                                    groups: &groups,
                                    value: Some(&current),
                                    aria_label: Some("Model for the search by meaning"),
                                    ..ValueSelect::default()
                                },
                            }}
                            {SaveWithoutScript}
                        </form>
                        {(!self.providers.is_empty()).then(|| html_sync! {
                            <form class="tc-lines" method="post" action="/settings/memory/model" data-inplace>
                                <label for="other-model">"Another model"</label>
                                <p id="other-model-about">
                                    "Any model of these providers that makes embeddings, by the name that its API uses."
                                </p>
                                <div class="tc-pair">
                                    {ValueSelect {
                                        name: Some("provider"),
                                        groups: &kinds,
                                        aria_label: Some("Provider of the other model"),
                                        ..ValueSelect::default()
                                    }}
                                    {TextField {
                                        kind: TextKind::Code,
                                        id: Some("other-model"),
                                        name: Some("model"),
                                        placeholder: Some("Name of the model"),
                                        required: true,
                                        described_by: Some("other-model-about"),
                                        ..TextField::default()
                                    }}
                                    {main_button("Save")}
                                </div>
                            </form>
                        })}
                    }.render(cx)?;
                }}
            })}
        }
        .render(cx)
    }
}

pub(in crate::admin) struct SpendingSettings {
    pub limits: Limits,
    /// For all answers in one pull request.
    pub answers_usd: f64,
    /// Since midnight UTC.
    pub models: Vec<ModelSpending>,
}

impl<L: DataLoader> WebRenderSync<L> for SpendingSettings {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let spent = dollars(self.models.iter().map(|model| model.usd).sum());
        let day = amount(self.limits.daily_usd);
        let review = amount(self.limits.review_usd);
        let answers = amount(self.answers_usd);
        html_sync! {
            {DetailHead { title: "Spending", children: () }}
            <p class="tc-quiet">"Spent today: " {spent} ". Each provider also has its own limits."</p>
            <form method="post" action="/settings/limits" data-inplace="change">
                {Setting {
                    name: "For one day",
                    about: "All providers together",
                    control: stepper("daily_usd", "For one day", &day),
                }}
                {Setting {
                    name: "For one review",
                    about: "The rest of a big change waits for /review",
                    control: stepper("review_usd", "For one review", &review),
                }}
                {Setting {
                    name: "For answers in one pull request",
                    about: "Each day. Then a person decides",
                    control: stepper("answers_usd", "For answers in one pull request", &answers),
                }}
                {SaveWithoutScript}
            </form>
            {Spending { models: &self.models }}
        }
        .render(cx)
    }
}

pub(in crate::admin) struct ProviderRow {
    pub provider: Provider,
    pub spent: ProviderSpending,
}

pub(in crate::admin) struct ProviderList {
    pub settings: Settings,
    pub providers: Vec<ProviderRow>,
    pub can_save_keys: bool,
    /// Those whose models are shown.
    pub open: Vec<GatewayKind>,
}

const ZERO_RETENTION_LIMITS: &str = "Everything else is not used, not even as a backup. knightsaber \
    cannot check a promise. Most leave out short-lived caches, what the law requires, and what is \
    flagged as abuse.";

/// The address of the list with the models of some providers.
pub(in crate::admin) fn providers_page(open: &[GatewayKind]) -> String {
    let page = Section::Providers.page();
    if open.is_empty() {
        return page.to_owned();
    }
    let ids: Vec<_> = open.iter().map(|kind| kind.id()).collect();
    format!("{page}?models={}", ids.join(","))
}

impl<L: DataLoader> WebRenderSync<L> for ProviderList {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            providers,
            can_save_keys,
            open,
        } = self;
        html_sync! {
            {DetailHead {
                title: "Providers",
                children: ButtonLink {
                    href: "/settings/add",
                    children: "Add provider",
                    ..ButtonLink::default()
                },
            }}
            {(!can_save_keys).then_some(PageAlert { text: NO_SECRET, is_error: false })}
            {Setting {
                name: "Zero data retention",
                about: "Send code only to providers that promise not to keep it",
                control: SwitchForm {
                    action: "/settings/zero-retention",
                    name: "is_on",
                    label: "Zero data retention",
                    is_on: settings.zero_retention.is_on,
                },
            }}
            {settings.zero_retention.is_on.then(|| html_sync! {
                <p class="tc-quiet">{ZERO_RETENTION_LIMITS}</p>
            })}
            {if providers.is_empty() {
                html_sync! { <p class="tc-quiet">"No provider yet. Add one to start reviewing."</p> }.render(cx)?;
            } else {
                html_sync! {
                    <table class="tc-table">
                        <thead>
                            <tr>
                                <th>"Provider"</th>
                                <th>"Status"</th>
                                <th>"Spent today"</th>
                                <th>"Models"</th>
                                <th><span class="pb-sr">"Actions"</span></th>
                            </tr>
                        </thead>
                        {for row in &providers {
                            ProviderRows { settings: &settings, row, open: &open }.render(cx)?;
                        }}
                    </table>
                }.render(cx)?;
            }}
            <p class="tc-quiet">
                "Prices are for 1 million tokens. Each step gets its model in "
                <a class="pb-link" href={PROMPTS}>"Prompts"</a>
                "."
            </p>
        }
        .render(cx)
    }
}

/// A provider, and below it the models that are on.
struct ProviderRows<'a> {
    settings: &'a Settings,
    row: &'a ProviderRow,
    open: &'a [GatewayKind],
}

impl<L: DataLoader> WebRenderSync<L> for ProviderRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ProviderRow { provider, spent } = self.row;
        let kind = provider.kind;
        let name = provider.name.as_str();
        let state = provider.state();
        let meter = Meter {
            spent_usd: spent.today,
            limit_usd: provider.limits.day_usd,
            label: "Spent today",
        };
        let page = format!("/settings/{}", kind.id());
        let (action, action_name) = if state.needs_key() {
            ("Fix", format!("Fix {name}"))
        } else {
            ("Manage", format!("Manage {name}"))
        };
        let is_open = self.open.contains(&kind);
        let here = providers_page(self.open);
        let count = provider.models.len();
        html_sync! {
            <tbody>
                <tr>
                    <td>
                        <div class="tc-provider">
                            {tile(kind, provider.tone())}
                            <div>
                                <b>{name}</b>
                                {(provider.source == KeySource::Env).then(|| html_sync! {
                                    <span class="pb-tag">"From .env"</span>
                                })}
                            </div>
                        </div>
                    </td>
                    <td>{state}</td>
                    <td class="tc-spent">
                        <span class="pb-mono">
                            {dollars(spent.today)} " of " {dollars(provider.limits.day_usd)}
                        </span>
                        {meter}
                    </td>
                    <td>
                        {if count == 0 {
                            let text = format!("0 of {} on", provider.model_count);
                            html_sync! { <span class="tc-quiet">{text}</span> }.render(cx)?;
                        } else {
                            ShowModels { provider, is_open, open: self.open }.render(cx)?;
                        }}
                    </td>
                    <td class="tc-end">
                        <div class="pb-answers">
                            {link_button(&page, action, Some(&action_name))}
                            {SwitchAndRemove { provider, back: Some(&here) }}
                        </div>
                    </td>
                </tr>
                {(self.settings.zero_retention.is_on && provider.is_usable()).then(|| html_sync! {
                    <tr class="tc-model tc-promise">
                        <td colspan="4">{DataPromise(provider)}</td>
                        <td class="tc-end">{ConfirmData { provider, back: Some(&here) }}</td>
                    </tr>
                })}
                {if is_open {
                    for model in &provider.models {
                        ModelRow { settings: self.settings, provider, model, here: &here }.render(cx)?;
                    }
                }}
            </tbody>
        }
        .render(cx)
    }
}

/// Opens or closes the models of one provider. The others stay as they are.
struct ShowModels<'a> {
    provider: &'a Provider,
    is_open: bool,
    open: &'a [GatewayKind],
}

impl<L: DataLoader> WebRenderSync<L> for ShowModels<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Provider {
            kind,
            name,
            models,
            model_count,
            ..
        } = self.provider;
        let others = self.open.iter().copied().filter(|other| other != kind);
        let mut next: Vec<_> = others.collect();
        if !self.is_open {
            next.push(*kind);
        }
        let href = providers_page(&next);
        let id = format!("models-{}", kind.id());
        let verb = if self.is_open { "Hide" } else { "Show" };
        html_sync! {
            <div data-inplace>
                {ButtonLink {
                    id: Some(&id),
                    children: html_sync! {
                        {verb} " " {models.len()} " of " {*model_count}
                        <span class="pb-sr">" models of " {name.as_str()}</span>
                    },
                    href: &href,
                    size: Some(ButtonSize::Sm),
                    color: Some(ButtonColor::Secondary),
                    variant: Some(ButtonVariant::Outline),
                    aria_label: None,
                }}
            </div>
        }
        .render(cx)
    }
}

struct ModelRow<'a> {
    settings: &'a Settings,
    provider: &'a Provider,
    model: &'a Model,
    here: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for ModelRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            settings,
            provider,
            model,
            here,
        } = self;
        let kind = provider.kind;
        let rates = model.price().map(|price| &price.rates);
        let action = format!("/settings/{}/model", kind.id());
        let label = format!("Use {}", model.name);
        html_sync! {
            <tr class="tc-model">
                <td>
                    {model.name.as_str()}
                    {if model.is_refused { RefusedTag.render(cx)?; }}
                    {if provider.promise.leaves_out(&model.id) { KeepsDataTag.render(cx)?; }}
                    <small>{model.id.as_str()}</small>
                </td>
                <td colspan="2">{UsedBy::of(settings, kind, model)}</td>
                <td class="pb-mono">
                    {PriceText(rates.map(|rates| rates.input))} " in, "
                    {PriceText(rates.map(|rates| rates.output))} " out"
                </td>
                <td class="tc-end">
                    <form method="post" action={action} data-inplace>
                        <input type="hidden" name="back" value={here} />
                        {SwitchButton {
                            is_on: true,
                            form: None,
                            name: "off",
                            value: &model.id,
                            aria_label: &label,
                            disabled: false,
                        }}
                    </form>
                </td>
            </tr>
        }
        .render(cx)
    }
}

/// The ways to stop using a provider. A key from the environment cannot be removed here.
pub(super) struct SwitchAndRemove<'a> {
    pub provider: &'a Provider,
    /// The page to come back to. Missing for the page of the provider.
    pub back: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for SwitchAndRemove<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Provider {
            kind,
            name,
            source,
            is_on,
            ..
        } = self.provider;
        let page = format!("/settings/{}", kind.id());
        let (value, text) = if *is_on {
            ("off", "Switch off")
        } else {
            ("on", "Switch on")
        };
        let switch = format!("{page}/switch");
        html_sync! {
            <form method="post" action={switch} data-inplace>
                {if let Some(back) = self.back {
                    html_sync! { <input type="hidden" name="back" value={back} /> }.render(cx)?;
                }}
                {ActionButton {
                    size: Some(ButtonSize::Sm),
                    ..ActionButton::new("switch", value, html_sync! {
                        {text}
                        <span class="pb-sr">" " {name.as_str()}</span>
                    })
                }}
            </form>
        }
        .render(cx)?;
        if *source == KeySource::Env {
            return Ok(());
        }
        let back = self.back.map(|back| [("back", back)]);
        let query = back.and_then(|back| serde_urlencoded::to_string(back).ok());
        let query = query.map(|query| format!("?{query}")).unwrap_or_default();
        let href = format!("{page}/remove{query}");
        let label = format!("Remove {name}");
        html_sync! {
            <div data-inplace>
                {ButtonLink {
                    id: None,
                    href: &href,
                    size: Some(ButtonSize::Sm),
                    color: Some(ButtonColor::Destructive),
                    variant: Some(ButtonVariant::Outline),
                    aria_label: Some(&label),
                    children: "Remove",
                }}
            </div>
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

struct Spending<'a> {
    models: &'a [ModelSpending],
}

impl<L: DataLoader> WebRenderSync<L> for Spending<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let column = |label, at_end| Column { label, at_end };
        html_sync! {
            <h3>"Spent today"</h3>
            <p class="tc-quiet">
                "Since midnight UTC. A cost that the provider does not report is estimated from the price."
            </p>
            {FramedTable {
                columns: &[
                    column("Model", false),
                    column("Provider", false),
                    column("Spent", true),
                    column("Of it estimated", true),
                ],
                rows: SpendingRows { models: self.models },
            }}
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
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! { <b>{spent.model.as_str()}</b> }),
                        ..TableCell::default()
                    }}
                    {TableCell { class: Some("is-wide"), children: Some(spent.provider.as_str()) }}
                    {MoneyCell { label: "Spent", usd: spent.usd }}
                    {MoneyCell { label: "Of it estimated", usd: spent.estimated_usd }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
    }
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

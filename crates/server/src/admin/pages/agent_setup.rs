//! What the three parts of Agent Setup have in common.

use knightsaber_llm::CallStep;
use knightsaber_ui::components::{BadgeVariant, ButtonColor};
use knightsaber_ui::parts::{
    ButtonLink, Checkbox, Fold, FoldLook, FolderSearch, TextArea, TextField,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::columns::{
    Columns, List, Question, RepoSelect, Row, RowSwitch, Told, quiet_link, save_button,
};
use super::settings::{Labeled, PageAlert};
use super::words;
use crate::admin::agent_setup::{KNOWLEDGE, PROMPTS, PROOFS, Place, Repos, step_page};
use crate::admin::notice::Refusal;
use crate::draft::MAX_NAME_CHARS;
use crate::repos::{ChosenRepos, KnownRepo, Scope};
use crate::settings::{Mode, Settings};
use crate::steps::{self, Switching};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum Tab {
    Prompts,
    Proofs,
    Knowledge,
}

/// A page of Agent Setup.
pub(in crate::admin) struct SetupPage<A, D> {
    pub tab: Tab,
    pub repos: Repos,
    /// The page that shows another repository, with the filter that stays.
    pub stay: String,
    pub show: Option<&'static str>,
    pub mode: Mode,
    pub refresh_seconds: Option<u8>,
    /// What the admin should know before anything else.
    pub alerts: Vec<String>,
    pub actions: A,
    pub list_id: &'static str,
    pub list: List,
    pub detail: D,
    pub question: Option<Question>,
    pub told: Told,
}

impl<L: DataLoader, A: WebRenderSync<L>, D: WebRenderSync<L>> WebRenderSync<L> for SetupPage<A, D> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Repos { known, place } = self.repos;
        let tab = |name, href, tab| (name, place.at(href), tab == self.tab);
        let all = (String::new(), "All repositories".to_owned());
        let options = known.into_iter();
        let options = options.map(|repo| (repo.repo_id.to_string(), repo.repo));
        let select = RepoSelect {
            options: std::iter::once(all).chain(options).collect(),
            current: place.repo.map(|repo| repo.to_string()).unwrap_or_default(),
            action: self.stay,
            show: self.show,
        };
        html_sync! {
            {Columns {
                title: "Agent Setup",
                actions: self.actions,
                alerts: self.alerts,
                tabs: vec![
                    tab("Prompts", PROMPTS, Tab::Prompts),
                    tab("Proofs", PROOFS, Tab::Proofs),
                    tab("Knowledge", KNOWLEDGE, Tab::Knowledge),
                ],
                select: (select.options.len() > 1).then_some(select),
                list_id: self.list_id,
                list: self.list,
                detail: self.detail,
                is_covered: self.question.is_some(),
            }}
            {self.question}
            {self.told}
        }
        .render(cx)
    }
}

/// The yellow button at the top.
pub(in crate::admin) struct NewButton {
    pub href: String,
    pub text: &'static str,
}

impl<L: DataLoader> WebRenderSync<L> for NewButton {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        ButtonLink {
            href: &self.href,
            children: self.text,
            ..ButtonLink::default()
        }
        .render(cx)
    }
}

/// The rows of the steps that a tab is about. With a repository, `settings` are what counts there.
pub(in crate::admin) fn step_rows(
    settings: &Settings,
    steps: &[CallStep],
    current: Option<CallStep>,
    place: Place,
) -> Vec<Row> {
    let rows = steps.iter().map(|step| {
        let page = step_page(*step);
        let tag = if settings.has_new_default(*step) {
            Some((BadgeVariant::Warning, "New default"))
        } else {
            let is_edited = settings.prompts.steps.contains_key(step);
            is_edited.then_some((BadgeVariant::Secondary, "Edited"))
        };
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
            mark,
            about: settings.models(*step).first().model().to_owned(),
            tag,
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

/// Whether something is on, next to its title. It follows the switch in the list.
pub(super) struct OnOrOff(pub &'static str);

impl<L: DataLoader> WebRenderSync<L> for OnOrOff {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { <span class="tc-quiet" id="state" data-swap>{self.0}</span> }.render(cx)
    }
}

/// Why the form was not saved, and what someone else has written.
pub(super) struct Problem<'a> {
    pub refusal: Option<&'a Refusal>,
    pub theirs: Option<&'a str>,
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

/// Tells the script to ask before unsaved text is left. After a mistake there is always some.
pub(super) fn guard(has_unsaved: bool) -> &'static str {
    if has_unsaved { "unsaved" } else { "saved" }
}

/// The buttons below a form.
pub(super) struct FormEnd<'a> {
    /// Shows it again as it is stored.
    pub cancel: &'a str,
    /// Text and address of the button that takes something away.
    pub last: Option<(&'static str, &'a str)>,
}

impl<L: DataLoader> WebRenderSync<L> for FormEnd<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-form-end">
                {save_button()}
                {quiet_link(self.cancel, "Cancel")}
                {if let Some((text, href)) = self.last {
                    let color = if text == "Delete" {
                        ButtonColor::Destructive
                    } else {
                        ButtonColor::Secondary
                    };
                    html_sync! {
                        <span class="pb-space"></span>
                        {ButtonLink { color: Some(color), ..quiet_link(href, text) }}
                    }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

pub(super) struct NameField<'a> {
    pub label: &'static str,
    pub value: &'a str,
    pub placeholder: &'static str,
    pub invalid: bool,
}

impl<L: DataLoader> WebRenderSync<L> for NameField<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Labeled {
            id: "name",
            label: self.label,
            control: TextField {
                id: Some("name"),
                name: Some("name"),
                value: Some(self.value),
                placeholder: (!self.placeholder.is_empty()).then_some(self.placeholder),
                max_length: u32::try_from(MAX_NAME_CHARS).ok(),
                required: true,
                invalid: self.invalid,
                ..TextField::default()
            },
        }
        .render(cx)
    }
}

/// A plain text in a few lines, with how long it can be.
pub(super) struct ShortText<'a> {
    pub id: &'static str,
    pub label: &'static str,
    pub value: &'a str,
    pub placeholder: &'static str,
    pub most: usize,
    pub invalid: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ShortText<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let hint = format!("{}-limit", self.id);
        let most = words::number(i64::try_from(self.most).unwrap_or(i64::MAX));
        html_sync! {
            <div class="tc-text">
                {Labeled {
                    id: self.id,
                    label: self.label,
                    control: TextArea {
                        id: Some(self.id),
                        name: Some(self.id),
                        value: self.value,
                        placeholder: Some(self.placeholder),
                        required: true,
                        invalid: self.invalid,
                        described_by: Some(&hint),
                        ..TextArea::default()
                    },
                }}
                <p class="pb-text-limit" id={hint.as_str()}>"At most " {most} " characters."</p>
            </div>
        }
        .render(cx)
    }
}

/// Picks folders and files. Those of the chosen repositories are offered.
pub(super) struct FilesField<'a> {
    pub label: &'static str,
    pub picked: &'a [String],
    pub invalid: bool,
}

impl<L: DataLoader> WebRenderSync<L> for FilesField<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-pick" data-folders="/agent-setup/folders">
                {Labeled {
                    id: "folders",
                    label: self.label,
                    control: FolderSearch {
                        id: "folders",
                        name: "folders",
                        picked: self.picked,
                        folders: &[],
                        placeholder: "Search folders",
                        invalid: self.invalid,
                        ..FolderSearch::default()
                    },
                }}
                {(!self.picked.is_empty()).then_some(Clear { name: "clear_folders", what: "Remove these folders" })}
            </div>
        }
        .render(cx)
    }
}

/// Without a script, a chip has no other way to go.
pub(super) struct Clear {
    pub name: &'static str,
    pub what: &'static str,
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

/// Chooses the repositories that something is for.
pub(super) struct ReposField<'a> {
    pub known: &'a [KnownRepo],
    pub picked: &'a [String],
    pub invalid: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ReposField<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let known: Vec<String> = self.known.iter().map(|repo| repo.repo.clone()).collect();
        html_sync! {
            <div class="pb-pick">
                {Labeled {
                    id: "repos",
                    label: "Repositories, empty for all",
                    control: FolderSearch {
                        id: "repos",
                        name: "repos",
                        picked: self.picked,
                        folders: &known,
                        placeholder: "Search repositories",
                        noun: ("repository", "repositories"),
                        invalid: self.invalid,
                        ..FolderSearch::default()
                    },
                }}
                {(!self.picked.is_empty()).then_some(Clear { name: "clear_repos", what: "Remove these repositories" })}
            </div>
        }
        .render(cx)
    }
}

/// For which repositories an entry of the list is.
pub(super) fn mark(repos: &ChosenRepos, repos_now: &Repos) -> String {
    let is_one = repos_now.place.repo.is_some();
    match repos.scope() {
        Scope::Common if is_one => "Common".to_owned(),
        Scope::Common => "All repositories".to_owned(),
        Scope::One if is_one => "Only here".to_owned(),
        Scope::One => repos.names(&repos_now.known).swap_remove(0),
        Scope::Several(count) => format!("{count} repositories"),
    }
}

/// The switch of an entry. Seen from one repository, it would also switch the others.
pub(super) fn entry_switch(
    page: &str,
    is_on: bool,
    repos: &ChosenRepos,
    place: Place,
) -> RowSwitch {
    RowSwitch {
        action: format!("{page}/switch"),
        is_on,
        is_fixed: place.repo.is_some() && repos.scope() != Scope::One,
    }
}

/// What to know about the repositories of an entry before it is changed.
pub(super) struct Reach<'a> {
    pub repos: &'a ChosenRepos,
    pub place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for Reach<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.repos.are_gone() {
            return PageAlert {
                text: "Its repository is gone, so this was switched off. Choose another one.",
                is_error: false,
            }
            .render(cx);
        }
        let text = match self.repos.scope() {
            _ if self.place.repo.is_none() => return Ok(()),
            Scope::One => return Ok(()),
            Scope::Common => {
                "For all repositories. Changes here count for each of them.".to_owned()
            }
            Scope::Several(count) => {
                format!("For {count} repositories. Changes here count for each of them.")
            }
        };
        html_sync! { <p class="tc-quiet">{text}</p> }.render(cx)
    }
}

/// Why there is nothing to show, and what to do about it.
pub(in crate::admin) struct Explained {
    pub title: &'static str,
    pub text: String,
}

impl<L: DataLoader> WebRenderSync<L> for Explained {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {super::columns::DetailHead { title: self.title, children: () }}
            <p class="tc-quiet">{self.text}</p>
        }
        .render(cx)
    }
}

//! The button at the top of Home that connects GitHub, or chooses one of its repositories.

use knightsaber_ui::assets::Asset;
use knightsaber_ui::components::{ButtonColor, ButtonSize, ButtonVariant};
use knightsaber_ui::icons::{CHECK, CHEVRON, GITHUB, PLUS};
use knightsaber_ui::parts::{ButtonLink, TextField, TextKind};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::github::{AccountState, allow_on_home};
use crate::admin::agent_setup::Place;
use crate::admin::setup::APP;

pub(in crate::admin) static HOME_CSS: Asset = Asset::new(
    "/assets/home.css",
    "text/css",
    include_bytes!("../../../assets/home.css"),
);

/// Leads on to GitHub, where the App is installed and gets its repositories.
const OPEN: &str = "/settings/github/open";
/// Shorter lists need no search.
const MANY_REPOS: usize = 8;

pub(in crate::admin) enum Connection {
    /// With the name of an App whose saved keys cannot be read.
    NoApp {
        unreadable: Option<String>,
    },
    /// GitHub does not know the App or its key.
    Gone {
        is_from_env: bool,
    },
    /// Nothing is stored either.
    NoAnswer,
    NotInstalled,
    /// Someone asked an owner of the account for the App.
    Asked {
        account: String,
    },
    NotAllowed {
        account: String,
    },
    Suspended {
        account: String,
    },
    Connected(Picker),
}

/// The accounts that work, with their repositories.
pub(in crate::admin) struct Picker {
    pub accounts: Vec<AccountRepos>,
    /// Accounts with the App that do not work, and why.
    pub others: Vec<(String, AccountState)>,
    /// Otherwise the list is what this server has stored.
    pub has_answer: bool,
}

pub(in crate::admin) struct AccountRepos {
    pub name: String,
    repos: Vec<RepoChoice>,
}

impl AccountRepos {
    pub fn new(name: &str, mut repos: Vec<RepoChoice>) -> Self {
        repos.sort_by_key(|repo| repo.name.to_lowercase());
        Self {
            name: name.to_owned(),
            repos,
        }
    }

    pub fn is_named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
}

#[derive(Clone)]
pub(in crate::admin) struct RepoChoice {
    pub id: i64,
    pub name: String,
}

impl Connection {
    pub fn repo(&self, id: i64) -> Option<&RepoChoice> {
        let Self::Connected(picker) = self else {
            return None;
        };
        picker.repos().find(|repo| repo.id == id)
    }

    /// What has to be explained at length.
    pub fn alert(&self) -> Option<String> {
        match self {
            Self::Gone { is_from_env } => Some(app_gone(*is_from_env)),
            _ => None,
        }
    }

    pub fn button(self, place: Place) -> ConnectionButton {
        ConnectionButton {
            connection: self,
            place,
        }
    }
}

/// Says what to do when GitHub does not know the App.
pub(super) fn app_gone(is_from_env: bool) -> String {
    let next = if is_from_env {
        "The App is named in the environment. Change GITHUB_CLIENT_ID, GITHUB_PRIVATE_KEY_PATH and \
         GITHUB_WEBHOOK_SECRET to those of another App, or remove all three to set up a new one \
         here. Then restart Knightsaber."
    } else {
        "Set up a new App to go on."
    };
    format!(
        "GitHub does not know this GitHub App any more, or its key was deleted. Nothing is reviewed. \
         {next}"
    )
}

pub(in crate::admin) struct ConnectionButton {
    connection: Connection,
    place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for ConnectionButton {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let connect = |text: String, href: &'static str| Missing {
            text,
            href,
            button: "Connect GitHub",
            stranger: None,
        };
        let missing = match self.connection {
            Connection::Connected(picker) => {
                return Menu {
                    picker,
                    place: self.place,
                }
                .render(cx);
            }
            // The alert below says which settings to change. No page here can do it.
            Connection::Gone { is_from_env: true } => return Ok(()),
            Connection::Gone { is_from_env: false } => Missing {
                button: "Set up a new App",
                ..connect(String::new(), "/setup/github?replace=ask")
            },
            Connection::NoApp { unreadable: None } => {
                connect("The GitHub App is not set up yet.".to_owned(), APP)
            }
            Connection::NoApp {
                unreadable: Some(name),
            } => connect(
                format!("The saved keys of \"{name}\" cannot be read."),
                "/settings/github",
            ),
            Connection::NoAnswer => Missing {
                button: "Try again",
                ..connect("GitHub does not answer right now.".to_owned(), "/")
            },
            Connection::NotInstalled => connect(
                "No repository is connected yet. Install the App on GitHub.".to_owned(),
                OPEN,
            ),
            Connection::Asked { account } => connect(
                format!("An owner of {account} still has to approve the App on GitHub."),
                OPEN,
            ),
            Connection::Suspended { account } => {
                let href = manage(&account);
                return Missing {
                    text: format!(
                        "The App is suspended for {account}. Turn it on again on GitHub."
                    ),
                    href: &href,
                    button: "Connect GitHub",
                    stranger: None,
                }
                .render(cx);
            }
            Connection::NotAllowed { account } => Missing {
                text: format!(
                    "{account} has the App, but is not allowed yet. This server pays for the \
                     reviews of allowed accounts."
                ),
                stranger: Some(account),
                ..connect(String::new(), OPEN)
            },
        };
        missing.render(cx)
    }
}

/// Where the repositories of an account are changed.
fn manage(account: &str) -> String {
    let query = serde_urlencoded::to_string([("account", account)]).unwrap_or_default();
    format!("{OPEN}?{query}")
}

/// What keeps the server from working with GitHub, and the way on.
struct Missing<'a> {
    text: String,
    href: &'a str,
    button: &'static str,
    /// An account that could be allowed.
    stranger: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for Missing<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="hm-connect">
                {(!self.text.is_empty()).then(|| html_sync! { <p>{self.text.as_str()}</p> })}
                <div class="pb-answers">
                    {self.stranger.as_deref().map(allow_on_home)}
                    {ButtonLink {
                        id: Some("github"),
                        href: self.href,
                        size: None,
                        color: None,
                        variant: None,
                        aria_label: None,
                        children: html_sync! { {StaticRaw(GITHUB)} {self.button} },
                    }}
                </div>
            </div>
        }
        .render(cx)
    }
}

impl Picker {
    fn repos(&self) -> impl Iterator<Item = &RepoChoice> {
        self.accounts.iter().flat_map(|account| &account.repos)
    }

    /// The account that the page is about: that of the chosen repository, or the only one.
    fn account(&self, chosen: Option<i64>) -> Option<&AccountRepos> {
        match (chosen, self.accounts.as_slice()) {
            (_, [only]) => Some(only),
            (Some(id), accounts) => accounts
                .iter()
                .find(|account| account.repos.iter().any(|repo| repo.id == id)),
            (None, _) => None,
        }
    }
}

/// A native element, so it opens without a script.
struct Menu {
    picker: Picker,
    place: Place,
}

impl<L: DataLoader> WebRenderSync<L> for Menu {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { picker, place } = self;
        let account = picker.account(place.repo);
        let others = picker.accounts.len() - 1;
        let first = account.or(picker.accounts.first());
        let title = first.map_or("GitHub", |account| account.name.as_str());
        let add = account.map_or_else(|| OPEN.to_owned(), |account| manage(&account.name));
        let has_groups = others > 0;
        let is_all = place.repo.is_none();
        let count = picker.repos().count();
        html_sync! {
            <details class="hm-menu" id="github" data-menu>
                <summary data-button>
                    {StaticRaw(GITHUB)}
                    <span class="hm-name">{title}</span>
                    {(is_all && has_groups).then(|| html_sync! {
                        <span class="tc-quiet">
                            <span aria-hidden="true">"+" {others}</span>
                            <span class="pb-sr">" and " {others} " more"</span>
                        </span>
                    })}
                    <span class="pb-sr">" - choose a repository"</span>
                    <span class="hm-arrow">{StaticRaw(CHEVRON)}</span>
                </summary>
                <div class="hm-pop pb-cut">
                    {(!picker.has_answer).then(|| html_sync! {
                        <p class="hm-note">
                            "GitHub does not answer right now, so this list may be old."
                        </p>
                    })}
                    {(count >= MANY_REPOS).then(|| html_sync! {
                        <div class="hm-find">
                            {TextField {
                                kind: TextKind::Code,
                                id: Some("find-repo"),
                                placeholder: Some("Find a repository"),
                                aria_label: Some("Find a repository"),
                                ..TextField::default()
                            }}
                        </div>
                    })}
                    <nav class="hm-list" aria-label="Repositories">
                        {RepoLink { href: "/", name: "All repositories", is_current: is_all }}
                        {for account in &picker.accounts {
                            AccountGroup { account, chosen: place.repo, has_title: has_groups }.render(cx)?;
                        }}
                        <p class="hm-note" role="status" data-none></p>
                    </nav>
                    {Foot { others: &picker.others, add: &add }}
                </div>
            </details>
        }
        .render(cx)
    }
}

/// How more repositories and accounts get here.
struct Foot<'a> {
    others: &'a [(String, AccountState)],
    add: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Foot<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="hm-foot">
                {for (name, state) in self.others {
                    OtherAccount { name, state: *state }.render(cx)?;
                }}
                <a href={self.add}>{StaticRaw(PLUS)} "Add repository"</a>
                <a href="/settings/github/add">{StaticRaw(PLUS)} "Add account"</a>
            </div>
        }
        .render(cx)
    }
}

struct AccountGroup<'a> {
    account: &'a AccountRepos,
    chosen: Option<i64>,
    has_title: bool,
}

impl<L: DataLoader> WebRenderSync<L> for AccountGroup<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let AccountRepos { name, repos } = self.account;
        html_sync! {
            <section aria-label={name.as_str()}>
                {self.has_title.then(|| html_sync! { <h2>{name.as_str()}</h2> })}
                {repos.is_empty().then(|| html_sync! { <p class="hm-note">"No repositories yet"</p> })}
                {for repo in repos {
                    // The account stands above, or on the button.
                    let short = repo.name.split_once('/').filter(|(owner, _)| self.account.is_named(owner));
                    RepoLink {
                        href: &Place { repo: Some(repo.id) }.at("/"),
                        name: short.map_or(repo.name.as_str(), |(_, short)| short),
                        is_current: self.chosen == Some(repo.id),
                    }.render(cx)?;
                }}
            </section>
        }
        .render(cx)
    }
}

struct RepoLink<'a> {
    href: &'a str,
    name: &'a str,
    is_current: bool,
}

impl<L: DataLoader> WebRenderSync<L> for RepoLink<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let current = self.is_current.then_some("true");
        html_sync! {
            <a href={self.href} aria-current={current}>
                <span>{self.name}</span>
                {self.is_current.then_some(StaticRaw(CHECK))}
            </a>
        }
        .render(cx)
    }
}

/// An account that has the App and does not work.
struct OtherAccount<'a> {
    name: &'a str,
    state: AccountState,
}

impl<L: DataLoader> WebRenderSync<L> for OtherAccount<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { name, state } = self;
        html_sync! {
            <div class="hm-other">
                <p><b>{name}</b> <small>{state.text()}</small></p>
                {if state == AccountState::NotAllowed {
                    allow_on_home(name).render(cx)?;
                } else {
                    ButtonLink {
                        id: None,
                        href: &manage(name),
                        size: Some(ButtonSize::Sm),
                        color: Some(ButtonColor::Secondary),
                        variant: Some(ButtonVariant::Outline),
                        aria_label: Some(&format!("Open {name} on GitHub")),
                        children: "Open",
                    }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

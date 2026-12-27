//! What Settings shows about GitHub.

use knightsaber_ui::components::{
    Button, ButtonColor, ButtonSize, ButtonType, ButtonVariant, Card,
};
use knightsaber_ui::icons::{CHECK, CLOCK};
use knightsaber_ui::parts::{ActionButton, ButtonLink, Fold, FoldLook, TextField, TextKind};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::app_look::{DescriptionToCopy, LogoSteps};
use super::columns::DetailHead;
use super::connection::app_gone;
use super::settings::{Labeled, MISSES_REPLIES, PageAlert};
use super::setup::{SEARCHES, SETUP_CSS};
use super::{age, counted, link_button};
use crate::github_app::WEBHOOK_PATH;

pub(in crate::admin) struct GitHubSection {
    pub app: Option<AppRow>,
    /// The name of an App whose saved keys cannot be read.
    pub unreadable: Option<String>,
    pub accounts: Vec<AccountRow>,
    /// Whether GitHub does not tell the App about replies to findings.
    pub misses_replies: bool,
}

pub(in crate::admin) struct AppRow {
    /// Unknown for an App from the environment while GitHub does not answer.
    pub name: Option<String>,
    pub url: Option<String>,
    pub is_from_env: bool,
    /// How long ago the last event arrived.
    pub last_event: Option<time::Duration>,
    /// Whether GitHub reports nothing, because this server has no address.
    pub has_no_address: bool,
    /// Where GitHub should send events, as long as none has arrived.
    pub silent_webhook: Option<String>,
    pub has_answer: bool,
    /// Whether GitHub says that it does not know the App.
    pub is_gone: bool,
}

pub(in crate::admin) struct AccountRow {
    pub name: String,
    pub state: AccountState,
    pub manage_url: Option<String>,
    /// Whether the panel allowed it. `ALLOWED_ACCOUNTS` can only be changed in the environment.
    pub can_stop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum AccountState {
    Repos(usize),
    NotAllowed,
    Suspended,
    NotInstalled,
    /// Someone asked an owner for the App.
    Asked,
    /// GitHub did not say.
    Unknown,
}

impl AccountState {
    pub(super) fn text(self) -> String {
        match self {
            Self::Repos(count) => {
                let count = i64::try_from(count).unwrap_or(i64::MAX);
                counted(count, "repository", "repositories")
            }
            Self::NotAllowed => "Not allowed yet".to_owned(),
            Self::Suspended => "Suspended on GitHub".to_owned(),
            Self::NotInstalled => "App not installed yet".to_owned(),
            Self::Asked => "Waiting for an owner".to_owned(),
            Self::Unknown => String::new(),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for GitHubSection {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            app,
            unreadable,
            accounts,
            misses_replies,
        } = self;
        let has_app = app.is_some();
        html_sync! {
            <link rel="stylesheet" href={SETUP_CSS.url()} />
            {DetailHead {
                title: "GitHub",
                children: has_app.then(|| ButtonLink {
                    href: "/settings/github/add",
                    children: "Add account",
                    ..ButtonLink::default()
                }),
            }}
            {if let Some(app) = app {
                if app.is_gone {
                    PageAlert { text: &app_gone(app.is_from_env), is_error: true }.render(cx)?;
                } else if !app.has_answer {
                    PageAlert {
                        text: "GitHub does not answer right now, so the accounts may be incomplete.",
                        is_error: false,
                    }.render(cx)?;
                }
                if misses_replies {
                    PageAlert { text: MISSES_REPLIES, is_error: false }.render(cx)?;
                }
                if !accounts.is_empty() {
                    html_sync! {
                        <table class="tc-table">
                            <thead>
                                <tr>
                                    <th>"Account"</th>
                                    <th>"Repositories"</th>
                                    <th><span class="pb-sr">"Actions"</span></th>
                                </tr>
                            </thead>
                            <tbody>{for account in accounts { account.render(cx)?; }}</tbody>
                        </table>
                    }.render(cx)?;
                }
                app.render(cx)?;
                html_sync! {
                    <p class="tc-quiet">
                        "Proofs also need the permission Actions: read and write. Add it on GitHub \
                         under Permissions & events, then approve it for each account."
                    </p>
                }.render(cx)?;
            } else {
                let text = match unreadable {
                    Some(name) => format!(
                        "The saved keys of \"{name}\" cannot be read, because \
                         KNIGHTSABER_SECRET_KEY has changed or is missing. Put the old value back \
                         and restart knightsaber, or connect an App again."
                    ),
                    None => "No GitHub App is connected yet, so nothing is reviewed.".to_owned(),
                };
                html_sync! {
                    {PageAlert { text: &text, is_error: false }}
                    <div>{link_button("/setup/github", "Set up GitHub", None)}</div>
                }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for AppRow {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let name = self.name.as_deref().unwrap_or("GitHub App");
        let label = format!("Open {name} on GitHub");
        html_sync! {
            <p>
                "App: " <b>{name}</b> ". "
                <span class="tc-quiet">"It only works for accounts that you allow here."</span>
                {self.is_from_env.then(|| html_sync! {
                    " " <span class="pb-tag">"From the environment"</span>
                })}
            </p>
            <div class="pb-row">
                {if self.has_no_address {
                    html_sync! { <span class="tc-quiet">{SEARCHES}</span> }.render(cx)?;
                } else {
                    LastEvent(self.last_event).render(cx)?;
                }}
                <div class="pb-answers">
                    {self.url.as_deref().map(|url| {
                        quiet_link(url, "Open on GitHub", Some(&label))
                    })}
                    {(!self.is_from_env).then(|| {
                        quiet_link("/setup/github?replace=ask", "Use another App", None)
                    })}
                </div>
            </div>
            {self.has_no_address.then_some(LaterAddress)}
            {self.silent_webhook.map(|url| html_sync! {
                <p class="tc-quiet">
                    "On GitHub, open the App. Under Webhook, Active has to be ticked and the Webhook URL \
                     has to be " <code>{url}</code> ". " {EVENTS}
                </p>
            })}
            {self.url.as_deref().map(|settings_url| Fold {
                id: Some("app-look"),
                look: FoldLook::Box,
                title: "Logo and description of the App",
                children: html_sync! {
                    <div class="pb-section">
                        {LogoSteps { settings_url }}
                        {DescriptionToCopy}
                    </div>
                },
            })}
        }
        .render(cx)
    }
}

/// GitHub shows these only while the webhook is on, and may not have kept them until then.
const EVENTS: &str = "Under Permissions & events, tick Pull request, Issue comment and Pull request \
    review comment";

struct LastEvent(Option<time::Duration>);

impl<L: DataLoader> WebRenderSync<L> for LastEvent {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (tone, icon, text) = match self.0 {
            Some(elapsed) => ("good", CHECK, age(elapsed)),
            None => ("wait", CLOCK, "None yet".to_owned()),
        };
        html_sync! {
            <span class="tc-quiet">"Last event"</span>
            <span class="ob-mark" data-tone={tone}>
                {StaticRaw(icon)}
                <span>{text}</span>
            </span>
        }
        .render(cx)
    }
}

/// How a server gets an address after its App was created. GitHub lets nobody but a person switch the
/// webhook on.
struct LaterAddress;

impl<L: DataLoader> WebRenderSync<L> for LaterAddress {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <p class="tc-quiet">
                "This server has no public address. With one, GitHub reports new pull requests at once:"
            </p>
            <ol class="ob-todo">
                <li>
                    "Add the address to the .env file next to compose.yaml, like "
                    <code>"PUBLIC_URL=https://reviews.example.com"</code>
                </li>
                <li>"Run " <code>"docker compose up -d"</code> " there"</li>
                <li>
                    "On GitHub, open the App. Under Webhook, tick Active and enter the address with "
                    <code>{WEBHOOK_PATH}</code> " at the end as Webhook URL"
                </li>
                <li>{EVENTS}</li>
            </ol>
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for AccountRow {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            name,
            state,
            manage_url,
            can_stop,
        } = self;
        let is_quiet = matches!(state, AccountState::Repos(_) | AccountState::Unknown);
        let is_installed = !matches!(state, AccountState::NotInstalled | AccountState::Asked);
        let (verb, label) = if is_installed {
            ("Change on GitHub", format!("Change {name} on GitHub"))
        } else {
            ("Install on GitHub", format!("Install the App for {name}"))
        };
        let name = name.as_str();
        let text = state.text();
        html_sync! {
            <tr>
                <td><b>{name}</b></td>
                <td>
                    {if is_quiet {
                        text.render(cx)?;
                    } else {
                        html_sync! {
                            <span class="ob-mark" data-tone="wait">
                                {StaticRaw(CLOCK)}
                                <span>{text}</span>
                            </span>
                        }.render(cx)?;
                    }}
                </td>
                <td class="tc-end">
                    <div class="pb-answers">
                        {if state == AccountState::NotAllowed {
                            account_form("allow", "Allow", name).render(cx)?;
                        } else {
                            manage_url.as_deref()
                                .map(|url| quiet_link(url, verb, Some(&label)))
                                .render(cx)?;
                            can_stop.then(|| account_form("stop", "Stop", name)).render(cx)?;
                        }}
                    </div>
                </td>
            </tr>
        }
        .render(cx)
    }
}

struct AccountForm<'a> {
    action: &'static str,
    text: &'static str,
    account: &'a str,
    is_on_home: bool,
}

/// Allows an account from Home, and comes back there.
pub(super) fn allow_on_home<L: DataLoader>(account: &str) -> impl WebRenderSync<L> {
    AccountForm {
        is_on_home: true,
        ..account_form("allow", "Allow", account)
    }
}

fn account_form<'a>(action: &'static str, text: &'static str, account: &'a str) -> AccountForm<'a> {
    AccountForm {
        action,
        text,
        account,
        is_on_home: false,
    }
}

impl<L: DataLoader> WebRenderSync<L> for AccountForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let action = format!("/settings/github/{}", self.action);
        let account = self.account;
        html_sync! {
            <form method="post" action={action} data-inplace>
                {self.is_on_home.then(|| html_sync! { <input type="hidden" name="from" value="home" /> })}
                {ActionButton {
                    size: Some(ButtonSize::Sm),
                    ..ActionButton::new("account", account, html_sync! {
                        {self.text}
                        <span class="pb-sr">" " {account}</span>
                    })
                }}
            </form>
        }
        .render(cx)
    }
}

fn quiet_link<'a>(
    href: &'a str,
    text: &'a str,
    aria_label: Option<&'a str>,
) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        id: None,
        href,
        size: Some(ButtonSize::Sm),
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        aria_label,
        children: text,
    }
}

/// Explains how another account gets the App, and allows it.
pub(in crate::admin) struct AddAccountPage {
    /// The name of the App and where its owner changes it.
    pub app: Option<(String, String)>,
    pub install_url: Option<String>,
    /// The only account that can install a private App.
    pub owner: Option<String>,
    pub account: String,
    pub problem: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for AddAccountPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (name, settings_url) = self.app.unzip();
        let name = name.unwrap_or_else(|| "The App".to_owned());
        let owner = match &self.owner {
            Some(owner) => format!("As long as {name} is private, only {owner} can install it."),
            None => format!("As long as {name} is private, only its owner can install it."),
        };
        let has_problem = self.problem.is_some();
        html_sync! {
            <link rel="stylesheet" href={SETUP_CSS.url()} />
            <div class="pb-stack">
                <a class="pb-back" href="/settings/github">"Back to settings"</a>
                <h1 class="pb-title">"Add account"</h1>
                <p class="pb-lead">"Another user or organization gets reviews after three steps."</p>
            </div>
            <div class="ob-ways">
                {Card {
                    children: Some(html_sync! {
                        <h2 class="pb-panel-title">"1. Allow the account"</h2>
                        <form class="pb-section" method="post" action="/settings/github/allow">
                            {Labeled {
                                id: "account",
                                label: "Name on GitHub",
                                control: html_sync! {
                                    {TextField {
                                        kind: TextKind::Code,
                                        id: Some("account"),
                                        name: Some("account"),
                                        value: Some(&self.account),
                                        placeholder: Some("acme-labs"),
                                        max_length: Some(39),
                                        required: true,
                                        invalid: has_problem,
                                        described_by: has_problem.then_some("account-problem"),
                                        ..TextField::default()
                                    }}
                                    {if let Some(problem) = &self.problem {
                                        html_sync! {
                                            <p class="ob-error" id="account-problem" role="alert">
                                                {problem.as_str()}
                                            </p>
                                        }.render(cx)?;
                                    }}
                                },
                            }}
                            <div>
                                {Button {
                                    button_type: ButtonType::Submit,
                                    children: Some("Allow"),
                                    ..Button::default()
                                }}
                            </div>
                        </form>
                    }),
                    ..Card::default()
                }}
                {Card {
                    children: Some(html_sync! {
                        <h2 class="pb-panel-title">"2. Make the App public"</h2>
                        <p class="pb-lead">
                            {owner}
                            " On GitHub, open Advanced and choose Make public. Then anyone can install \
                             it, but knightsaber only works for accounts that you allow. You cannot make it \
                             private again while other accounts have it."
                        </p>
                        {settings_url.as_deref().map(|url| html_sync! {
                            <div>{quiet_link(url, "Open on GitHub", None)}</div>
                        })}
                    }),
                    ..Card::default()
                }}
                {Card {
                    children: Some(html_sync! {
                        <h2 class="pb-panel-title">"3. Install it"</h2>
                        <p class="pb-lead">
                            "An owner of the account opens this link and chooses the repositories."
                        </p>
                        {if let Some(url) = self.install_url.as_deref() {
                            html_sync! {
                                <p><a class="pb-link" href={url}><code>{url}</code></a></p>
                            }.render(cx)?;
                        }}
                    }),
                    ..Card::default()
                }}
            </div>
        }
        .render(cx)
    }
}

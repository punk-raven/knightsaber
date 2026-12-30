//! The pages of the first setup, inside a frame that leads to each of its steps.

use axum::response::{Html, IntoResponse, Response};
use knightsaber_llm::GatewayKind;
use knightsaber_ui::assets::Asset;
use knightsaber_ui::components::{ButtonColor, ButtonVariant};
use knightsaber_ui::icons::{CHECK, CLOCK, CROSS};
use knightsaber_ui::layouts::{Brand, Document};
use knightsaber_ui::parts::{
    AmountStepper, AmountUnit, ButtonLink, Checkbox, TextArea, TextField, TextKind, TileTone,
};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::add_provider::{
    ADDRESS_HINT, HEADER_HINT, KEY_AGAIN, MODELS_HINT, OWN_SERVERS, ServerFields, header_field,
    models_area,
};
use super::app_look::{AppPreview, LogoBox};
use super::connection::manage;
use super::{SCRIPT, counted, link_button, main_button, quiet_link, small_link};
use crate::admin::PageError;
use crate::admin::notice::Refusal;
use crate::admin::providers::Place;
use crate::admin::setup::{APP, OWN, Owner, PROVIDER, REPOS, START};
use crate::github_app::{Account, AddressProblem, Arrival};
use crate::look::PublicUrl;
use crate::providers::{KeySource, KnownServer};
use crate::settings::{Limits, names};

pub(in crate::admin) static SETUP_CSS: Asset = Asset::new(
    "/assets/setup.css",
    "text/css",
    include_bytes!("../../../assets/setup.css"),
);
pub(in crate::admin) static SETUP_JS: Asset = Asset::new(
    "/assets/setup.js",
    "text/javascript",
    include_bytes!("../../../assets/setup.js"),
);

/// More repositories of one account are only counted.
const MAX_REPOS: usize = 30;
const FEATURED: [GatewayKind; 5] = [
    GatewayKind::OpenAi,
    GatewayKind::Anthropic,
    GatewayKind::Gemini,
    GatewayKind::OpenRouter,
    GatewayKind::Groq,
];
/// How a server without an address works.
pub(super) const SEARCHES: &str =
    "New pull requests are found once an hour. Under Reviews you can start a review at once.";
const WHERE_APPS_ARE: &str =
    "You find it on GitHub under Settings, Developer settings, GitHub Apps.";

/// GitHub forgets what it should create when it asks for a passkey or password in between.
const AFTER_CONFIRMING: &str = "If GitHub asks you to confirm it is you, come back here afterwards \
    and press Create again. Do not fill in an empty form on GitHub.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum Step {
    App,
    Repos,
    Provider,
    Start,
}

impl Step {
    const ALL: [Self; 4] = [Self::App, Self::Repos, Self::Provider, Self::Start];

    pub const fn path(self) -> &'static str {
        match self {
            Self::App => APP,
            Self::Repos => REPOS,
            Self::Provider => PROVIDER,
            Self::Start => START,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::App => "GitHub App",
            Self::Repos => "Repositories",
            Self::Provider => "AI provider",
            Self::Start => "Start",
        }
    }

    const fn number(self) -> usize {
        self as usize + 1
    }

    fn before(self) -> Option<Self> {
        let index = (self as usize).checked_sub(1)?;
        Self::ALL.get(index).copied()
    }
}

/// What is done, with what to say about it.
#[derive(Debug, Clone)]
pub(in crate::admin) struct Progress {
    /// The name of the App.
    pub app: Option<String>,
    pub repos: usize,
    /// The provider that finds bugs, once every main step has a model.
    pub provider: Option<String>,
}

impl Progress {
    fn is_done(&self, step: Step) -> bool {
        self.result(step).is_some()
    }

    fn result(&self, step: Step) -> Option<String> {
        match step {
            Step::App => self.app.clone(),
            Step::Repos => (self.repos > 0).then(|| format!("{} connected", self.repos)),
            Step::Provider => self.provider.clone(),
            Step::Start => None,
        }
    }

    pub fn first_open(&self) -> Step {
        let mut steps = Step::ALL.into_iter();
        steps
            .find(|step| !self.is_done(*step))
            .unwrap_or(Step::Start)
    }
}

pub(in crate::admin) struct SetupPage<C> {
    pub step: Step,
    pub progress: Progress,
    pub refresh_seconds: Option<u8>,
    pub content: C,
}

impl<C: WebRenderSync> SetupPage<C> {
    pub fn respond(self) -> Result<Response, PageError> {
        let document = Document {
            title: "Setup",
            refresh_seconds: self.refresh_seconds,
            script: &SCRIPT,
            content: Frame {
                step: self.step,
                progress: self.progress,
                content: self.content,
            },
        };
        Ok(Html(document.into_html()?).into_response())
    }
}

struct Frame<C> {
    step: Step,
    progress: Progress,
    content: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Frame<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            step: current,
            progress,
            content,
        } = self;
        html_sync! {
            <link rel="stylesheet" href={SETUP_CSS.url()} />
            <script src={SETUP_JS.url()} defer></script>
            <header class="ob-top">
                {Brand}
                <nav aria-label="Setup">
                    <ol class="ob-steps">
                        {for step in Step::ALL {
                            let is_done = progress.is_done(step);
                            let is_now = step == current;
                            let state = match (is_now, is_done) {
                                (true, _) => "now",
                                (false, true) => "done",
                                (false, false) => "open",
                            };
                            let label = format!(
                                "{}{}",
                                step.name(),
                                if is_done { ", done" } else { "" },
                            );
                            let number = step.number().to_string();
                            html_sync! {
                                <li data-state={state}>
                                    <a
                                        href={step.path()}
                                        aria-current={is_now.then_some("step")}
                                        aria-label={label}
                                    >
                                        <span class="ob-badge pb-cut">
                                            {if is_done {
                                                StaticRaw(CHECK).render(cx)?;
                                            } else {
                                                number.render(cx)?;
                                            }}
                                        </span>
                                        <span class="ob-step-name">{step.name()}</span>
                                    </a>
                                </li>
                            }.render(cx)?;
                        }}
                    </ol>
                </nav>
                <p class="ob-count">"Step " {current.number()} " of 4"</p>
            </header>
            <main class="ob-main">
                {if let Some(before) = current.before() {
                    html_sync! { <a class="ob-back" href={before.path()}>"Back"</a> }.render(cx)?;
                }}
                {content}
            </main>
        }
        .render(cx)
    }
}

// Parts --------------------------------------------------------------------------------------------

struct Head<'a> {
    title: &'a str,
    lead: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Head<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="ob-head">
                <h1>{self.title}</h1>
                {(!self.lead.is_empty()).then(|| html_sync! { <p>{self.lead}</p> })}
            </div>
        }
        .render(cx)
    }
}

/// A short state behind a sign in the same color.
pub(super) struct Mark<'a> {
    tone: &'static str,
    text: &'a str,
}

pub(super) fn good(text: &str) -> Mark<'_> {
    Mark { tone: "good", text }
}

pub(super) fn wait(text: &str) -> Mark<'_> {
    Mark { tone: "wait", text }
}

impl<L: DataLoader> WebRenderSync<L> for Mark<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let icon = if self.tone == "good" { CHECK } else { CLOCK };
        html_sync! {
            <span class="ob-mark" data-tone={self.tone}>
                {StaticRaw(icon)}
                <span>{self.text}</span>
            </span>
        }
        .render(cx)
    }
}

/// Something to know before going on. The tone is `good`, `warn` or `bad`.
struct Notice<'a> {
    tone: &'static str,
    title: &'a str,
    text: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Notice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="ob-notice pb-cut" data-tone={self.tone} role="status">
                <b>{self.title}</b>
                {(!self.text.is_empty()).then(|| html_sync! { <span>{self.text}</span> })}
            </div>
        }
        .render(cx)
    }
}

/// An account that has switched the App off. Installing it again would change nothing.
struct Suspended<'a>(&'a str);

impl<L: DataLoader> WebRenderSync<L> for Suspended<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let title = format!("The App is suspended for {}", self.0);
        let href = manage(self.0);
        let label = format!("Open the App of {} on GitHub", self.0);
        html_sync! {
            <div class="ob-notice pb-cut" data-tone="warn" role="status">
                <b>{title}</b>
                <span>"Turn it on again on GitHub."</span>
                <div>{link_button(&href, "Open on GitHub", Some(&label))}</div>
            </div>
        }
        .render(cx)
    }
}

struct AppIsReady<'a>(&'a str);

impl<L: DataLoader> WebRenderSync<L> for AppIsReady<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let text = format!("The App \"{}\" is ready", self.0);
        html_sync! {
            <div class="ob-notice pb-cut" data-tone="good">{good(&text)}</div>
        }
        .render(cx)
    }
}

fn go<'a>(href: &'a str, text: &'a str) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        href,
        color: Some(ButtonColor::Primary),
        variant: Some(ButtonVariant::Solid),
        children: text,
        ..ButtonLink::default()
    }
}

struct Link<'a> {
    href: &'a str,
    text: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Link<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { <a class="ob-link" href={self.href}>{self.text}</a> }.render(cx)
    }
}

/// A field under its label, with what is wrong with it or what it is for.
struct Labeled<'a, C> {
    id: &'static str,
    label: &'a str,
    problem: Option<&'a str>,
    hint: &'a str,
    control: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Labeled<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let about = about(self.id);
        html_sync! {
            <div class="ob-field">
                <div class="ob-label"><label for={self.id}>{self.label}</label></div>
                {self.control}
                {if let Some(problem) = self.problem {
                    html_sync! { <p class="ob-error" id={about} role="alert">{problem}</p> }
                        .render(cx)?;
                } else if !self.hint.is_empty() {
                    html_sync! { <p class="ob-hint" id={about}>{self.hint}</p> }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

fn about(id: &str) -> String {
    format!("{id}-about")
}

/// One of a few answers. A field inside belongs to it.
struct Card<'a, C = ()> {
    name: &'static str,
    value: &'static str,
    title: &'a str,
    text: &'a str,
    is_on: bool,
    more: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Card<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let id = format!("{}-{}", self.name, self.value);
        let about = about(&id);
        let has_text = !self.text.is_empty();
        html_sync! {
            <div class="ob-card pb-cut">
                <label for={id.as_str()}>
                    <input
                        class="ob-radio pb-cut"
                        type="radio"
                        id={id.as_str()}
                        name={self.name}
                        value={self.value}
                        checked={self.is_on}
                        aria-describedby={has_text.then_some(about.as_str())}
                    />
                    {self.title}
                </label>
                {has_text.then(|| html_sync! { <p id={about.as_str()}>{self.text}</p> })}
                {self.more}
            </div>
        }
        .render(cx)
    }
}

// Step 1 -------------------------------------------------------------------------------------------

/// What is known about whether GitHub reaches an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum AddressState {
    Unknown,
    Works,
    /// The server did not hear itself, which can also be because its network does not allow that.
    Unreachable,
    Bad(AddressProblem),
}

impl AddressState {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Works => "works",
            Self::Unreachable => "unreachable",
            Self::Bad(_) => "bad",
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::Unknown | Self::Works => String::new(),
            Self::Unreachable => {
                "knightsaber could not reach itself there. Some networks do not allow \
                                  that. If the address is right, go on."
                    .to_owned()
            }
            Self::Bad(problem) => problem.to_string(),
        }
    }
}

pub(in crate::admin) struct CreateForm {
    pub owner: Owner,
    pub organization: String,
    /// The name of the own account, for the name of the App.
    pub user: String,
    /// Whether the name for the chosen owner is wrong.
    pub has_bad_name: bool,
    pub address: String,
    /// Whether `PUBLIC_URL` sets the address.
    pub is_fixed: bool,
    pub state: AddressState,
    pub replaces: String,
    /// Whether the App may open a pull request with the files for proofs.
    pub adds_proof_files: bool,
}

impl CreateForm {
    /// The account that the App is named after. Empty when none was entered.
    pub fn account(&self) -> &str {
        match self.owner {
            Owner::Organization => &self.organization,
            Owner::Me => &self.user,
        }
    }
}

pub(in crate::admin) struct AppPage {
    pub form: CreateForm,
    pub can_save: bool,
    /// The name of an App whose saved keys cannot be read.
    pub unreadable: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for AppPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {Head {
                title: "Connect GitHub",
                lead: "knightsaber needs its own GitHub App. GitHub creates it for you.",
            }}
            {if !self.can_save {
                NoSecretKey { app: self.unreadable.as_deref() }.render(cx)?;
            } else {
                if let Some(name) = &self.unreadable {
                    Notice {
                        tone: "warn",
                        title: &format!("The saved keys of \"{name}\" cannot be read"),
                        text: "KNIGHTSABER_SECRET_KEY has changed. Put the old value back and restart \
                               knightsaber, or connect an App again.",
                    }.render(cx)?;
                }
                self.form.render(cx)?;
            }}
        }
        .render(cx)
    }
}

struct NoSecretKey<'a> {
    app: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for NoSecretKey<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let what = match self.app {
            Some(app) => format!("Without it, the saved keys of \"{app}\" cannot be read."),
            None => "It encrypts the keys of the App before they are saved.".to_owned(),
        };
        html_sync! {
            {Notice { tone: "warn", title: "knightsaber needs a secret key first", text: &what }}
            <ol class="ob-todo">
                <li>"Create one with " <code>"openssl rand -hex 32"</code></li>
                <li>"Add it to the .env file next to compose.yaml as " <code>"KNIGHTSABER_SECRET_KEY"</code></li>
                <li>"Run " <code>"docker compose up -d"</code> " there, then open this page again"</li>
            </ol>
            <div class="ob-act">
                {go(APP, "Check again")}
                {quiet_link(REPOS, "Skip for now")}
            </div>
        }
        .render(cx)
    }
}

/// What the App may do, with the names that GitHub has for it.
const MAY: [(&str, &str); 4] = [
    ("Read code", "Contents and Metadata: read"),
    (
        "Write comments on pull requests",
        "Pull requests and Issues: read and write",
    ),
    ("Write checks on pull requests", "Checks: read and write"),
    ("Start proofs in GitHub Actions", "Actions: read and write"),
];

impl<L: DataLoader> WebRenderSync<L> for CreateForm {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_bad = matches!(self.state, AddressState::Bad(_));
        let checked = (self.state == AddressState::Unreachable).then_some(self.address.as_str());
        let state_text = self.state.text();
        let own = if self.replaces.is_empty() {
            OWN.to_owned()
        } else {
            let query = serde_urlencoded::to_string([("replaces", &self.replaces)]);
            format!("{OWN}?{}", query.unwrap_or_default())
        };
        let hint = if self.is_fixed {
            "GitHub sends news about pull requests to it. PUBLIC_URL sets it."
        } else {
            "With a public https address, GitHub reports new pull requests right away. Without one, they \
             are found once an hour, and you can start a review at once in the panel."
        };
        html_sync! {
            <form class="ob-form" method="post" action={APP} data-create>
                <input type="hidden" name="replaces" value={self.replaces.as_str()} />
                <input type="hidden" name="checked" value={checked.unwrap_or_default()} />
                <div class="ob-two" role="radiogroup" aria-label="Where the App belongs">
                    {Card {
                        name: "owner",
                        value: "organization",
                        title: "Organization",
                        text: "",
                        is_on: self.owner == Owner::Organization,
                        more: AccountName {
                            id: "organization",
                            value: &self.organization,
                            placeholder: "Name on GitHub",
                            label: "Organization name",
                            is_bad: self.has_bad_name && self.owner == Owner::Organization,
                        },
                    }}
                    {Card {
                        name: "owner",
                        value: "me",
                        title: "My own account",
                        text: "",
                        is_on: self.owner == Owner::Me,
                        more: AccountName {
                            id: "user",
                            value: &self.user,
                            placeholder: "User name (optional)",
                            label: "Your user name on GitHub (optional)",
                            is_bad: self.has_bad_name && self.owner == Owner::Me,
                        },
                    }}
                </div>
                <div class="ob-field" data-address data-state={self.state.name()}>
                    <div class="ob-label">
                        <label for="address">
                            "Address of this server"
                            {(!self.is_fixed).then_some(" (optional)")}
                        </label>
                        <span class="ob-mark" data-tone="good" data-works>
                            {StaticRaw(CHECK)}
                            "This address works"
                        </span>
                    </div>
                    {TextField {
                        kind: TextKind::Code,
                        id: Some("address"),
                        name: Some("address"),
                        value: Some(&self.address),
                        placeholder: Some("Leave empty if there is none"),
                        disabled: self.is_fixed,
                        invalid: is_bad,
                        described_by: Some("address-state address-about"),
                        ..TextField::default()
                    }}
                    <p id="address-state" role="status">
                        {state_text.as_str()}
                    </p>
                    <p class="ob-hint" id="address-about">{hint}</p>
                </div>
                {AppPreview { account: self.account() }}
                <section class="ob-box pb-cut" aria-labelledby="may-heading">
                    <h2 id="may-heading">"What the App may do"</h2>
                    <p class="ob-hint">"GitHub does not show this when it creates the App."</p>
                    <ul>
                        {for (what, permissions) in MAY {
                            html_sync! {
                                <li data-can>
                                    {StaticRaw(CHECK)}
                                    <span>
                                        {what} " "
                                        <span class="ob-hint">{permissions}</span>
                                    </span>
                                </li>
                            }.render(cx)?;
                        }}
                        <li>{StaticRaw(CROSS)} "It never approves or merges"</li>
                    </ul>
                    <div class="ob-option">
                        {Checkbox {
                            name: "proof_files",
                            checked: self.adds_proof_files,
                            children: html_sync! {
                                "Add the files for proofs " <span class="ob-hint">"Contents and Workflows: read and write"</span>
                            },
                        }}
                        <p class="ob-hint">"Used only when you press \"Open the pull request\" under Proofs, but whoever takes over this server could change code in your repositories with it."</p>
                    </div>
                </section>
                <p class="ob-hint">{AFTER_CONFIRMING}</p>
                <div class="ob-act">
                    {main_button("Create GitHub App")}
                    {Link { href: &own, text: "I already have an App" }}
                </div>
            </form>
        }
        .render(cx)
    }
}

/// The field for the name of an account, which has its label from the card around it.
struct AccountName<'a> {
    id: &'static str,
    value: &'a str,
    placeholder: &'static str,
    label: &'static str,
    is_bad: bool,
}

impl<L: DataLoader> WebRenderSync<L> for AccountName<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let about = about(self.id);
        html_sync! {
            {TextField {
                kind: TextKind::Code,
                id: Some(self.id),
                name: Some(self.id),
                value: Some(self.value),
                placeholder: Some(self.placeholder),
                max_length: Some(39),
                invalid: self.is_bad,
                aria_label: Some(self.label),
                described_by: self.is_bad.then_some(about.as_str()),
                ..TextField::default()
            }}
            {self.is_bad.then(|| html_sync! {
                <p class="ob-error" id={about.as_str()} role="alert">
                    "Enter the name as it stands in its GitHub address."
                </p>
            })}
        }
        .render(cx)
    }
}

/// The last page before GitHub. A script sends its form at once.
pub(in crate::admin) struct SendPage {
    pub action: String,
    pub manifest: String,
}

impl<L: DataLoader> WebRenderSync<L> for SendPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {Head {
                title: "Go on at GitHub",
                lead: "GitHub shows the name of the App and one green button. Press it, and you come back here.",
            }}
            <form method="post" action={self.action} data-send>
                <input type="hidden" name="manifest" value={self.manifest} />
                <p class="ob-hint">{AFTER_CONFIRMING}</p>
                <div class="ob-act">
                    {main_button("Open GitHub")}
                    {Link { href: APP, text: "Cancel" }}
                </div>
            </form>
        }
        .render(cx)
    }
}

pub(in crate::admin) struct AppReady {
    pub name: String,
    pub owner: Option<String>,
    pub address: Option<PublicUrl>,
    /// Where the App is changed on GitHub.
    pub settings_url: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for AppReady {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let address = self.address.as_ref().map(PublicUrl::as_str);
        html_sync! {
            {Head { title: "Connect GitHub", lead: "" }}
            {AppIsReady(&self.name)}
            {(self.owner.is_some() || address.is_some()).then(|| html_sync! {
                <dl class="ob-rows pb-cut">
                    {self.owner.map(|owner| html_sync! {
                        <div><dt>"Belongs to"</dt><dd><b>{owner}</b></dd></div>
                    })}
                    {if let Some(address) = address {
                        html_sync! {
                            <div>
                                <dt>"Address of this server"</dt>
                                <dd><code>{address}</code></dd>
                            </div>
                        }.render(cx)?;
                    }}
                </dl>
            })}
            {self.settings_url.as_deref().map(|settings_url| LogoBox { settings_url })}
            <div class="ob-act">
                {go(REPOS, "Continue")}
                {Link { href: "/setup/github?replace=ask", text: "Use another App" }}
            </div>
        }
        .render(cx)
    }
}

/// Asks before an App is given up.
pub(in crate::admin) struct ReplacePage {
    pub name: String,
}

impl<L: DataLoader> WebRenderSync<L> for ReplacePage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let title = format!("knightsaber stops using \"{}\"", self.name);
        html_sync! {
            {Head { title: "Use another App", lead: "" }}
            {Notice {
                tone: "warn",
                title: &title,
                text: "It happens once the new App is ready. Reviews and rules stay, and running \
                       reviews finish first.",
            }}
            <ul class="ob-todo">
                <li>
                    "Install the new App on the same repositories within 7 days. After that, the \
                     rules of a repository without the App are deleted."
                </li>
                <li>"The old App stays on GitHub until you delete it there."</li>
            </ul>
            <div class="ob-act">
                {go("/setup/github?replace=yes", "Use another App")}
                {quiet_link(APP, "Cancel")}
            </div>
        }
        .render(cx)
    }
}

/// Tells why the way back from GitHub did not end with an App.
pub(in crate::admin) struct ArrivalPage {
    pub arrival: Arrival,
    pub app_name: Option<String>,
    /// The address of this page.
    pub again: String,
}

impl<L: DataLoader> WebRenderSync<L> for ArrivalPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let app_name = self.app_name.unwrap_or_default();
        let delete = format!(
            "If GitHub has already created an App, delete it there and start again. {WHERE_APPS_ARE}"
        );
        let (title, text) = match self.arrival {
            Arrival::Busy => (
                "One moment",
                "knightsaber is getting the keys of the App from GitHub.".to_owned(),
            ),
            Arrival::NoAnswer => (
                "GitHub does not answer",
                "The App exists on GitHub, but its keys have not arrived here yet. Try again \
                 within an hour."
                    .to_owned(),
            ),
            Arrival::Expired => (
                "That took too long",
                format!("GitHub hands out the keys of a new App for one hour. {delete}"),
            ),
            Arrival::Used => (
                "This link was already used",
                format!("It works only once, and no new App came of it. {delete}"),
            ),
            Arrival::Refused => (
                "GitHub does not hand out the keys",
                format!("It does so only once and only for an hour. {delete}"),
            ),
            Arrival::Unusable => (
                "This App cannot be used",
                format!(
                    "GitHub has created it, but it could not be set up. Delete it there and start \
                     again. {WHERE_APPS_ARE}"
                ),
            ),
            Arrival::Overtaken => (
                "Another App is connected",
                format!(
                    "knightsaber uses \"{app_name}\" since then, so the new App was not taken over. \
                     You can delete it. {WHERE_APPS_ARE}"
                ),
            ),
            Arrival::Unknown | Arrival::Connected | Arrival::AlreadyConnected => (
                "This link does not belong to you",
                format!(
                    "It only works in the browser that began, and as long as you stay signed in. \
                     {delete}"
                ),
            ),
        };
        let can_wait = matches!(self.arrival, Arrival::NoAnswer | Arrival::Busy);
        html_sync! {
            {Head { title, lead: &text }}
            <div class="ob-act">
                {if can_wait {
                    go(&self.again, "Try again").render(cx)?;
                } else if self.arrival == Arrival::Overtaken {
                    go(REPOS, "Continue").render(cx)?;
                } else {
                    go(APP, "Start again").render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

/// The form for an App that exists already.
#[derive(Default)]
pub(in crate::admin) struct OwnPage {
    pub client_id: String,
    pub replaces: String,
    pub problem: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for OwnPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let back = if self.replaces.is_empty() {
            APP
        } else {
            "/setup/github?replace=yes"
        };
        html_sync! {
            {Head {
                title: "Use your own App",
                lead: "You find these values in the settings of your App on GitHub.",
            }}
            {self.problem.map(|problem| html_sync! {
                <p class="ob-error" role="alert">{problem}</p>
            })}
            <form class="ob-form" method="post" action={OWN} enctype="multipart/form-data" data-busy>
                <input type="hidden" name="replaces" value={self.replaces} />
                {Labeled {
                    id: "client_id",
                    label: "Client ID",
                    problem: None,
                    hint: "",
                    control: TextField {
                        kind: TextKind::Code,
                        id: Some("client_id"),
                        name: Some("client_id"),
                        value: Some(&self.client_id),
                        placeholder: Some("Iv23li..."),
                        max_length: Some(100),
                        required: true,
                        ..TextField::default()
                    },
                }}
                {Labeled {
                    id: "private_key",
                    label: "Private key",
                    problem: None,
                    hint: "The .pem file from GitHub. Stored encrypted and never shown again.",
                    control: html_sync! {
                        <input
                            type="file"
                            id="private_key"
                            name="private_key"
                            accept=".pem"
                            aria-describedby="private_key-about"
                            data-input
                            data-slot="input"
                            required
                        />
                    },
                }}
                {Labeled {
                    id: "webhook_secret",
                    label: "Webhook secret",
                    problem: None,
                    hint: "",
                    control: TextField {
                        kind: TextKind::Secret,
                        id: Some("webhook_secret"),
                        name: Some("webhook_secret"),
                        required: true,
                        ..TextField::default()
                    },
                }}
                <div class="ob-act">
                    {main_button("Check and save")}
                    {Link { href: back, text: "Create a new App instead" }}
                </div>
            </form>
        }
        .render(cx)
    }
}

// Step 2 -------------------------------------------------------------------------------------------

/// Whether an event of GitHub has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum Waiting {
    Over,
    Yet,
    TooLong,
    /// There is no address that GitHub could send one to.
    Never,
}

pub(in crate::admin) struct AccountRepos {
    name: String,
    manage_url: Option<String>,
    repos: Vec<String>,
}

impl From<&Account> for AccountRepos {
    fn from(account: &Account) -> Self {
        Self {
            name: account.name.clone(),
            manage_url: account.manage_url.clone(),
            repos: account
                .repos
                .iter()
                .flatten()
                .map(|repo| repo.full_name.clone())
                .collect(),
        }
    }
}

pub(in crate::admin) enum ReposPage {
    NoApp,
    NoAnswer {
        app_name: String,
    },
    NotInstalled {
        app_name: String,
        install_url: String,
        settings_url: String,
        /// Accounts that have the App, but are not allowed.
        strangers: Vec<String>,
        /// Allowed accounts that have switched the App off on GitHub.
        suspended: Vec<String>,
        /// Allowed accounts whose repositories GitHub did not list.
        unlisted: Vec<String>,
    },
    AskedOwner {
        app_name: String,
        account: String,
        install_url: String,
    },
    Connected {
        app_name: String,
        accounts: Vec<AccountRepos>,
        install_url: String,
        waiting: Waiting,
        address: Option<PublicUrl>,
        settings_url: String,
    },
}

impl<L: DataLoader> WebRenderSync<L> for ReposPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self {
            Self::NoApp => html_sync! {
                {Head { title: "Choose repositories", lead: "" }}
                {Notice {
                    tone: "warn",
                    title: "The GitHub App comes first",
                    text: "Without it, knightsaber cannot see any repositories.",
                }}
                <div class="ob-act">
                    {go(APP, "Create the GitHub App")}
                    {quiet_link(PROVIDER, "Skip for now")}
                </div>
            }
            .render(cx),
            Self::NoAnswer { app_name } => html_sync! {
                {AppIsReady(&app_name)}
                {Head { title: "Choose repositories", lead: "" }}
                {Notice {
                    tone: "bad",
                    title: "GitHub does not answer",
                    text: "knightsaber cannot tell where the App is installed. Try again in a moment.",
                }}
                <div class="ob-act">
                    {go(REPOS, "Check again")}
                    {quiet_link(PROVIDER, "Skip for now")}
                </div>
            }
            .render(cx),
            Self::NotInstalled {
                app_name,
                install_url,
                settings_url,
                strangers,
                suspended,
                unlisted,
            } => {
                let strangers = (!strangers.is_empty())
                    .then(|| format!("{} installed it, but not allowed yet", names(&strangers)));
                let unlisted = (!unlisted.is_empty())
                    .then(|| format!("The repositories of {} could not be listed", names(&unlisted)));
                html_sync! {
                    {AppIsReady(&app_name)}
                    {Head {
                        title: "Choose repositories",
                        lead: "You choose them on GitHub and come back here.",
                    }}
                    {for account in &suspended {
                        Suspended(account).render(cx)?;
                    }}
                    {if let Some(title) = &unlisted {
                        Notice {
                            tone: "bad",
                            title,
                            text: "This page asks GitHub again by itself.",
                        }.render(cx)?;
                    }}
                    {if let Some(title) = &strangers {
                        Notice {
                            tone: "warn",
                            title,
                            text: "knightsaber only works for accounts that you allow in Settings \
                                   under GitHub.",
                        }.render(cx)?;
                    }}
                    {LogoBox { settings_url: &settings_url }}
                    <div class="ob-act">
                        {if suspended.is_empty() {
                            go(&install_url, "Install on GitHub").render(cx)?;
                        } else {
                            quiet_link(&install_url, "Install on another account").render(cx)?;
                        }}
                        {quiet_link(PROVIDER, "Skip for now")}
                    </div>
                }
                .render(cx)
            }
            Self::AskedOwner {
                app_name,
                account,
                install_url,
            } => {
                let lead =
                    format!("You asked for the App, but only an owner of {account} can allow it.");
                html_sync! {
                    {AppIsReady(&app_name)}
                    {Head { title: "Waiting for an owner", lead: &lead }}
                    <div class="ob-notice pb-cut" data-tone="warn">
                        {wait("GitHub has sent the owners an email")}
                        <span>"This page goes on by itself once somebody approves."</span>
                    </div>
                    <p class="ob-copy">
                        <span>"Link for the owner"</span>
                        <code>{install_url.as_str()}</code>
                    </p>
                    <div class="ob-act">
                        <button
                            type="button"
                            data-button
                            data-color="secondary"
                            data-variant="outline"
                            data-copy={install_url.as_str()}
                        >
                            "Copy link for the owner"
                        </button>
                        {quiet_link(PROVIDER, "Skip for now")}
                    </div>
                }
                .render(cx)
            }
            Self::Connected {
                app_name,
                accounts,
                install_url,
                waiting,
                address,
                settings_url,
            } => {
                let address = address.as_ref().map(PublicUrl::as_str);
                let late = format!(
                    "GitHub may not reach {}. Check your firewall or proxy, and that the webhook of \
                     the App is active on GitHub. Without events, reviews start up to an hour late.",
                    address.unwrap_or("this server")
                );
                html_sync! {
                    {AppIsReady(&app_name)}
                    {Head { title: "Repositories connected", lead: "" }}
                    <div class="ob-rows pb-cut">
                        {for account in accounts {
                            AccountRows { account, install_url: &install_url }.render(cx)?;
                        }}
                        <div role="status">
                            {match waiting {
                                Waiting::Over => good("First event from GitHub received").render(cx)?,
                                Waiting::Never => {
                                    html_sync! { <span class="ob-hint">{SEARCHES}</span> }.render(cx)?;
                                }
                                Waiting::Yet | Waiting::TooLong => {
                                    wait("Waiting for the first event from GitHub").render(cx)?;
                                }
                            }}
                        </div>
                    </div>
                    {if waiting == Waiting::TooLong {
                        Notice {
                            tone: "bad",
                            title: "Nothing has arrived for 2 minutes",
                            text: &late,
                        }.render(cx)?;
                    }}
                    <div class="ob-act">
                        {if matches!(waiting, Waiting::Over | Waiting::Never) {
                            go(PROVIDER, "Continue").render(cx)?;
                        } else {
                            html_sync! {
                                {quiet_link(PROVIDER, "Continue anyway")}
                                {Link { href: REPOS, text: "Check again" }}
                            }.render(cx)?;
                        }}
                    </div>
                    {LogoBox { settings_url: &settings_url }}
                }
                .render(cx)
            }
        }
    }
}

struct AccountRows<'a> {
    account: AccountRepos,
    install_url: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for AccountRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let AccountRepos {
            name,
            manage_url,
            repos,
        } = self.account;
        let title = format!(
            "{name}, {}",
            counted(repos.len(), "repository", "repositories")
        );
        let label = format!("Change the repositories of {name} on GitHub");
        let url = manage_url.as_deref().unwrap_or(self.install_url);
        let hidden = repos.len().saturating_sub(MAX_REPOS);
        html_sync! {
            <div>
                <b>{title}</b>
                {small_link(url, "Change on GitHub", Some(&label))}
            </div>
            {for repo in repos.iter().take(MAX_REPOS) {
                html_sync! {
                    <div><code>{repo.as_str()}</code> {good("Connected")}</div>
                }.render(cx)?;
            }}
            {(hidden > 0).then(|| html_sync! {
                <div><span class="ob-hint">"and " {hidden} " more"</span></div>
            })}
        }
        .render(cx)
    }
}

// Step 3 -------------------------------------------------------------------------------------------

pub(in crate::admin) struct ProviderPage {
    pub place: Place,
    /// Those that are connected, with their names.
    pub own_servers: Vec<(GatewayKind, String)>,
    /// Whether every provider is offered, or only the best known ones.
    pub shows_all: bool,
    /// Where the key of the chosen provider comes from, once it has one that works.
    pub source: Option<KeySource>,
    pub key_end: Option<String>,
    /// Empty for all but an own server.
    pub fields: ServerFields,
    /// What finds bugs, and what does the rest. Missing without a working key.
    pub models: Option<[Option<String>; 2]>,
    pub can_save_keys: bool,
    pub refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for ProviderPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let place = self.place;
        let is_own = place.is_own_server();
        let is_connected = self.source.is_some();
        let is_in_env = self.source == Some(KeySource::Env);
        let is_featured = FEATURED.map(Place::Provider).contains(&place);
        let shows_all = self.shows_all || !(is_featured || is_own);
        let kinds = if shows_all {
            &GatewayKind::ALL[..]
        } else {
            &FEATURED[..]
        };
        let kinds = kinds.iter().filter(|kind| !kind.is_own_server());
        let connected = self.own_servers.iter();
        let connected = connected.map(|(kind, name)| (Place::Provider(*kind), name.as_str()));
        let known = KnownServer::ALL.map(|server| (Place::New(server), server.name()));
        let problem = self.refusal.as_ref().map(|refusal| match refusal {
            Refusal::KeyRefused(gateway) => format!(
                "{gateway} does not accept this key. Copy it again and check that it is active."
            ),
            other => other.to_string(),
        });
        let has_bad_address = matches!(self.refusal, Some(Refusal::BadAddress(_)))
            || (is_own && matches!(self.refusal, Some(Refusal::NoAnswer(_))));
        let has_bad_name = matches!(self.refusal, Some(Refusal::BadName(_)));
        let has_bad_header = matches!(self.refusal, Some(Refusal::BadHeader(_)));
        let has_bad_models = matches!(
            self.refusal,
            Some(Refusal::NoList(_) | Refusal::BadModels(_) | Refusal::ModelFailed { .. })
        );
        let problem_if = |is_here: bool| problem.as_deref().filter(|_| is_here);
        let is_elsewhere = has_bad_address || has_bad_name || has_bad_header || has_bad_models;
        let address_problem = problem_if(has_bad_address);
        let key_problem = problem_if(!is_elsewhere);
        let fields = &self.fields;
        let asks_header = place.is_custom() && self.can_save_keys;
        let asks_models = place.is_custom() || has_bad_models;
        let key_end = self.key_end.unwrap_or_default();
        let saved_key = if key_end.is_empty() {
            "Saved".to_owned()
        } else {
            format!("Saved, ends with {key_end}")
        };
        let all = format!("{PROVIDER}?p={}&all=true", place.id());
        let needs_secret = !self.can_save_keys && !is_connected && !is_own;
        html_sync! {
            {Head {
                title: "Add an AI provider",
                lead: "It reads the code and writes the reviews. You can add more later.",
            }}
            <nav class="ob-tiles" aria-label="Provider">
                {for kind in kinds.copied() {
                    PlaceTile {
                        place: Place::Provider(kind),
                        name: &kind.name(),
                        is_on: place == Place::Provider(kind),
                        shows_all,
                    }.render(cx)?;
                }}
            </nav>
            {(!shows_all).then(|| html_sync! {
                <p class="ob-all">{Link { href: &all, text: "Show all providers" }}</p>
            })}
            <h2 class="pb-small-title" id="own-servers">{OWN_SERVERS}</h2>
            <nav class="ob-tiles" aria-labelledby="own-servers">
                {for (one, name) in connected.chain(known) {
                    PlaceTile { place: one, name, is_on: one == place, shows_all }.render(cx)?;
                }}
            </nav>
            <form class="ob-form" method="post" action={PROVIDER} data-busy>
                <input type="hidden" name="provider" value={place.id().as_ref()} />
                {is_own.then(|| Labeled {
                    id: "name",
                    label: "Name",
                    problem: problem_if(has_bad_name),
                    hint: "Tells this server from others that you add later",
                    control: TextField {
                        id: Some("name"),
                        name: Some("name"),
                        value: Some(&fields.name),
                        required: true,
                        invalid: has_bad_name,
                        described_by: Some("name-about"),
                        ..TextField::default()
                    },
                })}
                {is_own.then(|| Labeled {
                    id: "server",
                    label: "Address of your server",
                    problem: address_problem,
                    hint: ADDRESS_HINT,
                    control: TextField {
                        kind: TextKind::Code,
                        id: Some("server"),
                        name: Some("address"),
                        value: Some(&fields.address),
                        placeholder: Some("http://my-server:8000/v1"),
                        required: true,
                        invalid: address_problem.is_some(),
                        described_by: Some("server-about"),
                        ..TextField::default()
                    },
                })}
                {if needs_secret {
                    Notice {
                        tone: "warn",
                        title: "knightsaber needs a secret key first",
                        text: super::super::notice::NO_SECRET,
                    }.render(cx)?;
                } else {
                    html_sync! {
                        <div class="ob-field">
                            <div class="ob-label">
                                <label for="key">
                                    {if is_own { "API key, if it needs one" } else { "API key" }}
                                </label>
                                {is_connected.then(|| good("Key works"))}
                            </div>
                            {TextField {
                                kind: TextKind::Secret,
                                id: Some("key"),
                                name: Some("key"),
                                placeholder: match self.source {
                                    Some(KeySource::Env) => Some("From .env"),
                                    Some(KeySource::Saved) => Some(&saved_key),
                                    _ => None,
                                },
                                required: !is_connected && !is_own,
                                disabled: !self.can_save_keys,
                                invalid: key_problem.is_some(),
                                described_by: Some("key-about"),
                                ..TextField::default()
                            }}
                            {if let Some(problem) = key_problem {
                                html_sync! {
                                    <p class="ob-error" id="key-about" role="alert">{problem}</p>
                                }.render(cx)?;
                            } else {
                                let hint = if is_in_env {
                                    "It comes from .env. A key that you enter here is used instead."
                                } else if is_own && self.refusal.is_some() {
                                    KEY_AGAIN
                                } else {
                                    "Stored encrypted and never shown again"
                                };
                                html_sync! { <p class="ob-hint" id="key-about">{hint}</p> }
                                    .render(cx)?;
                            }}
                        </div>
                    }.render(cx)?;
                }}
                {(is_own && asks_header).then(|| Labeled {
                    id: "header",
                    label: "Header for the key",
                    problem: problem_if(has_bad_header),
                    hint: HEADER_HINT,
                    control: TextField {
                        invalid: has_bad_header,
                        described_by: Some("header-about"),
                        ..header_field(&fields.header)
                    },
                })}
                {(is_own && asks_models).then(|| Labeled {
                    id: "models",
                    label: "Models, if it does not list them",
                    problem: problem_if(has_bad_models),
                    hint: MODELS_HINT,
                    control: TextArea {
                        invalid: has_bad_models,
                        described_by: Some("models-about"),
                        ..models_area(&fields.models)
                    },
                })}
                {self.models.map(|models| ModelRows { models, is_own })}
                <div class="ob-act">
                    {(!needs_secret).then(|| {
                        main_button(match (is_connected, is_own) {
                            (true, _) => "Continue",
                            (false, true) => "Test server",
                            (false, false) => "Test key",
                        })
                    })}
                    {(!is_connected).then(|| quiet_link(START, "Skip for now"))}
                </div>
            </form>
        }
        .render(cx)
    }
}

/// Something that can be connected, as a link to its form.
struct PlaceTile<'a> {
    place: Place,
    name: &'a str,
    is_on: bool,
    shows_all: bool,
}

impl<L: DataLoader> WebRenderSync<L> for PlaceTile<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let href = format!(
            "{PROVIDER}?p={}{}",
            self.place.id(),
            if self.shows_all { "&all=true" } else { "" },
        );
        let tone = if self.is_on {
            TileTone::On
        } else {
            TileTone::Off
        };
        html_sync! {
            <a class="pb-cut" href={href} aria-current={self.is_on.then_some("true")}>
                {self.place.tile(tone)}
                <span>{self.name}</span>
            </a>
        }
        .render(cx)
    }
}

struct ModelRows {
    models: [Option<String>; 2],
    is_own: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ModelRows {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let [Some(finder), Some(helper)] = self.models else {
            return Notice {
                tone: "warn",
                title: "No suitable model found",
                text: "This provider lists no model with a known price. Choose the models on the \
                       Prompts page, or use another provider.",
            }
            .render(cx);
        };
        html_sync! {
            <dl class="ob-rows pb-cut">
                <div><dt>"Finds bugs"</dt><dd><code>{finder}</code></dd></div>
                <div><dt>"Checks and summarizes"</dt><dd><code>{helper}</code></dd></div>
            </dl>
            <p class="ob-hint">
                "You can change the models on the Prompts page."
                {self.is_own.then_some(" They count as free until you set a price in Settings.")}
            </p>
        }
        .render(cx)
    }
}

// Step 4 -------------------------------------------------------------------------------------------

pub(in crate::admin) struct StartPage {
    pub is_live: bool,
    pub daily_usd: String,
    pub problem: Option<String>,
    pub progress: Progress,
    pub has_no_address: bool,
}

impl<L: DataLoader> WebRenderSync<L> for StartPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let page = self;
        let progress = &page.progress;
        let is_ready = progress.first_open() == Step::Start;
        let head = if is_ready {
            Head {
                title: "Ready",
                lead: "",
            }
        } else {
            Head {
                title: "Almost ready",
                lead: "You can finish the open steps now or later. Reviews start when all are done.",
            }
        };
        html_sync! {
            {head}
            <form class="ob-form" method="post" action={START} data-busy>
                <div class="ob-stack" role="radiogroup" aria-label="Mode">
                    {Card {
                        name: "mode",
                        value: "silent",
                        title: "Silent",
                        text: "Reviews are saved here. Nothing is posted.",
                        is_on: !page.is_live,
                        more: (),
                    }}
                    {Card {
                        name: "mode",
                        value: "live",
                        title: "Live",
                        text: "Findings are posted on pull requests.",
                        is_on: page.is_live,
                        more: (),
                    }}
                </div>
                <div class="ob-rows pb-cut">
                    <div>
                        <label for="daily_usd">"Spending limit per day"</label>
                        <span class="ob-usd">
                            {AmountStepper {
                                id: "daily_usd",
                                name: "daily_usd",
                                label: "Spending limit per day",
                                value: &page.daily_usd,
                                unit: AmountUnit::Dollars,
                                min: Limits::LOWEST_USD,
                                max: Limits::HIGHEST_USD,
                                autofocus: false,
                            }}
                            <span aria-hidden="true">"USD"</span>
                        </span>
                    </div>
                </div>
                {if let Some(problem) = page.problem.as_deref() {
                    html_sync! { <p class="ob-error" role="alert">{problem}</p> }.render(cx)?;
                }}
                <ul class="ob-rows pb-cut">
                    {for step in [Step::App, Step::Repos, Step::Provider] {
                        let label = format!("Set up {}", step.name());
                        html_sync! {
                            <li>
                                <span>{step.name()}</span>
                                {if let Some(result) = progress.result(step) {
                                    good(&result).render(cx)?;
                                } else {
                                    small_link(step.path(), "Set up", Some(&label)).render(cx)?;
                                }}
                            </li>
                        }.render(cx)?;
                    }}
                </ul>
                <div class="ob-act">
                    {main_button("Open the dashboard")}
                    {is_ready.then(|| html_sync! {
                        <span class="ob-hint">
                            {if page.has_no_address {
                                SEARCHES
                            } else {
                                "Open a pull request to see the first review."
                            }}
                        </span>
                    })}
                </div>
            </form>
        }
        .render(cx)
    }
}

//! What the list of providers, the page of one, and the steps to add one have in common.

use knightsaber_llm::{CallProblem, GatewayKind, RetentionControl};
use knightsaber_ui::components::{
    Badge, BadgeVariant, Button, ButtonColor, ButtonSize, ButtonType, ButtonVariant, Progress,
};
use knightsaber_ui::parts::{ActionButton, Dot, LetterTile, TileTone};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::price;
use crate::admin::notice::{Done, Refusal};
use crate::providers::{KeySource, Model, Promise, Provider};
use crate::settings::Settings;

/// Tells what came of a form, and stays where the reader is looking.
pub(super) struct Note<'a> {
    pub done: Option<Done>,
    pub refusal: Option<&'a Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for Note<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(refusal) = self.refusal {
            let text = refusal.to_string();
            return html_sync! { <p class="pb-note is-error" role="alert">{text}</p> }.render(cx);
        }
        let Some(done) = self.done else {
            return Ok(());
        };
        let text = done.to_string();
        html_sync! { <p class="pb-note" role="status">{text}</p> }.render(cx)
    }
}

pub(super) fn tile(kind: GatewayKind, tone: TileTone) -> LetterTile<'static> {
    LetterTile {
        letters: kind.initials(),
        tone,
    }
}

impl Provider {
    pub(super) fn tone(&self) -> TileTone {
        match self.state() {
            State::Off => TileTone::Off,
            State::KeyRefused | State::Unreadable => TileTone::Bad,
            State::Connected | State::OutOfCredit | State::NotTested => TileTone::On,
        }
    }

    pub(super) fn state(&self) -> State {
        match self.problem {
            _ if !self.is_on => State::Off,
            _ if self.source == KeySource::Unreadable => State::Unreadable,
            Some(CallProblem::KeyRefused) => State::KeyRefused,
            Some(CallProblem::OutOfCredit) => State::OutOfCredit,
            _ if self.accepted_at.is_none() => State::NotTested,
            _ => State::Connected,
        }
    }
}

/// How a provider stands, in the words of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Connected,
    KeyRefused,
    Unreadable,
    OutOfCredit,
    /// The provider was not asked yet, or did not answer.
    NotTested,
    Off,
}

impl State {
    /// Whether nothing works before someone enters another key.
    pub fn needs_key(self) -> bool {
        matches!(self, Self::KeyRefused | Self::Unreadable)
    }
}

impl<L: DataLoader> WebRenderSync<L> for State {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (variant, text) = match self {
            Self::Connected => (BadgeVariant::Success, "Connected"),
            Self::KeyRefused => (BadgeVariant::Destructive, "Key refused"),
            Self::Unreadable => (BadgeVariant::Destructive, "Key cannot be read"),
            Self::OutOfCredit => (BadgeVariant::Warning, "Out of credit"),
            Self::NotTested => (BadgeVariant::Secondary, "Not tested yet"),
            Self::Off => (BadgeVariant::Secondary, "Off"),
        };
        Badge {
            variant,
            children: Some(html_sync! {
                {Dot}
                {text}
            }),
            ..Badge::default()
        }
        .render(cx)
    }
}

/// What a provider promises about the data that it is sent, and what that rests on.
pub(super) struct DataPromise<'a>(pub &'a Provider);

impl DataPromise<'_> {
    fn state(&self) -> (BadgeVariant, &'static str) {
        let control = self.0.kind.zero_retention().control;
        match (&self.0.promise, control) {
            (Promise::NotNeeded, RetentionControl::PerCall) => {
                (BadgeVariant::Secondary, "Can be asked for")
            }
            (Promise::NotNeeded, RetentionControl::ByAccount) => {
                (BadgeVariant::Secondary, "Depends on your account")
            }
            (Promise::NotNeeded, RetentionControl::Unavailable) => {
                (BadgeVariant::Secondary, "Not offered")
            }
            (Promise::Documented, _) | (Promise::NotNeeded, RetentionControl::ByDefault) => {
                (BadgeVariant::Success, "By default, say its docs")
            }
            (Promise::PerCall(_), _) => (BadgeVariant::Success, "Asked for on every call"),
            (Promise::Confirmed, _) => (BadgeVariant::Secondary, "Confirmed by you, not checked"),
            (Promise::NotConfirmed, _) => (BadgeVariant::Warning, "Not confirmed, not used"),
            (Promise::NoList, _) => (BadgeVariant::Destructive, "No answer, not used"),
            (Promise::Denied, _) => (
                BadgeVariant::Destructive,
                "Your account keeps data, not used",
            ),
            (Promise::NotOffered, _) => (BadgeVariant::Destructive, "Not offered, not used"),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for DataPromise<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (variant, text) = self.state();
        let facts = self.0.kind.zero_retention();
        html_sync! {
            {Badge { variant, children: Some(text), ..Badge::default() }}
            <p class="pb-promise">
                {facts.note}
                {if let Some(source) = facts.source {
                    html_sync! {
                        " "
                        <a class="pb-link" href={source} target="_blank" rel="noreferrer">
                            "Source"
                            <span class="pb-sr">" for " {self.0.kind.name()}</span>
                        </a>
                    }.render(cx)?;
                }}
            </p>
        }
        .render(cx)
    }
}

/// Lets the operator say that the account has zero data retention, where nobody else can know it.
pub(super) struct ConfirmData<'a> {
    pub provider: &'a Provider,
    /// The page to come back to. Missing for the page of the provider.
    pub back: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for ConfirmData<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (value, text) = match self.provider.promise {
            Promise::NotConfirmed => ("true", "My account has it"),
            Promise::Confirmed | Promise::Denied => ("false", "Take back"),
            _ => return Ok(()),
        };
        let kind = self.provider.kind;
        let action = format!("/settings/{}/retention", kind.id());
        html_sync! {
            <form method="post" action={action} data-inplace>
                {if let Some(back) = self.back {
                    html_sync! { <input type="hidden" name="back" value={back} /> }.render(cx)?;
                }}
                {ActionButton {
                    size: Some(ButtonSize::Sm),
                    ..ActionButton::new("has_it", value, html_sync! {
                        {text}
                        <span class="pb-sr">", " {kind.name()}</span>
                    })
                }}
            </form>
        }
        .render(cx)
    }
}

/// For a model that cannot be called while zero data retention is on.
pub(super) struct KeepsDataTag;

impl<L: DataLoader> WebRenderSync<L> for KeepsDataTag {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { " " <span class="pb-tag" data-tone="must">{NO_ROUTE}</span> }.render(cx)
    }
}

pub(super) const NO_ROUTE: &str = "No zero retention";

/// What was spent of a limit, with a bar.
pub(super) struct Meter {
    pub spent_usd: f64,
    pub limit_usd: f64,
    pub label: &'static str,
}

impl Meter {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is between 0 and 100"
    )]
    pub fn percent(&self) -> u8 {
        let share = self.spent_usd / self.limit_usd * 100.0;
        share.round().clamp(0.0, 100.0) as u8
    }
}

impl<L: DataLoader> WebRenderSync<L> for Meter {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let percent = self.percent();
        Progress {
            value: percent,
            class: Some(if percent > 80 {
                "pb-meter is-near"
            } else {
                "pb-meter"
            }),
            aria_label: Some(self.label),
            ..Progress::new()
        }
        .render(cx)
    }
}

const MAX_USERS: usize = 3;

/// The steps and prompts that use a model, as tags.
pub(super) struct UsedBy(pub Vec<String>);

impl UsedBy {
    pub fn of(settings: &Settings, kind: GatewayKind, model: &Model) -> Self {
        Self(settings.users_of(kind, Some(&model.id)))
    }
}

impl<L: DataLoader> WebRenderSync<L> for UsedBy {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if self.0.is_empty() {
            return html_sync! { <span class="pb-quiet">"Not used"</span> }.render(cx);
        }
        // One name takes no more room than the number of those that are hidden.
        let shown = if self.0.len() > MAX_USERS + 1 {
            MAX_USERS
        } else {
            self.0.len()
        };
        let hidden = self.0.len() - shown;
        let rest = self.0[shown..].join(", ");
        html_sync! {
            <span class="pb-counts">
                {for name in self.0.iter().take(shown) {
                    html_sync! { <span class="pb-tag">{name.as_str()}</span> }.render(cx)?;
                }}
                {(hidden > 0).then_some(html_sync! {
                    <span class="pb-tag" title={rest}>"+" {hidden}</span>
                })}
            </span>
        }
        .render(cx)
    }
}

/// One price for a million tokens. Missing ones are a dash.
pub(super) struct PriceText(pub Option<f64>);

impl<L: DataLoader> WebRenderSync<L> for PriceText {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self.0 {
            None => "-".render(cx),
            Some(0.0) => html_sync! { <span class="pb-free">"Free"</span> }.render(cx),
            Some(usd) => price(usd).render(cx),
        }
    }
}

/// The button of a form that is saved as soon as it changes. Only seen without a script.
pub(super) struct SaveWithoutScript;

impl<L: DataLoader> WebRenderSync<L> for SaveWithoutScript {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-no-script">{quiet_button("Save")}</div>
        }
        .render(cx)
    }
}

/// A button for something that is neither the main thing to do nor dangerous.
pub(super) fn quiet_button(text: &'static str) -> Button<&'static str> {
    Button {
        button_type: ButtonType::Submit,
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        children: Some(text),
        ..Button::default()
    }
}

/// How much a model reads, never more than it can.
pub(super) fn tokens(count: i64) -> String {
    match count {
        1_000_000.. => {
            let tenths = count / 100_000;
            match tenths % 10 {
                0 => format!("{}M", tenths / 10),
                rest => format!("{}.{rest}M", tenths / 10),
            }
        }
        1_000.. => format!("{}k", count / 1_000),
        count => count.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_context_is_never_shown_larger_than_it_is() {
        let shown = [128_000, 131_072, 1_000_000, 1_048_576, 1_990_000, 512].map(tokens);
        assert_eq!(shown, ["128k", "131k", "1M", "1M", "1.9M", "512"]);
    }

    #[test]
    fn a_meter_is_never_more_than_full() {
        let percent = |spent_usd, limit_usd| {
            let label = "";
            Meter {
                spent_usd,
                limit_usd,
                label,
            }
            .percent()
        };
        assert_eq!(
            [percent(0.0, 5.0), percent(4.0, 5.0), percent(9.0, 5.0)],
            [0, 80, 100]
        );
    }
}

//! What the pages of the panel show. The look comes from `knightsaber-ui`.

pub(super) mod add_provider;
pub(super) mod agent_setup;
pub(super) mod answers;
pub(super) mod app_look;
mod calls;
pub(super) mod columns;
pub(super) mod connection;
pub(super) mod file_icon;
mod file_tree;
pub(super) mod files;
mod finding;
pub(super) mod github;
pub(super) mod guide_picks;
pub(super) mod guides;
mod highlight;
pub(super) mod home;
pub(super) mod knowledge;
pub(super) mod list;
pub(super) mod logs;
pub(super) mod model_fields;
pub(crate) mod on_github;
pub(super) mod prompts;
pub(super) mod proofs;
pub(super) mod provider;
mod provider_parts;
pub(super) mod replace;
pub(super) mod review;
pub(super) mod reviews;
mod scans;
pub(super) mod settings;
pub(super) mod setup;
pub(super) mod sign_in;
pub(super) mod starts;
mod tickets;
mod words;

use std::borrow::Cow;

use axum::response::{Html, IntoResponse, Response};
use knightsaber_ui::assets::Asset;
use knightsaber_ui::components::{Button, ButtonColor, ButtonSize, ButtonType, ButtonVariant};
use knightsaber_ui::icons;
use knightsaber_ui::layouts::{Document, NavLink, Shell};
use knightsaber_ui::parts::ButtonLink;
use proa::WebRenderSync;

use super::PageError;
use super::agent_setup::{GUIDES, KNOWLEDGE, PROMPTS, PROOFS};
use starts::Starts;

pub(super) static SCRIPT: Asset = Asset::new(
    "/assets/pages.js",
    "text/javascript",
    include_bytes!("../../../assets/pages.js"),
);

/// The pages that the side of every page links to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Nav {
    Home,
    Reviews,
    Prompts,
    Guides,
    Proofs,
    Knowledge,
    Logs,
    Settings,
}

impl Nav {
    const ALL: [Self; 8] = [
        Self::Home,
        Self::Reviews,
        Self::Prompts,
        Self::Guides,
        Self::Proofs,
        Self::Knowledge,
        Self::Logs,
        Self::Settings,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Settings => "Settings",
            Self::Reviews => "Reviews",
            Self::Prompts => "Prompts",
            Self::Guides => "Guides",
            Self::Proofs => "Proofs",
            Self::Knowledge => "Knowledge",
            Self::Logs => "Logs",
        }
    }

    fn link(self, current: Self) -> NavLink {
        let (href, icon) = match self {
            Self::Home => ("/", icons::HOME),
            Self::Settings => ("/settings", icons::SETTINGS),
            Self::Reviews => ("/reviews", icons::REVIEWS),
            Self::Prompts => (PROMPTS, icons::PROMPTS),
            Self::Guides => (GUIDES, icons::GUIDES),
            Self::Proofs => (PROOFS, icons::PROOFS),
            Self::Knowledge => (KNOWLEDGE, icons::KNOWLEDGE),
            Self::Logs => ("/logs", icons::LOGS),
        };
        NavLink {
            href,
            label: self.title(),
            icon,
            is_current: self == current,
        }
    }
}

/// One page for someone who is signed in.
pub(super) struct Page<C> {
    pub nav: Nav,
    pub refresh_seconds: Option<u8>,
    pub starts: Starts,
    pub content: C,
}

impl<C: WebRenderSync> Page<C> {
    pub fn respond(self) -> Result<Response, PageError> {
        let links = Nav::ALL.map(|page| page.link(self.nav));
        let document = Document {
            title: self.nav.title(),
            refresh_seconds: self.refresh_seconds,
            script: &SCRIPT,
            content: Shell {
                links: &links,
                is_live: self.starts.is_live,
                sign_out: "/sign-out",
                strip: self.starts,
                content: self.content,
            },
        };
        Ok(Html(document.into_html()?).into_response())
    }
}

/// The button that sends a form.
pub(super) fn main_button<C: Default>(text: C) -> Button<C> {
    Button {
        button_type: ButtonType::Submit,
        children: Some(text),
        ..Button::default()
    }
}

/// A link that stands back beside the button of a form.
pub(super) fn quiet_link<'a>(href: &'a str, text: &'a str) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        href,
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        children: text,
        ..ButtonLink::default()
    }
}

/// The same for a line of a list.
pub(super) fn small_link<'a>(
    href: &'a str,
    text: &'a str,
    aria_label: Option<&'a str>,
) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        size: Some(ButtonSize::Sm),
        aria_label,
        ..quiet_link(href, text)
    }
}

/// A link to where something can be looked at or done.
pub(super) fn link_button<'a>(
    href: &'a str,
    text: &'a str,
    aria_label: Option<&'a str>,
) -> ButtonLink<'a, &'a str> {
    ButtonLink {
        id: None,
        href,
        size: Some(ButtonSize::Sm),
        color: Some(ButtonColor::Primary),
        variant: Some(ButtonVariant::Outline),
        aria_label,
        children: text,
    }
}

/// Never shows a small amount as nothing.
pub(super) fn dollars(usd: f64) -> String {
    if usd > 0.0 && usd < 0.005 {
        "under $0.01".to_owned()
    } else {
        // An empty sum is -0.0, and adding zero drops the sign.
        format!("${:.2}", usd + 0.0)
    }
}

/// Shows a price for a million tokens. Small ones need more digits.
pub(super) fn price(usd: f64) -> String {
    match usd {
        0.0 => "Free".to_owned(),
        usd if usd < 0.01 => format!("${usd:.4}"),
        usd if usd < 0.1 => format!("${usd:.3}"),
        usd => format!("${usd:.2}"),
    }
}

/// An amount as it stands in a form. Shows whole cents, but never rounds away what was saved.
pub(super) fn amount(usd: f64) -> String {
    let cents = format!("{usd:.2}");
    if cents.parse() == Ok(usd) {
        cents
    } else {
        usd.to_string()
    }
}

pub(super) fn duration(ms: i64) -> String {
    let seconds = ms.max(0).unsigned_abs().div_ceil(1000);
    match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds} s"),
        (minutes, 0) => format!("{minutes} min"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

/// `1 finding`, `2 findings`.
pub(super) fn counted(count: impl TryInto<i64>, one: &str, many: &str) -> String {
    let count = count.try_into().unwrap_or(i64::MAX);
    format!("{count} {}", if count == 1 { one } else { many })
}

pub(super) fn age(elapsed: time::Duration) -> String {
    match elapsed.whole_minutes() {
        ..1 => "just now".to_owned(),
        minutes @ 1..60 => format!("{minutes} min ago"),
        minutes @ 60..1440 => format!("{} h ago", minutes / 60),
        minutes => format!("{} d ago", minutes / 1440),
    }
}

/// Reasons start in lower case, because they usually follow other words. This one stands alone.
/// A name of a file or model keeps its spelling.
pub(super) fn upper_first(reason: &str) -> Cow<'_, str> {
    let word = reason.split(' ').next().unwrap_or_default();
    match word.as_bytes().first() {
        Some(first) if word.bytes().all(|byte| byte.is_ascii_lowercase()) => Cow::Owned(format!(
            "{}{}",
            char::from(first.to_ascii_uppercase()),
            &reason[1..]
        )),
        _ => Cow::Borrowed(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_amount_is_not_shown_as_nothing() {
        assert_eq!(dollars(-0.0), "$0.00");
        assert_eq!(dollars(0.001), "under $0.01");
        assert_eq!(dollars(1.5), "$1.50");
    }

    #[test]
    fn prices_amounts_and_times_are_short_but_exact_enough() {
        assert_eq!(
            [0.0, 0.0028, 0.05, 0.1, 40.0].map(price),
            ["Free", "$0.0028", "$0.050", "$0.10", "$40.00"]
        );
        assert_eq!([25.0, 1.5, 0.505].map(amount), ["25.00", "1.50", "0.505"]);
        assert_eq!(
            [0, 400, 91_000, 120_000].map(duration),
            ["0 s", "1 s", "1 min 31 s", "2 min"]
        );
    }

    #[test]
    fn a_reason_that_stands_alone_starts_like_a_sentence() {
        for (reason, shown) in [
            ("the provider did not answer", "The provider did not answer"),
            ("src/a.py is too large", "src/a.py is too large"),
            ("GitHub is down", "GitHub is down"),
            ("", ""),
        ] {
            assert_eq!(upper_first(reason), shown);
        }
    }

    #[test]
    fn ages_use_the_largest_whole_unit() {
        let shown = |minutes| age(time::Duration::minutes(minutes));
        assert_eq!(shown(0), "just now");
        assert_eq!(shown(59), "59 min ago");
        assert_eq!(shown(60), "1 h ago");
        assert_eq!(shown(2 * 1440), "2 d ago");
    }
}

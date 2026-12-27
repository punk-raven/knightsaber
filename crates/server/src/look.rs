//! How comments look: with this server's pictures, or with emoji when GitHub cannot load them.

use anyhow::{Context, Result};
use axum::http::Uri;
use knightsaber_core::finding::{Category, Severity};

use crate::art::{FindingLine, ICON_SIZE, Picture};
use crate::score::Assessment;

/// The address at which GitHub reaches this server, like `https://reviews.example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUrl(String);

impl PublicUrl {
    /// Returns `None` for an empty setting.
    pub fn parse(setting: &str) -> Result<Option<Self>> {
        let setting = setting.trim();
        if setting.is_empty() {
            return Ok(None);
        }
        let origin = https_origin(setting).with_context(|| {
            format!(
                "PUBLIC_URL: {setting:?} is not an https address without a path, \
                 like https://reviews.example.com"
            )
        })?;
        Ok(Some(Self(origin)))
    }

    /// Reads an address that was checked before it was saved.
    pub(crate) fn saved(origin: &str) -> Option<Self> {
        https_origin(origin).map(Self)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The name of the machine, without a port.
    pub(crate) fn host(&self) -> &str {
        let host = self.0.trim_start_matches("https://");
        host.split(':').next().unwrap_or_default()
    }
}

fn https_origin(text: &str) -> Option<String> {
    let uri: Uri = text.parse().ok()?;
    let host = uri.host()?;
    let is_plain = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let port = uri.port_u16().map(|port| format!(":{port}"));
    let origin = format!("https://{host}{}", port.unwrap_or_default());
    // The comparison refuses everything else that an address can hold, like a user or a query.
    let is_origin = host.split('.').all(is_plain)
        && text.strip_suffix('/').unwrap_or(text).to_lowercase() == origin.to_lowercase();
    is_origin.then_some(origin)
}

/// A foldable part of a comment.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Section {
    Walkthrough,
    LookFirst,
    NotReviewed,
    Architecture,
    Inline,
    Minor,
    SetAside,
    FixAll,
    FixOne,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Self::Walkthrough => "Walkthrough",
            Self::LookFirst => "Look at first",
            Self::NotReviewed => "Not reviewed",
            Self::Architecture => "Architecture findings",
            Self::Inline => "Inline comments",
            Self::Minor => "Minor",
            Self::SetAside => "Set aside",
            Self::FixAll => "Prompt to fix all issues",
            Self::FixOne => "Prompt to fix this issue",
        }
    }

    fn emoji(self) -> &'static str {
        match self {
            Self::Walkthrough | Self::LookFirst | Self::SetAside => "",
            Self::NotReviewed => "⚠️ ",
            Self::Architecture => "🏛️ ",
            Self::Inline => "💬 ",
            Self::Minor => "🧹 ",
            Self::FixAll | Self::FixOne => "🤖 ",
        }
    }
}

/// Everything that differs between comments with and without pictures.
///
/// Nothing in here takes text from a model or a pull request, so none can reach an address.
#[derive(Debug, Clone)]
pub(crate) enum Look {
    Emoji,
    Pictures(PublicUrl),
}

impl From<Option<PublicUrl>> for Look {
    fn from(address: Option<PublicUrl>) -> Self {
        address.map_or(Self::Emoji, Self::Pictures)
    }
}

impl Look {
    /// Where people and GitHub reach this server.
    pub fn origin(&self) -> Option<&str> {
        match self {
            Self::Emoji => None,
            Self::Pictures(PublicUrl(origin)) => Some(origin),
        }
    }

    /// Shows a picture that has a text of its own, or that text alone.
    pub fn banner(&self, picture: Picture, text: &'static str) -> String {
        match self {
            Self::Emoji => format!("**{text}**"),
            Self::Pictures(address) => image(address, picture.path(), &format!(r#"alt="{text}""#)),
        }
    }

    /// Stands next to a word that says the same.
    pub fn icon(&self, picture: Picture, emoji: &'static str) -> String {
        match self {
            Self::Emoji => emoji.to_owned(),
            Self::Pictures(address) => icon(address, picture),
        }
    }

    /// The score and the merge risk.
    pub fn score(&self, assessment: &Assessment) -> String {
        let score = assessment.score();
        let risk = assessment.risk();
        match self {
            Self::Emoji => {
                let dots = format!("{}{}", "●".repeat(score), "○".repeat(5 - score));
                let light = match score {
                    4.. => "🟢",
                    3 => "🟡",
                    2 => "🟠",
                    _ => "🔴",
                };
                format!("{dots} **Review score {score}/5** · {light} {risk} merge risk")
            }
            Self::Pictures(address) => {
                let picture = match score {
                    5.. => Picture::Score5,
                    4 => Picture::Score4,
                    3 => Picture::Score3,
                    2 => Picture::Score2,
                    _ => Picture::Score1,
                };
                let risk = risk.to_lowercase();
                let alt = format!(r#"alt="Review score {score} of 5, {risk} merge risk""#);
                image(address, picture.path(), &alt)
            }
        }
    }

    /// Stands above the findings. The pictures need no heading to stand out.
    pub fn findings_heading(&self) -> &'static str {
        match self {
            Self::Emoji => "\n\n### Findings by type",
            Self::Pictures(_) => "",
        }
    }

    pub fn title(&self, section: Section) -> String {
        self.heading(section, "")
    }

    pub fn counted_title(&self, section: Section, count: usize) -> String {
        self.heading(section, &format!(" ({count})"))
    }

    /// `text` must not come from a model.
    pub fn ticket_title(&self, text: &str) -> String {
        match self {
            Self::Emoji => format!("🎫 {text}"),
            Self::Pictures(_) => format!("<b>{text}</b>"),
        }
    }

    fn heading(&self, section: Section, count: &str) -> String {
        let name = section.name();
        match self {
            Self::Emoji => format!("{}{name}{count}", section.emoji()),
            // GitHub reads no Markdown in the title of a fold.
            Self::Pictures(_) => format!("<b>{name}{count}</b>"),
        }
    }

    /// How the comment about a finding begins.
    pub fn finding_line(&self, severity: Severity, category: Category) -> String {
        match self {
            Self::Emoji => format!("{} · {}", self.severity(severity), self.category(category)),
            Self::Pictures(address) => {
                let line = FindingLine::new(severity, category);
                image(
                    address,
                    line.path,
                    &format!(r#"alt="{severity}. {category}""#),
                )
            }
        }
    }

    /// How a list entry begins.
    pub fn severity_and_category(&self, severity: Severity, category: Category) -> String {
        let category = self.category(category);
        match self {
            Self::Emoji => format!("{} {category}", emoji(severity)),
            Self::Pictures(_) => format!("{} · {category}", self.severity(severity)),
        }
    }

    pub fn severity(&self, severity: Severity) -> String {
        match self {
            Self::Emoji => format!("{} **{severity}**", emoji(severity)),
            Self::Pictures(address) => {
                format!("{} **{severity}**", icon(address, severity.into()))
            }
        }
    }

    pub fn category(&self, category: Category) -> String {
        match self {
            Self::Emoji => format!("**{category}**"),
            Self::Pictures(address) => {
                format!("{} **{category}**", icon(address, category.into()))
            }
        }
    }
}

fn emoji(severity: Severity) -> &'static str {
    match severity {
        Severity::MustFix => "🔴",
        Severity::ShouldFix => "🟠",
        Severity::Suggestion => "🔵",
    }
}

/// Stands next to a word that says the same, so it has no text of its own for a screen reader.
fn icon(address: &PublicUrl, picture: Picture) -> String {
    let attributes = format!(r#"alt="" width="{ICON_SIZE}" align="absmiddle""#);
    image(address, picture.path(), &attributes)
}

/// GitHub links every image to its file unless it stands in a `<picture>`.
fn image(PublicUrl(origin): &PublicUrl, path: &str, attributes: &str) -> String {
    format!(r#"<picture><img src="{origin}{path}" {attributes}></picture>"#)
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    pub const ORIGIN: &str = "https://reviews.example.com";

    pub fn pictures() -> Look {
        Look::Pictures(PublicUrl(ORIGIN.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_in_words_what_it_shows() {
        let look = test_util::pictures();
        assert_eq!(
            look.severity(Severity::MustFix),
            "<picture><img src=\"https://reviews.example.com/art/v1/must-fix.svg\" \
             alt=\"\" width=\"16\" align=\"absmiddle\"></picture> **Must fix**"
        );
        for (assessment, expected) in [
            (
                Assessment::new(&[], true),
                "score-5.svg\" alt=\"Review score 5 of 5, minimal",
            ),
            (
                Assessment::new(&[], false),
                "score-3.svg\" alt=\"Review score 3 of 5, moderate",
            ),
        ] {
            let score = look.score(&assessment);
            assert!(score.contains(expected), "{score}");
        }
        let title = look.counted_title(Section::NotReviewed, 2);
        assert_eq!(title, "<b>Not reviewed (2)</b>");
        assert_eq!(
            look.title(Section::FixAll),
            "<b>Prompt to fix all issues</b>"
        );
    }

    #[test]
    fn only_an_https_origin_is_a_public_address() {
        for (setting, origin) in [
            ("https://reviews.example.com", "https://reviews.example.com"),
            (
                " https://reviews.example.com/ ",
                "https://reviews.example.com",
            ),
            ("https://10.0.0.1:8443", "https://10.0.0.1:8443"),
        ] {
            let address = PublicUrl::parse(setting).unwrap();
            assert_eq!(address, Some(PublicUrl(origin.to_owned())), "{setting}");
        }
        for empty in ["", "  "] {
            assert_eq!(PublicUrl::parse(empty).unwrap(), None);
        }
        for unusable in [
            "http://reviews.example.com",
            "reviews.example.com",
            "https://",
            "https://reviews.example.com/panel",
            "https://reviews.example.com//",
            "https://reviews.example.com?a=1",
            "https://reviews.example.com#top",
            "https://user@reviews.example.com",
            "https://reviews.example.com:",
            "https://reviews.example.com:99999",
            "https://reviews..example.com",
            "https://reviews.example.com\"onerror=\"x",
            "https://a.test'>",
            "https://a.test https://b.test",
            "javascript:alert(1)",
        ] {
            let error = PublicUrl::parse(unusable).expect_err(unusable).to_string();
            assert!(error.starts_with("PUBLIC_URL: "), "{error}");
            assert!(error.contains("https://reviews.example.com"), "{error}");
        }
    }
}

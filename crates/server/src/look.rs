//! How comments look, and where GitHub loads their pictures.

use anyhow::{Context, Result};
use axum::http::Uri;
use knightsaber_core::finding::{Category, Severity};

use crate::art::{FOLDER, FindingLine, ICON_SIZE, Picture};
use crate::score::Assessment;

/// Has the pictures for servers that GitHub cannot reach. The files of a release never change, so
/// comments keep their look. A new picture needs a release that has it here.
pub(crate) const RELEASED: &str =
    "https://raw.githubusercontent.com/punk-raven/knightsaber/v0.1.0/crates/server/assets/art/";

/// The score opens the summary, so it is larger than the other banners.
pub(crate) const SCORE_HEIGHT: u32 = 40;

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

/// Draws the pictures of comments.
///
/// Nothing in here takes text from a model or a pull request, so none can reach an address.
#[derive(Debug, Clone, Default)]
pub(crate) struct Look {
    /// This server, when GitHub can load pictures from it.
    address: Option<PublicUrl>,
}

impl From<Option<PublicUrl>> for Look {
    fn from(address: Option<PublicUrl>) -> Self {
        Self { address }
    }
}

impl Look {
    /// Where people and GitHub reach this server.
    pub fn origin(&self) -> Option<&str> {
        self.address.as_ref().map(PublicUrl::as_str)
    }

    /// Shows a picture that has a text of its own.
    pub fn banner(&self, picture: Picture, text: &'static str) -> String {
        self.image(picture.file(), &format!(r#"alt="{text}""#))
    }

    /// Stands next to a word that says the same, so it has no text of its own for a screen reader.
    pub fn icon(&self, picture: Picture) -> String {
        let attributes = format!(r#"alt="" width="{ICON_SIZE}" align="absmiddle""#);
        self.image(picture.file(), &attributes)
    }

    /// The score and the merge risk.
    pub fn score(&self, assessment: &Assessment) -> String {
        let score = assessment.score();
        let picture = match score {
            5.. => Picture::Score5,
            4 => Picture::Score4,
            3 => Picture::Score3,
            2 => Picture::Score2,
            _ => Picture::Score1,
        };
        let risk = assessment.risk().to_lowercase();
        let text = format!("Review score {score} of 5, {risk} merge risk");
        let attributes = format!(r#"alt="{text}" height="{SCORE_HEIGHT}""#);
        self.image(picture.file(), &attributes)
    }

    /// How the comment about a finding begins.
    pub fn finding_line(&self, severity: Severity, category: Category) -> String {
        let line = FindingLine::new(severity, category);
        self.image(line.file, &format!(r#"alt="{severity}. {category}""#))
    }

    /// How a list entry begins.
    pub fn severity_and_category(&self, severity: Severity, category: Category) -> String {
        format!("{} · {}", self.severity(severity), self.category(category))
    }

    pub fn severity(&self, severity: Severity) -> String {
        format!("{} **{severity}**", self.icon(severity.into()))
    }

    pub fn category(&self, category: Category) -> String {
        format!("{} **{category}**", self.icon(category.into()))
    }

    /// GitHub links every image to its file unless it stands in a `<picture>`.
    fn image(&self, file: &str, attributes: &str) -> String {
        let source = match self.origin() {
            Some(origin) => format!("{origin}{FOLDER}{file}"),
            None => format!("{RELEASED}{file}"),
        };
        format!(r#"<picture><img src="{source}" {attributes}></picture>"#)
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    pub const ORIGIN: &str = "https://reviews.example.com";

    /// The look of a server that GitHub reaches.
    pub fn with_address() -> Look {
        Look::from(PublicUrl::saved(ORIGIN))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_in_words_what_it_shows() {
        let look = test_util::with_address();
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
    }

    #[test]
    fn a_server_without_an_address_shows_the_pictures_of_a_release() {
        let icon = Look::default().icon(Picture::MustFix);
        assert!(
            icon.contains(&format!("src=\"{RELEASED}must-fix.svg\"")),
            "{icon}"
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

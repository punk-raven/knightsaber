//! How the App looks on GitHub. GitHub takes its name and description from the manifest, but the
//! logo only from a person.

use knightsaber_github::DESCRIPTION;
use knightsaber_ui::assets::ICON_512;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::starts::CopyCommand;

/// What the names of all Apps begin with.
const NAME: &str = "knightsaber";
/// GitHub's limit.
const MAX_NAME: usize = 34;
/// The color around the picture in the logo, so that no edge shows in GitHub's round badge.
const BADGE_COLOR: &str = "#fbe806";

/// Names an App after its organization or else its account, or after something else that no other
/// App has.
pub(in crate::admin) fn app_name(ending: &str) -> String {
    format!("{NAME}-{ending}").chars().take(MAX_NAME).collect()
}

/// Shows what GitHub is about to create.
pub(super) struct AppPreview<'a> {
    /// The account that the App is for, as far as it was entered.
    pub account: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for AppPreview<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let name = app_name(if self.account.is_empty() {
            "..."
        } else {
            self.account
        });
        html_sync! {
            <section class="ob-box ob-look pb-cut" aria-labelledby="preview-heading">
                {Badge}
                <div>
                    <h2 id="preview-heading">"Your App on GitHub"</h2>
                    <p><b data-app-name={NAME} data-max={MAX_NAME}>{name}</b></p>
                    <p>{DESCRIPTION}</p>
                    <p class="ob-hint">
                        "Without a user name, the name ends with 6 random characters. If it is \
                         taken, you can change it on GitHub. You add the logo yourself afterwards."
                    </p>
                </div>
            </section>
        }
        .render(cx)
    }
}

/// The logo as it looks in GitHub's round badge.
struct Badge;

impl<L: DataLoader> WebRenderSync<L> for Badge {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <svg class="ob-app-badge" viewBox="0 0 64 64" aria-hidden="true">
                <circle cx="32" cy="32" r="32" fill={BADGE_COLOR} />
                <image href={ICON_512.url()} x="10" y="10" width="44" height="44" />
            </svg>
        }
        .render(cx)
    }
}

/// The steps right after an App was created. Whoever does not want them goes past.
pub(super) struct LogoBox<'a> {
    pub settings_url: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for LogoBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="ob-box pb-cut" aria-labelledby="logo-heading">
                <h2 id="logo-heading">"Give the App its logo"</h2>
                {LogoSteps { settings_url: self.settings_url }}
            </section>
        }
        .render(cx)
    }
}

pub(super) struct LogoSteps<'a> {
    /// Where the App is changed on GitHub.
    pub settings_url: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for LogoSteps<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="ob-look">
                {Badge}
                <ol class="ob-todo">
                    <li>
                        <a class="ob-link" href={ICON_512.url()} download="knightsaber.png">
                            "Download the logo"
                        </a>
                    </li>
                    <li>
                        <a class="ob-link" href={self.settings_url} target="_blank" rel="noreferrer">
                            "Open the App on GitHub"
                        </a>
                        " and find Display information"
                    </li>
                    <li>"Press Upload a logo, choose the file, then press Set new avatar"</li>
                    <li>
                        "Now a field for the Badge background color appears. Enter "
                        {CopyCommand(BADGE_COLOR)}
                    </li>
                </ol>
            </div>
        }
        .render(cx)
    }
}

/// The description for an App that was made without it.
pub(super) struct DescriptionToCopy;

impl<L: DataLoader> WebRenderSync<L> for DescriptionToCopy {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <p>"If the App has no description yet, you can add this one on the same page:"</p>
            <p class="tc-quiet">{DESCRIPTION}</p>
            <div>
                <button
                    type="button"
                    data-button
                    data-size="sm"
                    data-color="secondary"
                    data-variant="outline"
                    data-copy={DESCRIPTION}
                >
                    "Copy description"
                </button>
            </div>
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_ends_where_github_wants_it_to() {
        assert_eq!(app_name("acme"), "knightsaber-acme");
        let long = app_name(&"a".repeat(39));
        assert_eq!(long, format!("knightsaber-{}", "a".repeat(22)));
    }
}

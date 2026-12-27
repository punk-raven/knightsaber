use knightsaber_ui::parts::{EmptyState, StatTile};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::columns::Told;
use super::connection::{Connection, HOME_CSS, RepoChoice};
use super::list::RunAssets;
use super::reviews::ReviewTable;
use super::settings::PageAlert;
use super::{dollars, duration, link_button};
use crate::admin::agent_setup::Place;
use crate::runs::{Overview, Run};

pub(in crate::admin) struct HomePage {
    pub overview: Overview,
    pub spent_usd: f64,
    pub daily_usd: f64,
    pub needs: Vec<Need>,
    pub reviews: Vec<Run>,
    pub connection: Connection,
    /// The repository that the page is about. Without one, it is about all.
    pub repo: Option<RepoChoice>,
    /// Whether the address names a repository that is not there.
    pub has_unknown_repo: bool,
    pub told: Told,
}

/// Something that only a person can do.
pub(in crate::admin) struct Need {
    /// Whether it keeps reviews from running. Otherwise it can wait.
    pub is_bad: bool,
    pub text: String,
    pub action: &'static str,
    pub href: String,
}

impl<L: DataLoader> WebRenderSync<L> for HomePage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Overview {
            reviews,
            worked_ms,
            useful,
            marked,
            ..
        } = self.overview;
        let useful = (useful * 100 + marked / 2)
            .checked_div(marked)
            .map_or("-".to_owned(), |percent| format!("{percent}%"));
        #[expect(clippy::cast_possible_truncation, reason = "no review takes that long")]
        let worked = worked_ms.map_or("-".to_owned(), |ms| duration(ms as i64));
        let repo = self.repo.as_ref();
        let place = Place {
            repo: repo.map(|repo| repo.id),
        };
        let limit = format!("of {}", dollars(self.daily_usd));
        // Only the sum of all is kept, and the limit is for all too.
        let spent_label = if repo.is_some() {
            "Spent today, all repos"
        } else {
            "Spent today"
        };
        let alert = self.connection.alert();
        let reviews = reviews.to_string();
        let spent = dollars(self.spent_usd);
        let tile = |label, value| StatTile {
            label,
            value,
            ..StatTile::default()
        };
        html_sync! {
            {RunAssets}
            <link rel="stylesheet" href={HOME_CSS.url()} />
            <div class="hm-head">
                <div class="pb-stack">
                    <h1 class="pb-title">"Home"</h1>
                    {if let Some(repo) = repo {
                        html_sync! {
                            <p class="pb-lead">
                                <span class="pb-mono">{repo.name.as_str()}</span>
                                " "
                                <a class="pb-more" href="/">"Show all"<span class="pb-sr">" repositories"</span></a>
                            </p>
                        }.render(cx)?;
                    }}
                </div>
                {self.connection.button(place)}
            </div>
            {if let Some(alert) = &alert {
                PageAlert { text: alert, is_error: true }.render(cx)?;
            }}
            {if self.has_unknown_repo {
                PageAlert {
                    text: "This repository is not connected. You see all repositories.",
                    is_error: false,
                }.render(cx)?;
            }}
            <dl class="pb-stats">
                {tile("Reviews this week", &reviews)}
                {tile("Marked useful", &useful)}
                {StatTile { note: Some(&limit), ..tile(spent_label, &spent) }}
                {tile("Time per review", &worked)}
            </dl>
            {if !self.needs.is_empty() {
                html_sync! {
                    <section class="pb-section" aria-labelledby="needs-heading">
                        <h2 class="pb-heading" id="needs-heading">"Needs attention"</h2>
                        <ul class="pb-needs">
                            {for need in self.needs { need.render(cx)?; }}
                        </ul>
                    </section>
                }.render(cx)?;
            }}
            <section class="pb-section" aria-labelledby="recent-heading">
                <div class="pb-head">
                    <h2 class="pb-heading" id="recent-heading">"Recent reviews"</h2>
                    <a class="pb-more" href={place.at("/reviews")}>"All reviews"</a>
                </div>
                {if self.reviews.is_empty() {
                    EmptyState::<()> {
                        title: "No reviews yet",
                        description: "They appear here when a pull request is opened.",
                        action: None,
                    }.render(cx)?;
                } else {
                    ReviewTable { reviews: &self.reviews }.render(cx)?;
                }}
            </section>
            {self.told}
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for Need {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let tone = if self.is_bad { "bad" } else { "plain" };
        html_sync! {
            <li class="pb-cut" data-tone={tone}>
                <span>{self.text}</span>
                {link_button(&self.href, self.action, None)}
            </li>
        }
        .render(cx)
    }
}

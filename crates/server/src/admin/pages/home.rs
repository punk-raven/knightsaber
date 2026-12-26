use knightsaber_ui::parts::{EmptyState, StatTile};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::list::RunAssets;
use super::reviews::ReviewTable;
use super::{dollars, duration, link_button};
use crate::runs::{Overview, Run};

pub(in crate::admin) struct HomePage {
    pub overview: Overview,
    pub spent_usd: f64,
    pub daily_usd: f64,
    pub needs: Vec<Need>,
    pub reviews: Vec<Run>,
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
        let limit = format!("of {}", dollars(self.daily_usd));
        let reviews = reviews.to_string();
        let spent = dollars(self.spent_usd);
        let tile = |label, value| StatTile {
            label,
            value,
            ..StatTile::default()
        };
        html_sync! {
            {RunAssets}
            <h1 class="pb-title">"Home"</h1>
            <dl class="pb-stats">
                {tile("Reviews this week", &reviews)}
                {tile("Marked useful", &useful)}
                {StatTile { note: Some(&limit), ..tile("Spent today", &spent) }}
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
                    <a class="pb-more" href="/reviews">"All reviews"</a>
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

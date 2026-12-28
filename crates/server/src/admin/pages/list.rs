//! What the two lists of runs have in common: their filters, the links between their pages, and
//! small parts.

use knightsaber_ui::assets::Asset;
use knightsaber_ui::components::{Alert, AlertDescription, AlertVariant, Badge, BadgeVariant};
use knightsaber_ui::icons;
use knightsaber_ui::parts::{Dot, ValueGroup, ValueOption, ValueSelect};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::words;
use crate::runs::{Position, RunFilter, RunKind, RunResult, Weight};

pub(in crate::admin) static RUNS_CSS: Asset = Asset::new(
    "/assets/runs.css",
    "text/css",
    include_bytes!("../../../assets/runs.css"),
);
pub(in crate::admin) static RUNS_JS: Asset = Asset::new(
    "/assets/runs.js",
    "text/javascript",
    include_bytes!("../../../assets/runs.js"),
);

/// The look and behavior of these pages. A page that shows one of their parts begins with this.
pub(in crate::admin) struct RunAssets;

impl<L: DataLoader> WebRenderSync<L> for RunAssets {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <link rel="stylesheet" href={RUNS_CSS.url()} />
            <script src={RUNS_JS.url()} defer></script>
        }
        .render(cx)
    }
}

const DEFAULT_DAYS: &str = "7";
pub(super) const DAYS: &[(&str, &str)] = &[
    (DEFAULT_DAYS, "Last 7 days"),
    ("30", "Last 30 days"),
    ("all", "All time"),
];
pub(super) const RESULTS: &[(&str, &str)] = &[
    ("", "All results"),
    ("done", "Done"),
    ("partial", "Partly done"),
    ("failed", "Failed"),
    ("running", "Running"),
    ("skipped", "Skipped"),
];
pub(super) const WEIGHTS: &[(&str, &str)] = &[
    ("", "Any severity"),
    ("must_fix", "Must fix"),
    ("should_fix", "Should fix"),
    ("minor", "Minor"),
];
pub(super) const KINDS: &[(&str, &str)] = &[
    ("", "All types"),
    ("review", "Review"),
    ("reading", "Rule reading"),
];

/// The filters in the address of a list. What cannot be read counts as not given.
#[derive(Debug, Clone, Default)]
pub(in crate::admin) struct ListQuery {
    pub filter: RunFilter,
    pub after: Option<Position>,
}

impl ListQuery {
    pub fn read(pairs: Vec<(String, String)>) -> Self {
        let mut query = Self {
            filter: RunFilter {
                days: Some(7),
                ..RunFilter::default()
            },
            after: None,
        };
        let filter = &mut query.filter;
        for (key, value) in pairs {
            match key.as_str() {
                "repo" => filter.repo_ids.extend(value.parse::<i64>()),
                "q" => filter.search = value.trim().chars().take(200).collect(),
                "author" => filter.author = Some(value).filter(|author| !author.is_empty()),
                "type" => {
                    filter.kind = match value.as_str() {
                        "review" => Some(RunKind::Review),
                        "reading" => Some(RunKind::Reading),
                        _ => None,
                    }
                }
                "result" => filter.result = result(&value),
                "severity" => filter.weight = weight(&value),
                "days" => {
                    filter.days = match value.as_str() {
                        "all" => None,
                        "30" => Some(30),
                        _ => Some(7),
                    }
                }
                "after" => query.after = value.parse().ok(),
                _ => {}
            }
        }
        filter.repo_ids.sort_unstable();
        filter.repo_ids.dedup();
        query
    }

    pub fn days(&self) -> &'static str {
        match self.filter.days {
            None => "all",
            Some(30) => "30",
            Some(_) => DEFAULT_DAYS,
        }
    }

    pub fn result(&self) -> &'static str {
        self.filter.result.map_or("", |result| match result {
            RunResult::Running => "running",
            RunResult::Done => "done",
            RunResult::Partial => "partial",
            RunResult::Failed => "failed",
            RunResult::Skipped => "skipped",
        })
    }

    pub fn weight(&self) -> &'static str {
        self.filter.weight.map_or("", weight_value)
    }

    pub fn kind(&self) -> &'static str {
        match self.filter.kind {
            Some(RunKind::Review) => "review",
            Some(RunKind::Reading) => "reading",
            None => "",
        }
    }

    /// Everything that is not as it is without a filter.
    fn pairs(&self) -> Vec<(&'static str, String)> {
        let filter = &self.filter;
        let repos = filter.repo_ids.iter().map(|id| ("repo", id.to_string()));
        let others = [
            ("q", filter.search.as_str()),
            ("type", self.kind()),
            ("result", self.result()),
            ("severity", self.weight()),
            ("author", filter.author.as_deref().unwrap_or_default()),
            (
                "days",
                Some(self.days())
                    .filter(|days| *days != DEFAULT_DAYS)
                    .unwrap_or_default(),
            ),
        ];
        let others = others.into_iter().filter(|(_, value)| !value.is_empty());
        let others = others.map(|(key, value)| (key, value.to_owned()));
        repos.chain(others).collect()
    }

    /// The address of this list, or of the page of it that begins after a run.
    pub fn link(&self, path: &str, after: Option<Position>) -> String {
        let after = after.map(|position| ("after", position.to_string()));
        let mut url = path.to_owned();
        for (index, (key, value)) in self.pairs().into_iter().chain(after).enumerate() {
            url.push(if index == 0 { '?' } else { '&' });
            url.push_str(key);
            url.push('=');
            encode(&value, &mut url);
        }
        url
    }

    /// The same with one repository more or less.
    pub fn with_repo_toggled(&self, repo: i64) -> Self {
        let mut other = self.clone();
        let ids = &mut other.filter.repo_ids;
        match ids.iter().position(|id| *id == repo) {
            Some(at) => drop(ids.remove(at)),
            None => ids.push(repo),
        }
        other
    }

    pub fn without_repos(&self) -> Self {
        let mut other = self.clone();
        other.filter.repo_ids.clear();
        other
    }
}

fn result(value: &str) -> Option<RunResult> {
    Some(match value {
        "running" => RunResult::Running,
        "done" => RunResult::Done,
        "partial" => RunResult::Partial,
        "failed" => RunResult::Failed,
        "skipped" => RunResult::Skipped,
        _ => return None,
    })
}

pub(in crate::admin) fn weight(value: &str) -> Option<Weight> {
    Some(match value {
        "must_fix" => Weight::MustFix,
        "should_fix" => Weight::ShouldFix,
        "minor" => Weight::Minor,
        _ => return None,
    })
}

pub(super) fn weight_value(weight: Weight) -> &'static str {
    match weight {
        Weight::MustFix => "must_fix",
        Weight::ShouldFix => "should_fix",
        Weight::Minor => "minor",
    }
}

/// Writes a value so that it can stand in a query.
fn encode(value: &str, url: &mut String) {
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// Writes the path of a file so that it can stand in an address.
pub(crate) fn encode_path(path: &str) -> String {
    let mut url = String::with_capacity(path.len());
    for (index, name) in path.split('/').enumerate() {
        if index > 0 {
            url.push('/');
        }
        encode(name, &mut url);
    }
    url
}

/// One dropdown of a filter form.
pub(super) struct FilterSelect<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub value: &'a str,
    /// Values with their names.
    pub options: &'a [(&'a str, &'a str)],
}

impl<L: DataLoader> WebRenderSync<L> for FilterSelect<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let shown: Vec<_> = self
            .options
            .iter()
            .map(|(value, label)| (value, words::name(label)))
            .collect();
        let options: Vec<_> = shown
            .iter()
            .map(|(value, label)| ValueOption {
                value,
                label,
                disabled: false,
            })
            .collect();
        ValueSelect {
            name: Some(self.name),
            value: Some(self.value),
            aria_label: Some(self.label),
            groups: &[ValueGroup {
                label: None,
                options: &options,
            }],
            ..ValueSelect::default()
        }
        .render(cx)
    }
}

/// Links to the first and to the next page of a list.
pub(super) struct Pager<'a> {
    pub what: &'a str,
    pub newest: Option<String>,
    pub older: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for Pager<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            what,
            newest,
            older,
        } = self;
        if newest.is_none() && older.is_none() {
            return Ok(());
        }
        let label = format!("Pages of {what}");
        html_sync! {
            <nav class="pb-row" aria-label={label}>
                {if let Some(newest) = newest {
                    html_sync! { <a class="pb-link" href={newest}>"Newest " {what}</a> }.render(cx)?;
                }}
                {if let Some(older) = older {
                    html_sync! { <a class="pb-link" rel="next" href={older}>"Older " {what}</a> }
                        .render(cx)?;
                }}
            </nav>
        }
        .render(cx)
    }
}

pub(super) struct ResultBadge(pub RunResult);

impl<L: DataLoader> WebRenderSync<L> for ResultBadge {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (variant, text) = match self.0 {
            RunResult::Running => (BadgeVariant::Default, "Running"),
            RunResult::Done => (BadgeVariant::Success, "Done"),
            RunResult::Partial => (BadgeVariant::Warning, "Partly done"),
            RunResult::Failed => (BadgeVariant::Destructive, "Failed"),
            RunResult::Skipped => (BadgeVariant::Secondary, "Skipped"),
        };
        Badge {
            variant,
            children: Some(html_sync! {
                {(self.0 != RunResult::Running).then_some(Dot)}
                {text}
            }),
            ..Badge::default()
        }
        .render(cx)
    }
}

/// A small tag in the color of a severity.
pub(super) struct WeightTag<'a> {
    pub weight: Weight,
    pub text: &'a str,
}

impl WeightTag<'_> {
    pub fn of(weight: Weight) -> Self {
        Self {
            weight,
            text: words::weight(weight),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for WeightTag<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Badge {
            variant: match self.weight {
                Weight::MustFix => BadgeVariant::Destructive,
                Weight::ShouldFix => BadgeVariant::Warning,
                Weight::Minor => BadgeVariant::Outline,
            },
            class: Some("is-small"),
            children: Some(self.text),
        }
        .render(cx)
    }
}

/// A line that explains what is missing.
pub(super) struct Notice<'a> {
    pub text: &'a str,
    pub is_error: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Notice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { text, is_error } = self;
        Alert {
            variant: if is_error {
                AlertVariant::Destructive
            } else {
                AlertVariant::Default
            },
            class: (!is_error).then_some("is-warning"),
            children: Some(html_sync! {
                {StaticRaw(icons::WARNING)}
                {AlertDescription { children: Some(text), ..AlertDescription::default() }}
            }),
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pairs: &[(&str, &str)]) -> ListQuery {
        let owned = |(key, value): &(&str, &str)| (key.to_string(), value.to_string());
        ListQuery::read(pairs.iter().map(owned).collect())
    }

    #[test]
    fn a_link_leads_to_the_same_list() {
        let query = read(&[
            ("repo", "9"),
            ("repo", "8"),
            ("repo", "9"),
            ("repo", "x"),
            ("q", " 50% & more "),
            ("result", "partial"),
            ("author", "a#b"),
            ("days", "all"),
        ]);
        let link =
            "/reviews?repo=8&repo=9&q=50%25%20%26%20more&result=partial&author=a%23b&days=all";
        assert_eq!(query.link("/reviews", None), link);
        assert_eq!(read(&[]).link("/logs", None), "/logs");
        assert_eq!(
            read(&[("days", "?"), ("after", "?")]).link("/logs", None),
            "/logs"
        );
        let one = query
            .with_repo_toggled(8)
            .with_repo_toggled(9)
            .with_repo_toggled(7);
        assert_eq!(one.filter.repo_ids, [7]);
    }
}

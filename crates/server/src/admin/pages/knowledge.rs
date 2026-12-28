//! What reviews know: the rules from the files of a repository, what the admin wrote themselves, and
//! the rule packs.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use knightsaber_engine::knowledge::{
    Claim, Evidence, Kind, LeftOut, MAX_EXAMPLE_CHARS, MAX_REASON_CHARS, Outcome, PACKS, Pack,
    PackRule, Place, pack_rule,
};
use knightsaber_ui::components::{BadgeVariant, Button, ButtonColor};
use knightsaber_ui::parts::{ActionButton, CodeText};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::agent_setup::{
    Explained, FilesField, FormEnd, NameField, NewButton, Problem, Reach, ReposField, ShortText,
    guard, mark,
};
use super::columns::{
    Bulk, DetailHead, Filter, Group, Question, Row, SmallBox, quiet_link, save_button, tag_of,
};
use super::guide_picks::{SourceOf, Sources};
use super::guides::{GuideDetail, NewGuide, guide_line, guide_row};
use super::on_github::OnGitHub;
use super::provider_parts::quiet_button;
use super::{age, dollars, upper_first, words};
use crate::admin::agent_setup::{self, KNOWLEDGE, Repos};
use crate::admin::notice::Refusal;
use crate::answers::Suggestion;
use crate::draft::{Invalid, Refused};
use crate::knowledge::{
    COUNTED_DAYS, Decision, MAX_TEXT_CHARS, Numbers, OwnKind, OwnKnowledge, Paused, Reading,
    ReadingStatus, Readings, Reason, Stale, StoredGuide, StoredRule, SuggestedRule,
    allowable_files,
};
use crate::memory::{Entry, MOST_LISTED};
use crate::repos::KnownRepo;
use crate::settings::names;

const SHOWN_PLACES: usize = 6;
/// A title is one line. The whole rule is below it.
const TITLE_CHARS: usize = 60;
const RULE_FILE_NAMES: [&str; 9] = [
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    "CONTRIBUTING.md",
    ".claude/rules/*.md",
    ".cursor/rules/*.mdc",
    ".cursorrules",
    ".github/copilot-instructions.md",
    ".github/instructions/*.md",
];

/// Which entries the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Show {
    #[default]
    All,
    Ask,
    Used,
    Own,
    /// What merged pull requests changed.
    Merged,
    /// What the admin may no longer need, or what mostly makes noise.
    CleanUp,
}

pub(in crate::admin) type Spot = agent_setup::Spot<Show>;

impl Spot {
    /// The address of a page below this one, such as `/new`.
    pub fn page(self, below: &str) -> String {
        self.at(&format!("{KNOWLEDGE}{below}"))
    }
}

/// Everything that the list is made of.
#[derive(Default)]
pub(in crate::admin) struct Entries {
    /// The repository that the rules from files are of. Missing when there are several.
    pub repo: Option<i64>,
    /// Then this counts the rules that need an answer in each of them.
    pub questions: Vec<(i64, String, i64)>,
    pub rules: Vec<StoredRule>,
    /// The rule files of other repositories that this one uses.
    pub guides: Vec<StoredGuide>,
    pub own: Vec<OwnKnowledge>,
    /// What people gave as a reason in several pull requests.
    pub suggestions: Vec<Suggestion>,
    /// What the code follows although nobody wrote it down.
    pub unwritten: Vec<SuggestedRule>,
    /// The newest merged pull requests that are remembered, and how many there are.
    pub merged: Vec<Entry>,
    pub merged_count: i64,
    /// The keys of the rule packs that are on.
    pub packs: BTreeSet<String>,
    /// The ids of single rules of packs that are off.
    pub pack_rules_off: BTreeSet<String>,
    /// How often each rule fired, by its key.
    pub numbers: HashMap<String, Numbers>,
    /// Without a repository, this counts the rules from files that are mostly rejected in each.
    pub rejected_elsewhere: Vec<(i64, String, i64)>,
    pub readings: Readings,
    /// The readings that looked for unwritten rules.
    pub searches: Readings,
}

/// Where a rule from a file belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Docs and code disagree, so each needs an answer of its own.
    Disagrees,
    Agrees,
    /// The code neither shows it to be kept nor to be broken.
    Unconfirmed,
    InUse,
    NotUsed,
}

fn standing(rule: &StoredRule) -> Standing {
    match (rule.decision, &rule.evidence) {
        (Decision::Open, Some(Json(evidence))) => match evidence.outcome {
            Outcome::Disagrees => Standing::Disagrees,
            Outcome::Agrees => Standing::Agrees,
            Outcome::NoCode | Outcome::Unchecked => Standing::Unconfirmed,
        },
        (Decision::InUse, _) => Standing::InUse,
        (Decision::Open | Decision::NotUsed, _) => Standing::NotUsed,
    }
}

impl Standing {
    const ALL: [Self; 5] = [
        Self::Disagrees,
        Self::Agrees,
        Self::Unconfirmed,
        Self::InUse,
        Self::NotUsed,
    ];

    fn is_open(self) -> bool {
        matches!(self, Self::Disagrees | Self::Agrees | Self::Unconfirmed)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Disagrees => "Docs and code disagree",
            Self::Agrees => "Docs and code agree",
            Self::Unconfirmed => "Not confirmed by the code",
            Self::InUse => "In use",
            Self::NotUsed => "Not used",
        }
    }

    fn tag(self) -> (BadgeVariant, &'static str) {
        match self {
            Self::InUse => (BadgeVariant::Success, "In use"),
            Self::NotUsed => (BadgeVariant::Secondary, "Not used"),
            _ => (BadgeVariant::Warning, "Needs an answer"),
        }
    }

    /// How all ticked rules are decided at once.
    fn bulk(self, repo: i64) -> Option<Bulk> {
        let (hint, buttons): (_, &[_]) = match self {
            Self::Agrees => (
                "Untick what reviews should not use yet.",
                &[("agreed", "use", "Confirm the ticked rules")],
            ),
            Self::Unconfirmed => (
                "Decide for all ticked rules at once. The others stay here.",
                &[
                    ("unconfirmed", "use", "Use the ticked rules"),
                    ("unconfirmed", "drop", "Do not use them"),
                ],
            ),
            _ => return None,
        };
        Some(Bulk {
            action: "/agent-setup/knowledge/confirm",
            repo,
            hint,
            buttons,
        })
    }
}

/// The entry that is shown on the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum Chosen {
    Rule(i64),
    Own(i64),
    Suggested(i64),
    Unwritten(i64),
    /// The repository and the number of a pull request.
    Merged(i64, i64),
    /// A rule pack, by its key.
    Pack(&'static str),
    /// One rule of a pack, by its id.
    PackRule(&'static str),
    New,
    /// A rule file of another repository.
    Guide(i64),
    NewGuide,
    LeftOut,
}

impl Chosen {
    pub fn page(self, place: Spot) -> String {
        place.page(&self.below())
    }

    /// The address below the page.
    pub(super) fn below(self) -> String {
        match self {
            Self::Rule(id) => format!("/rules/{id}"),
            Self::Own(id) => format!("/own/{id}"),
            Self::Suggested(id) => format!("/suggested/{id}"),
            Self::Unwritten(id) => format!("/unwritten/{id}"),
            Self::Merged(repo, number) => format!("/merged/{repo}/{number}"),
            Self::Pack(key) => format!("/packs/{key}"),
            Self::PackRule(id) => format!("/packs/{id}"),
            Self::New => "/new".to_owned(),
            Self::Guide(id) => format!("/guides/{id}"),
            Self::NewGuide => "/guides/new".to_owned(),
            Self::LeftOut => "/left-out".to_owned(),
        }
    }
}

impl Entries {
    pub fn is_reading(&self) -> bool {
        self.readings.is_running() || self.searches.is_running()
    }

    /// Whether nobody can be in the middle of deciding something.
    pub fn has_questions(&self) -> bool {
        !self.suggestions.is_empty()
            || !self.unwritten.is_empty()
            || self.rules.iter().any(|rule| standing(rule).is_open())
    }

    pub fn left_out(&self) -> &[LeftOut] {
        let complete = self.readings.complete.as_ref();
        complete.map_or(&[], |reading| &reading.left_out.0)
    }

    /// The first entry of the list.
    pub fn first(&self, show: Show) -> Option<Chosen> {
        let own = || self.own.first().map(|own| Chosen::Own(own.id));
        let rule = |wanted: Standing| {
            let mut rules = self.rules.iter();
            let rule = rules.find(|rule| standing(rule) == wanted);
            rule.map(|rule| Chosen::Rule(rule.id))
        };
        let suggested = || {
            let first = self.suggestions.first();
            let unwritten = || self.unwritten.first();
            first
                .map(|suggestion| Chosen::Suggested(suggestion.id))
                .or_else(|| unwritten().map(|own| Chosen::Unwritten(own.id)))
        };
        let open = || {
            let mut open = Standing::ALL[..3].iter();
            open.find_map(|open| rule(*open)).or_else(suggested)
        };
        let used = || {
            let own = self.own.iter().find(|own| own.is_on);
            own.map(|own| Chosen::Own(own.id))
                .or_else(|| rule(Standing::InUse))
        };
        match show {
            Show::All => open()
                .or_else(own)
                .or_else(|| Standing::ALL[3..].iter().find_map(|rest| rule(*rest))),
            Show::Ask => open(),
            Show::Used => used(),
            Show::Own => own(),
            Show::Merged => {
                let newest = self.merged.first();
                newest.map(|entry| Chosen::Merged(entry.repo_id, entry.number))
            }
            Show::CleanUp => {
                let stale = self.stale().map(|(own, _)| Chosen::Own(own.id));
                let own = self.rejected_own().map(|own| Chosen::Own(own.id));
                let rules = self.rejected_rules().map(|rule| Chosen::Rule(rule.id));
                let packed = self.rejected_packed();
                let packed = packed.map(|(_, rule)| Chosen::PackRule(rule.id));
                stale.chain(own).chain(rules).chain(packed).next()
            }
        }
    }

    fn packs_on(&self) -> impl Iterator<Item = &'static Pack> {
        let packs = PACKS.iter().copied();
        packs.filter(|pack| self.packs.contains(pack.key))
    }

    fn is_mostly_rejected(&self, key: &str) -> bool {
        let numbers = self.numbers.get(key);
        numbers.is_some_and(Numbers::is_mostly_rejected)
    }

    /// What is off already needs no suggestion to stop it.
    fn rejected_own(&self) -> impl Iterator<Item = &OwnKnowledge> {
        let own = self.own.iter();
        own.filter(|own| own.is_used_rule() && self.is_mostly_rejected(&own.key()))
    }

    fn rejected_rules(&self) -> impl Iterator<Item = &StoredRule> {
        let rules = self.rules.iter();
        rules.filter(|rule| is_used(rule) && self.is_mostly_rejected(&rule.key()))
    }

    fn rejected_packed(&self) -> impl Iterator<Item = (&'static Pack, &'static PackRule)> {
        let rules = self
            .packs_on()
            .flat_map(|pack| pack.rules.iter().map(move |rule| (pack, rule)));
        rules.filter(|(_, rule)| {
            !self.pack_rules_off.contains(rule.id) && self.is_mostly_rejected(rule.id)
        })
    }

    /// The numbers for the page of a rule. A rule that is not used and never fired has none.
    fn numbers_of(&self, key: String, is_used: bool, from: Chosen, place: Spot) -> Option<Counts> {
        let numbers = self.numbers.get(&key).copied();
        (is_used || numbers.is_some()).then(|| Counts {
            numbers: numbers.unwrap_or_default(),
            is_suggested: is_used && self.is_mostly_rejected(&key),
            key,
            is_of_repo: matches!(from, Chosen::Rule(_)),
            back: from.page(place),
        })
    }

    pub fn numbers_of_own(&self, own: &OwnKnowledge, place: Spot) -> Option<Counts> {
        if own.kind == OwnKind::Background {
            return None;
        }
        self.numbers_of(own.key(), own.is_used_rule(), Chosen::Own(own.id), place)
    }

    /// Puts the numbers of a rule first, because the end of a long line is cut.
    fn with_numbers(&self, key: &str, about: String) -> String {
        match self.numbers.get(key) {
            Some(numbers) => format!("{} · {about}", short(numbers)),
            None => about,
        }
    }

    fn stale(&self) -> impl Iterator<Item = (&OwnKnowledge, Stale)> {
        let now = OffsetDateTime::now_utc();
        let own = self.own.iter();
        own.filter_map(move |own| Some((own, own.stale(now)?)))
    }

    pub fn filters(&self, place: Spot) -> Vec<Filter> {
        let open = self.rules.iter().filter(|rule| standing(rule).is_open());
        let elsewhere = self.questions.iter().map(|(_, _, count)| *count);
        let elsewhere = usize::try_from(elsewhere.sum::<i64>()).unwrap_or_default();
        let used = self.rules.iter();
        let used = used
            .filter(|rule| standing(rule) == Standing::InUse)
            .count()
            + self.own.iter().filter(|own| own.is_on).count()
            + self.packs_on().count();
        let filter = |name, count, show| Filter {
            name,
            count,
            href: Spot { show, ..place }.page(""),
            is_current: place.show == show,
        };
        let mut filters = vec![
            filter("All", None, Show::All),
            filter(
                "Needs an answer",
                Some(open.count() + elsewhere + self.suggestions.len() + self.unwritten.len()),
                Show::Ask,
            ),
            filter("In use", Some(used), Show::Used),
            filter("Added by you", Some(self.own.len()), Show::Own),
            filter(
                "Merged changes",
                Some(usize::try_from(self.merged_count).unwrap_or_default()),
                Show::Merged,
            ),
        ];
        // Most of the time there is nothing to do.
        let elsewhere = self.rejected_elsewhere.iter().map(|(_, _, count)| *count);
        let stale = self.stale().count()
            + self.rejected_own().count()
            + self.rejected_rules().count()
            + self.rejected_packed().count()
            + usize::try_from(elsewhere.sum::<i64>()).unwrap_or_default();
        if stale > 0 || place.show == Show::CleanUp {
            filters.push(filter("Clean up", Some(stale), Show::CleanUp));
        }
        filters
    }

    pub fn groups(&self, place: Spot, chosen: Option<Chosen>, repos: &Repos) -> Vec<Group> {
        let show = place.show;
        let own = |is_shown: fn(&OwnKnowledge) -> bool| -> Vec<Row> {
            let own = self.own.iter().filter(|own| is_shown(own));
            own.map(|own| self.own_row(own, place, chosen, repos))
                .collect()
        };
        let rules = |wanted: Standing, has_ticks: bool| {
            let rules = self.rules.iter().filter(|rule| standing(rule) == wanted);
            let rows = rules.map(|rule| Row {
                tick: has_ticks.then(|| format!("rule-{}", rule.id)),
                ..self.rule_row(rule, place, chosen)
            });
            rows.collect::<Vec<_>>()
        };
        let open = Standing::ALL[..3].iter().map(|open| {
            let bulk = self.repo.and_then(|repo| open.bulk(repo));
            let bulk = bulk.filter(|_| show == Show::Ask);
            Group {
                title: open.title(),
                rows: rules(*open, bulk.is_some()),
                bulk,
            }
        });
        let group = |title, rows| Group {
            title,
            rows,
            bulk: None,
        };
        let in_repo = |id: i64, repo: &str, show, about| Row {
            href: Spot {
                repo: Some(id),
                show,
            }
            .page(""),
            name: repo.to_owned(),
            about,
            ..Row::default()
        };
        let elsewhere = self.questions.iter().map(|(id, repo, count)| {
            let about = match count {
                1 => "1 rule needs an answer".to_owned(),
                count => format!("{count} rules need an answer"),
            };
            in_repo(*id, repo, Show::Ask, about)
        });
        let suggested = self.suggestions.iter().map(|suggestion| Row {
            href: Chosen::Suggested(suggestion.id).page(place),
            name: words::name(&suggestion.text).into_owned(),
            about: format!("{} · {}", suggestion.repo, pulls(suggestion)),
            is_current: chosen == Some(Chosen::Suggested(suggestion.id)),
            ..Row::default()
        });
        let unwritten = self.unwritten.iter().map(|own| {
            let this = Chosen::Unwritten(own.id);
            let Json(rule) = &own.rule;
            let places = rule.following as usize + rule.exceptions.len() + rule.unclear as usize;
            Row {
                href: this.page(place),
                name: words::name(&CodeText(&rule.text).plain()).into_owned(),
                about: format!("{} · {} of {places} places", own.repo, rule.following),
                is_current: chosen == Some(this),
                ..Row::default()
            }
        });
        let open = open.chain([
            group("Suggested", suggested.chain(unwritten).collect()),
            group("Rules from files", elsewhere.collect()),
        ]);
        let pack = |pack| self.pack_row(pack, place, chosen);
        match show {
            Show::Ask => open.collect(),
            Show::Own => vec![group("", own(|_| true))],
            Show::Merged => {
                let title = if self.merged_count > MOST_LISTED {
                    "The newest 200"
                } else {
                    ""
                };
                let rows = self
                    .merged
                    .iter()
                    .map(|entry| merged_row(entry, place, chosen));
                vec![group(title, rows.collect())]
            }
            Show::CleanUp => {
                let of = |wanted| {
                    let own = self.stale().filter(move |(_, stale)| *stale == wanted);
                    own.map(|(own, _)| self.own_row(own, place, chosen, repos))
                        .collect()
                };
                let own = self.rejected_own();
                let own = own.map(|own| self.own_row(own, place, chosen, repos));
                let rules = self.rejected_rules();
                let rules = rules.map(|rule| self.rule_row(rule, place, chosen));
                let packed = self.rejected_packed();
                let packed =
                    packed.map(|(pack, rule)| self.pack_rule_row(pack, rule, place, chosen));
                let elsewhere = self.rejected_elsewhere.iter().map(|(id, repo, count)| {
                    let about = match count {
                        1 => "1 rule is mostly rejected".to_owned(),
                        count => format!("{count} rules are mostly rejected"),
                    };
                    in_repo(*id, repo, Show::CleanUp, about)
                });
                let rejected = own.chain(rules).chain(packed).chain(elsewhere);
                vec![
                    group("Their files are gone", of(Stale::NoFiles)),
                    group("Not used for 90 days", of(Stale::Unused)),
                    group("Mostly rejected", rejected.collect()),
                ]
            }
            Show::Used => {
                let mut rows = own(|own| own.is_on);
                rows.extend(rules(Standing::InUse, false));
                rows.extend(self.packs_on().map(pack));
                vec![group("", rows)]
            }
            Show::All => {
                let rest = Standing::ALL[3..].iter();
                let rest = rest.map(|rest| group(rest.title(), rules(*rest, false)));
                let own = group("Added by you", own(|_| true));
                let packs = group("Rule packs", PACKS.iter().copied().map(pack).collect());
                let guides = self.guides.iter();
                let guides = guides.map(|guide| guide_row(guide, place, chosen));
                let guides = group("Rule files of other repositories", guides.collect());
                open.chain([own, guides, packs]).chain(rest).collect()
            }
        }
    }

    fn rule_row(&self, rule: &StoredRule, place: Spot, chosen: Option<Chosen>) -> Row {
        let Json(claim) = &rule.claim;
        let this = Chosen::Rule(rule.id);
        let about = format!(
            "{}:{} · {}",
            claim.path,
            claim.lines.0,
            claim.scope.describe()
        );
        Row {
            href: this.page(place),
            name: CodeText(&claim.text).plain().into_owned(),
            about: self.with_numbers(&rule.key(), about),
            tag: rule.paused.map(|_| (BadgeVariant::Warning, "Paused")),
            is_current: chosen == Some(this),
            ..Row::default()
        }
    }

    fn own_row(
        &self,
        own: &OwnKnowledge,
        place: Spot,
        chosen: Option<Chosen>,
        repos: &Repos,
    ) -> Row {
        let this = Chosen::Own(own.id);
        let about = format!("Added by you · {}", files(&own.patterns));
        Row {
            href: this.page(place),
            name: words::name(&own.title).into_owned(),
            mark: mark(&own.repos, repos),
            about: self.with_numbers(&own.key(), about),
            tag: (!own.is_on).then_some((BadgeVariant::Secondary, "Off")),
            is_current: chosen == Some(this),
            ..Row::default()
        }
    }

    fn pack_row(&self, pack: &'static Pack, place: Spot, chosen: Option<Chosen>) -> Row {
        let this = Chosen::Pack(pack.key);
        let rules = pack.rules.iter();
        let off = rules.filter(|rule| self.pack_rules_off.contains(rule.id));
        let is_inside = pack
            .rules
            .iter()
            .any(|rule| chosen == Some(Chosen::PackRule(rule.id)));
        let off = match off.count() {
            0 => String::new(),
            off => format!(", {off} off"),
        };
        Row {
            href: this.page(place),
            name: pack.name.to_owned(),
            about: format!("Rule pack · {} rules{off}", pack.rules.len()),
            tag: (!self.packs.contains(pack.key)).then_some((BadgeVariant::Secondary, "Off")),
            // Its rules have no rows of their own here.
            is_current: chosen == Some(this) || is_inside,
            ..Row::default()
        }
    }

    fn pack_rule_row(
        &self,
        pack: &Pack,
        rule: &'static PackRule,
        place: Spot,
        chosen: Option<Chosen>,
    ) -> Row {
        let this = Chosen::PackRule(rule.id);
        let about = format!("Rule pack {}", pack.name);
        Row {
            href: this.page(place),
            name: CodeText(rule.text).plain().into_owned(),
            about: self.with_numbers(rule.id, about),
            is_current: chosen == Some(this),
            ..Row::default()
        }
    }

    /// One line about the last reading, with what went wrong.
    pub fn status(&self) -> String {
        if self.repo.is_none() {
            return "Choose a repository to see the rules from its files.".to_owned();
        }
        let now = OffsetDateTime::now_utc();
        let mut status = String::new();
        let under_way = [
            (&self.readings, "Reading now", "Waiting to be read"),
            (
                &self.searches,
                "Looking for unwritten rules",
                "Waiting to look for unwritten rules",
            ),
        ];
        for (readings, running, queued) in under_way {
            if readings.is_running()
                && let Some(reading) = &readings.newest
            {
                let state = match reading.status {
                    ReadingStatus::Running => running,
                    _ => queued,
                };
                let _ = write!(
                    status,
                    "{state}, asked for {}. This can take a few minutes. ",
                    age(now - reading.created_at)
                );
            }
        }
        match &self.readings.complete {
            Some(reading) => {
                let ended = reading.finished_at.unwrap_or(reading.created_at);
                let files = u32::try_from(reading.files.len()).unwrap_or(u32::MAX);
                let _ = write!(
                    status,
                    "Read {} from {}.",
                    age(now - ended),
                    count(files, "file")
                );
            }
            None if !self.readings.is_running() => {
                status.push_str("The rule files were not read yet.")
            }
            None => {}
        }
        if let Some(notice) = self.readings.newest.as_ref().and_then(notice) {
            let _ = write!(status, " {notice}");
        }
        if let Some(result) = self.searches.newest.as_ref().and_then(search_result) {
            let _ = write!(status, " {result}");
        }
        status.trim().to_owned()
    }

    /// The version of the files that was read.
    fn commit(&self) -> &str {
        let readings = [&self.readings.complete, &self.readings.newest]
            .into_iter()
            .flatten();
        let commits = readings.filter_map(|reading| reading.commit_sha.as_deref());
        commits.into_iter().next().unwrap_or("HEAD")
    }
}

/// Whether reviews use a rule from a file now.
fn is_used(rule: &StoredRule) -> bool {
    standing(rule) == Standing::InUse && rule.paused.is_none()
}

/// Like `12 fired, 2 fixed, 8 rejected`.
fn short(numbers: &Numbers) -> String {
    let Numbers {
        fired,
        fixed,
        rejected,
        ..
    } = numbers;
    format!("{fired} fired, {fixed} fixed, {rejected} rejected")
}

fn merged_row(entry: &Entry, place: Spot, chosen: Option<Chosen>) -> Row {
    let this = Chosen::Merged(entry.repo_id, entry.number);
    Row {
        href: this.page(place),
        name: words::name(&CodeText(&entry.summary).plain()).into_owned(),
        about: format!(
            "{} #{} · {}",
            entry.repo,
            entry.number,
            entry.merged_at.date()
        ),
        is_current: chosen == Some(this),
        ..Row::default()
    }
}

/// Like `Pull requests #3 and #7`.
fn pulls(suggestion: &Suggestion) -> String {
    let numbers = suggestion.numbers.iter().map(|number| format!("#{number}"));
    format!("Pull requests {}", names(&numbers.collect::<Vec<_>>()))
}

fn files(patterns: &[String]) -> String {
    if patterns.is_empty() {
        "All files".to_owned()
    } else {
        patterns.join(", ")
    }
}

/// Without what makes no difference to a reader.
fn plain(text: &str) -> &str {
    text.trim().trim_end_matches('.')
}

/// Cuts a rule at the end of a word.
fn short_title(text: &str) -> String {
    let text = CodeText(text).plain();
    if text.chars().count() <= TITLE_CHARS {
        return text.trim_end_matches('.').to_owned();
    }
    let mut title = String::new();
    let mut length = 0;
    for word in text.split_whitespace() {
        length += word.chars().count() + 1;
        if length > TITLE_CHARS && !title.is_empty() {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    let end = title.trim_end_matches([',', ';', ':', '.']).len();
    title.truncate(end);
    // A single word can be longer than the line.
    title = title.chars().take(TITLE_CHARS).collect();
    title.push_str("...");
    title
}

pub(super) struct Link {
    pub label: String,
    pub url: String,
}

impl<L: DataLoader> WebRenderSync<L> for &Link {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <a class="pb-link pb-place" href={self.url.as_str()}>{self.label.as_str()}</a>
        }
        .render(cx)
    }
}

struct AnswerButton {
    label: String,
    value: &'static str,
}

/// Points at the version of the files that was read.
pub(super) struct Linker<'a> {
    pub on_github: &'a OnGitHub,
    pub repo: &'a str,
    pub commit: &'a str,
}

impl Linker<'_> {
    pub fn file(&self, path: &str) -> String {
        self.on_github.file(self.repo, self.commit, path)
    }

    pub fn link(&self, path: &str, line: u32) -> Link {
        Link {
            label: format!("{path}:{line}"),
            url: format!("{}#L{line}", self.file(path)),
        }
    }

    fn source(&self, claim: &Claim) -> Link {
        self.link(&claim.path, claim.lines.0)
    }

    fn links(&self, places: &[Place]) -> Vec<Link> {
        let shown = places.iter().take(SHOWN_PLACES);
        shown
            .map(|place| self.link(&place.path, place.line))
            .collect()
    }
}

pub(super) fn count(number: u32, name: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {name}{plural}")
}

/// What the admin should know about the last reading.
fn notice(reading: &Reading) -> Option<String> {
    let error = reading.error.as_deref().unwrap_or_default();
    let text = match reading.status {
        ReadingStatus::Queued if !error.is_empty() => {
            format!("The last try failed and is repeated soon: {error}")
        }
        ReadingStatus::Queued | ReadingStatus::Running | ReadingStatus::Done => return None,
        ReadingStatus::Partial => format!(
            "Only a part was read. {} Read the rules again to go on, or raise the limit in \
             the settings first.",
            upper_first(error)
        ),
        ReadingStatus::Failed => format!("The rules could not be read: {error}"),
        ReadingStatus::Cancelled => {
            "The last reading was cancelled. What it had found until then is kept.".to_owned()
        }
    };
    Some(text)
}

/// What came of the last search for unwritten rules.
fn search_result(reading: &Reading) -> Option<String> {
    let error = reading.error.as_deref().unwrap_or_default();
    let ended = reading.finished_at.unwrap_or(reading.created_at);
    let when = age(OffsetDateTime::now_utc() - ended);
    let found = match u32::try_from(reading.rule_count.unwrap_or_default()) {
        Ok(1..) if reading.rule_count == Some(1) => "1 suggestion".to_owned(),
        Ok(number @ 1..) => format!("{number} suggestions"),
        _ => "nothing new that the code clearly follows".to_owned(),
    };
    Some(match reading.status {
        ReadingStatus::Queued if !error.is_empty() => {
            format!("The last try failed and is repeated soon: {error}")
        }
        ReadingStatus::Queued | ReadingStatus::Running => return None,
        ReadingStatus::Done => format!("Looked for unwritten rules {when}: {found}."),
        ReadingStatus::Partial => format!(
            "Looked for unwritten rules {when}, but only in part: {found}. {}",
            upper_first(error)
        ),
        ReadingStatus::Failed => format!("Unwritten rules could not be looked for: {error}"),
        ReadingStatus::Cancelled => {
            "The last search for unwritten rules was cancelled, so it suggests nothing.".to_owned()
        }
    })
}

/// Every question can be answered with yes or no. The suggested answer comes first.
fn answers(evidence: &Evidence) -> Vec<AnswerButton> {
    let button = |label: &str, value| AnswerButton {
        label: label.to_owned(),
        value,
    };
    let mut answers = vec![button("Yes, flag it in reviews", "use")];
    answers.extend(allowable_files(evidence).map(|files| match files.len() {
        1 => button("Yes, but allow this file", "except"),
        number => button(&format!("Yes, but allow these {number} files"), "except"),
    }));
    let outdated = button("No, the document is outdated", "outdated");
    if evidence.is_outdated || evidence.tally.against > evidence.tally.follow {
        answers.insert(0, outdated);
    } else {
        answers.push(outdated);
    }
    answers
}

fn why_not_used(kind: &Kind, reason: Option<Reason>) -> String {
    match (reason, kind) {
        (Some(Reason::Unwanted), _) => "You decided not to use it".to_owned(),
        (Some(Reason::Outdated), _) => "You said that the document is outdated".to_owned(),
        (Some(Reason::Replaced), _) => {
            "It was in use until its text changed or went away".to_owned()
        }
        (None, Kind::Enforced(by)) => format!("Already checked by {by}"),
        (None, Kind::Workflow) => {
            "About how people or coding agents work, which reviews cannot check".to_owned()
        }
        (None, Kind::Vague | Kind::Review) => "Too general to check in a review".to_owned(),
    }
}

/// Where a search for unwritten rules begins, below the tab.
pub(in crate::admin) const SEARCH: &str = "/search";

/// Before a repository is searched for unwritten rules. The usual price is missing when nobody knows
/// what the models cost.
pub(in crate::admin) fn ask_search(
    repo: &KnownRepo,
    place: Spot,
    usual_usd: Option<f64>,
    limit_usd: f64,
) -> Question {
    let limit = dollars(limit_usd);
    let price = match usual_usd {
        Some(usual) if usual < limit_usd => {
            format!(
                "It costs about {} and never more than {limit}.",
                dollars(usual)
            )
        }
        _ => format!("It costs at most {limit}."),
    };
    let about = AboutRepo {
        repo: repo.repo_id,
        place,
    };
    Question {
        title: format!("Find unwritten rules in {}?", repo.repo),
        text: format!(
            "A model looks for rules that the code follows but nobody wrote down. You then decide \
             about each one. {price}"
        )
        .into(),
        is_danger: false,
        button: "Find rules",
        action: format!("{KNOWLEDGE}{SEARCH}"),
        back: place.page(""),
        fields: about.fields().to_vec(),
    }
}

/// Starts or cancels a reading, and adds knowledge.
pub(in crate::admin) struct Actions {
    /// The repository whose rules can be read.
    pub repo: Option<i64>,
    pub place: Spot,
    pub is_reading: bool,
    pub was_read: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Actions {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (action, label) = match (self.is_reading, self.was_read) {
            (true, _) => ("cancel", "Cancel the reading"),
            (false, true) => ("read", "Read the rules again"),
            (false, false) => ("read", "Read the rules"),
        };
        let action = format!("{KNOWLEDGE}/{action}");
        html_sync! {
            {if let Some(repo) = self.repo {
                let search = self.place.page(SEARCH);
                html_sync! {
                    {(!self.is_reading).then(|| quiet_link(&search, "Find unwritten rules"))}
                    <form method="post" action={action}>
                        {AboutRepo { repo, place: self.place }}
                        {quiet_button(label)}
                    </form>
                }.render(cx)?;
            }}
            {NewButton { href: Chosen::New.page(self.place), text: "Add knowledge" }}
        }
        .render(cx)
    }
}

/// What a form about the rules of a repository sends, with the view to come back to.
pub(super) struct AboutRepo {
    pub repo: i64,
    pub place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for AboutRepo {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {for (name, value) in self.fields() {
                html_sync! { <input type="hidden" name={name} value={value} /> }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

impl AboutRepo {
    fn fields(&self) -> [(&'static str, String); 2] {
        let seen_from = self.place.repo.map(|repo| repo.to_string());
        [
            ("repo", self.repo.to_string()),
            ("place", seen_from.unwrap_or_default()),
        ]
    }
}

/// The right side of the page.
pub(in crate::admin) enum KnowledgeDetail {
    Rule(Box<RuleDetail>),
    Own(Box<OwnDetail>),
    Merged(MergedDetail),
    Pack(PackDetail),
    PackRule(PackRuleDetail),
    Guide(Box<GuideDetail>),
    NewGuide(Box<NewGuide>),
    LeftOut(Vec<LeftOut>),
    /// No rule file was found.
    NoFiles,
    Explained(Explained),
}

impl<L: DataLoader> WebRenderSync<L> for KnowledgeDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self {
            Self::Rule(detail) => detail.render(cx),
            Self::Own(detail) => detail.render(cx),
            Self::Merged(detail) => detail.render(cx),
            Self::Pack(detail) => detail.render(cx),
            Self::PackRule(detail) => detail.render(cx),
            Self::Guide(detail) => detail.render(cx),
            Self::NewGuide(detail) => detail.render(cx),
            Self::LeftOut(files) => NotRead { files }.render(cx),
            Self::NoFiles => NoFiles.render(cx),
            Self::Explained(detail) => detail.render(cx),
        }
    }
}

struct NoFiles;

impl<L: DataLoader> WebRenderSync<L> for NoFiles {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {DetailHead { title: "No rule files found", children: () }}
            <p class="tc-quiet">
                "Write the rules of your team into AGENTS.md at the top of the default branch, one rule per line, and read them again. These files are read, also in folders where they apply:"
            </p>
            <ul class="pb-tags pb-mono">
                {for name in RULE_FILE_NAMES { html_sync! { <li>{name}</li> }.render(cx)?; }}
            </ul>
        }
        .render(cx)
    }
}

struct NotRead {
    files: Vec<LeftOut>,
}

impl<L: DataLoader> WebRenderSync<L> for NotRead {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {DetailHead { title: "Files that were not read", children: () }}
            <ul class="pb-list">
                {for file in &self.files {
                    html_sync! {
                        <li><span class="pb-mono">{file.path.as_str()}</span> ": " {&*file.reason}</li>
                    }.render(cx)?;
                }}
            </ul>
        }
        .render(cx)
    }
}

/// A fact in one line, such as where a rule comes from.
pub(super) struct FactLine<C> {
    pub name: &'static str,
    pub value: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for FactLine<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div>
                <dt>{self.name}</dt>
                <dd>{self.value}</dd>
            </div>
        }
        .render(cx)
    }
}

/// A rule from a file, with what the code says about it.
pub(in crate::admin) struct RuleDetail {
    rule: StoredRule,
    repo: i64,
    place: Spot,
    source: Link,
    follow: Vec<Link>,
    against: Vec<Link>,
    /// Places that break it and are not listed.
    more_against: usize,
    counts: Option<Counts>,
}

impl RuleDetail {
    pub fn new(
        rule: StoredRule,
        repo: &KnownRepo,
        entries: &Entries,
        on_github: &OnGitHub,
        place: Spot,
    ) -> Self {
        let linker = Linker {
            on_github,
            repo: &repo.repo,
            commit: entries.commit(),
        };
        let evidence = rule.evidence.as_ref().map(|Json(evidence)| evidence);
        let against = evidence.map_or(&[][..], |evidence| &evidence.against);
        let tally = evidence.map_or(0, |evidence| evidence.tally.against as usize);
        let against = linker.links(against);
        let mut guides = entries.guides.iter();
        let guide = guides.find(|guide| guide.name() == rule.claim.path);
        Self {
            source: guide.map_or_else(
                || linker.source(&rule.claim),
                |guide| guide_line(on_github, guide, rule.claim.lines.0),
            ),
            follow: evidence
                .map(|evidence| linker.links(&evidence.follow))
                .unwrap_or_default(),
            more_against: tally.saturating_sub(against.len()),
            against,
            counts: entries.numbers_of(rule.key(), is_used(&rule), Chosen::Rule(rule.id), place),
            rule,
            repo: repo.repo_id,
            place,
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for RuleDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            rule,
            repo,
            place,
            source,
            follow,
            against,
            more_against,
            counts,
        } = self;
        let Json(claim) = &rule.claim;
        let standing = standing(&rule);
        let (variant, state) = standing.tag();
        let title = short_title(&claim.text);
        let evidence = rule.evidence.as_ref().map(|Json(evidence)| evidence);
        let allowed = rule.allowed_files.join(", ");
        let decided = rule.decided_at.map(|at| {
            let when = age(OffsetDateTime::now_utc() - at);
            match &rule.decided_by {
                Some(by) => format!("{when}, from {by}"),
                None => when,
            }
        });
        let paused = rule.paused.map(|paused| match paused {
            Paused::Changed => {
                "Reviews do not use it for now, because its text changed. Read the rules again."
            }
            Paused::Missing => "Reviews do not use it for now, because its file is gone.",
        });
        html_sync! {
            {DetailHead {
                title: &title,
                children: html_sync! {
                    {tag_of(BadgeVariant::Default, "Rule")}
                    {if rule.paused.is_some() {
                        tag_of(BadgeVariant::Warning, "Paused")
                    } else {
                        tag_of(variant, state)
                    }}
                },
            }}
            <dl class="tc-facts">
                {FactLine { name: "Source", value: &source }}
                {FactLine { name: "Applies to", value: html_sync! { <span class="pb-mono">{claim.scope.describe()}</span> } }}
                {(!rule.allowed_files.is_empty()).then(|| FactLine {
                    name: "Except in",
                    value: html_sync! { <span class="pb-mono">{allowed}</span> },
                })}
                {(standing == Standing::InUse).then_some(decided).flatten().map(|value| FactLine { name: "Confirmed", value })}
            </dl>
            <p>{CodeText(&claim.text)}</p>
            {(plain(&claim.quote) != plain(&claim.text)).then(|| html_sync! {
                <p class="tc-quiet">"Written as " <q>{CodeText(&claim.quote)}</q></p>
            })}
            {for (name, part) in claim.rationale.parts() {
                html_sync! {
                    <p class="tc-quiet">{name} ", from the same file"</p>
                    <pre class="pb-prompt-text">{part}</pre>
                }.render(cx)?;
            }}
            {if let Some(text) = paused {
                html_sync! { <p class="tc-quiet">{text}</p> }.render(cx)?;
            }}
            {if standing == Standing::NotUsed {
                let reason = why_not_used(&claim.kind, rule.reason);
                html_sync! { <p class="tc-quiet">{reason} "."</p> }.render(cx)?;
            }}
            {if let Some(evidence) = evidence {
                let text = evidence.describe();
                let asks = (standing == Standing::Disagrees).then_some(claim.question.as_str());
                html_sync! {
                    <p class="tc-quiet">
                        {CodeText(&text)}
                        {(!evidence.note.is_empty()).then(|| html_sync! { " " {CodeText(&evidence.note)} })}
                    </p>
                    {asks.map(|question| html_sync! { <p>{CodeText(question)}</p> })}
                }.render(cx)?;
            }}
            {Places { title: "Follows it", tone: "good", links: &follow, more: 0 }}
            {Places { title: "Breaks it", tone: "bad", links: &against, more: more_against }}
            {counts}
            {Answers { rule: &rule, repo, standing, place }}
        }
        .render(cx)
    }
}

struct Places<'a> {
    title: &'static str,
    tone: &'static str,
    links: &'a [Link],
    more: usize,
}

impl<L: DataLoader> WebRenderSync<L> for Places<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            title,
            tone,
            links,
            more,
        } = self;
        if links.is_empty() {
            return Ok(());
        }
        html_sync! {
            <section class="tc-places" data-tone={tone}>
                <h3>{title}</h3>
                <ul class="pb-cut">
                    {for link in links { html_sync! { <li>{link}</li> }.render(cx)?; }}
                    {(more > 0).then(|| html_sync! { <li>"and " {more} " more"</li> })}
                </ul>
            </section>
        }
        .render(cx)
    }
}

/// The buttons that decide about a rule.
struct Answers<'a> {
    rule: &'a StoredRule,
    repo: i64,
    standing: Standing,
    place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for Answers<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            rule,
            repo,
            standing,
            place,
        } = self;
        let button = |label: &str, value| AnswerButton {
            label: label.to_owned(),
            value,
        };
        let evidence = rule.evidence.as_ref().map(|Json(evidence)| evidence);
        let (has_suggestion, buttons) = match (standing, evidence) {
            (Standing::Disagrees, Some(evidence)) => (true, answers(evidence)),
            (Standing::Agrees | Standing::Unconfirmed, _) => (
                standing == Standing::Agrees,
                vec![
                    button("Yes, flag it in reviews", "use"),
                    button("Do not use this rule", "drop"),
                ],
            ),
            (Standing::InUse, _) => (false, vec![button("Stop using", "drop")]),
            _ if matches!(rule.reason, Some(Reason::Unwanted | Reason::Outdated)) => {
                (false, vec![button("Ask me again", "ask_again")])
            }
            _ => return Ok(()),
        };
        html_sync! {
            <form class="pb-answers" method="post" action="/agent-setup/knowledge/answer">
                {AboutRepo { repo, place }}
                <input type="hidden" name="rule" value={rule.id} />
                <input type="hidden" name="show" value={show_value(place.show)} />
                <input type="hidden" name="was_open" value={if standing.is_open() { "true" } else { "false" }} />
                {for (index, answer) in buttons.iter().enumerate() {
                    let is_suggested = has_suggestion && index == 0;
                    let label = html_sync! {
                        {answer.label.as_str()}
                        {is_suggested.then(|| html_sync! { " " <small>"Suggested"</small> })}
                    };
                    ActionButton {
                        color: (!is_suggested).then_some(ButtonColor::Secondary),
                        ..ActionButton::new("answer", answer.value, label)
                    }.render(cx)?;
                }}
            </form>
        }
        .render(cx)
    }
}

pub(in crate::admin) fn show_value(show: Show) -> &'static str {
    match show {
        Show::All => "all",
        Show::Ask => "ask",
        Show::Used => "used",
        Show::Own => "own",
        Show::Merged => "merged",
        Show::CleanUp => "clean_up",
    }
}

/// What the form of an own entry shows, which after a mistake is what was typed.
#[derive(Default)]
pub(in crate::admin) struct OwnForm {
    /// The state that it was made from.
    pub seen: String,
    pub kind: OwnKind,
    pub title: String,
    pub text: String,
    pub reason: String,
    pub bad_example: String,
    pub good_example: String,
    /// Empty for all repositories.
    pub repos: Vec<String>,
    pub patterns: Vec<String>,
    pub refusal: Option<Refusal>,
    /// The text that someone else has saved in the meantime.
    pub theirs: Option<String>,
}

impl OwnForm {
    /// Starts with what people said. As background it can only make reviews quieter.
    pub fn suggested(suggestion: &Suggestion, known: &[KnownRepo]) -> Self {
        Self {
            kind: OwnKind::Background,
            title: short_title(&suggestion.text),
            text: suggestion.text.clone(),
            repos: vec![name_now(suggestion.repo_id, &suggestion.repo, known)],
            ..Self::default()
        }
    }

    /// Starts with what the code follows, for the files that it was counted in.
    pub fn unwritten(own: &SuggestedRule, known: &[KnownRepo]) -> Self {
        let Json(rule) = &own.rule;
        Self {
            kind: OwnKind::Rule,
            title: short_title(&rule.text),
            text: rule.text.clone(),
            repos: vec![name_now(own.repo_id, &own.repo, known)],
            patterns: rule.globs.clone(),
            ..Self::default()
        }
    }
}

/// A repository can have another name since a suggestion was made.
fn name_now(repo_id: i64, before: &str, known: &[KnownRepo]) -> String {
    let mut known = known.iter();
    let repo = known.find(|repo| repo.repo_id == repo_id);
    repo.map_or(before, |repo| &repo.repo).to_owned()
}

/// What a new entry is made from, unless the admin writes it.
pub(in crate::admin) enum Origin {
    /// What people said.
    Lesson(Suggestion),
    /// What the code follows.
    Unwritten(SuggestedRule),
}

impl Origin {
    fn chosen(&self) -> Chosen {
        match self {
            Self::Lesson(suggestion) => Chosen::Suggested(suggestion.id),
            Self::Unwritten(own) => Chosen::Unwritten(own.id),
        }
    }
}

/// An entry that the admin wrote, or a new one.
pub(in crate::admin) struct OwnDetail {
    /// Missing for a new one.
    pub stored: Option<OwnKnowledge>,
    pub origin: Option<Origin>,
    /// Missing for background and for a new one.
    pub counts: Option<Counts>,
    /// The number and title of entries that say something like the suggestion.
    pub similar: Vec<(i64, String)>,
    pub repos: Repos,
    pub on_github: OnGitHub,
    pub form: OwnForm,
    pub place: Spot,
}

/// A merged pull request that later reviews can see.
pub(in crate::admin) struct MergedDetail {
    pub entry: Entry,
    pub on_github: OnGitHub,
    pub place: Spot,
}

/// Before a merged pull request is forgotten.
pub(in crate::admin) fn ask_forgetting(entry: &Entry, place: Spot) -> Question {
    let this = Chosen::Merged(entry.repo_id, entry.number);
    Question {
        title: format!("Forget pull request #{}?", entry.number),
        text: "Its text is deleted here, and it does not come back. Nothing changes on GitHub."
            .into(),
        is_danger: true,
        button: "Forget",
        action: place.page(&format!("{}/forget", this.below())),
        back: this.page(place),
        fields: Vec::new(),
    }
}

impl<L: DataLoader> WebRenderSync<L> for MergedDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            entry,
            on_github,
            place,
        } = self;
        let Entry {
            repo_id,
            number,
            repo,
            base_ref,
            merged_at,
            summary,
            files: Json(files),
            last_used_at,
        } = &entry;
        let title = format!("Pull request #{number}");
        let source = Link {
            label: format!("{repo}#{number}"),
            url: on_github.pull(repo, *number),
        };
        let merged = format!("{} into {base_ref}", merged_at.date());
        let used = last_used(*last_used_at);
        let forget = Chosen::Merged(*repo_id, *number).below();
        let forget = place.page(&format!("{forget}/forget"));
        let more = files.len().saturating_sub(SHOWN_PLACES);
        html_sync! {
            {DetailHead {
                title: &title,
                children: tag_of(BadgeVariant::Default, "Merged change"),
            }}
            <dl class="tc-facts">
                {FactLine { name: "Source", value: &source }}
                {FactLine { name: "Merged", value: merged }}
                {FactLine { name: "Last used", value: used }}
            </dl>
            <p>{CodeText(summary)}</p>
            {(!files.is_empty()).then(|| SmallBox {
                title: "Changed files",
                children: html_sync! {
                    <ul>
                        {for (path, version) in files.iter().take(SHOWN_PLACES) {
                            let gone = version.is_empty().then(|| html_sync! {
                                <span class="tc-quiet">" (deleted)"</span>
                            });
                            html_sync! {
                                <li><span class="pb-mono">{path.as_str()}</span>{gone}</li>
                            }.render(cx)?;
                        }}
                        {(more > 0).then(|| html_sync! { <li class="tc-quiet">"and " {more} " more"</li> })}
                    </ul>
                },
            })}
            <p class="tc-quiet">
                "The search for bugs sees this in later pull requests about the same files or topic. It is marked as possibly outdated once the files change again, and forgotten after 180 days, or when they are gone or the change is reverted."
            </p>
            <p>{quiet_link(&forget, "Forget it")}</p>
        }
        .render(cx)
    }
}

fn last_used(at: Option<OffsetDateTime>) -> String {
    match at {
        Some(at) => age(OffsetDateTime::now_utc() - at),
        None => "Not yet".to_owned(),
    }
}

/// When a review last needed an own entry, and what is wrong with it.
struct Used<'a> {
    own: &'a OwnKnowledge,
}

impl<L: DataLoader> WebRenderSync<L> for Used<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let used = last_used(self.own.last_used_at);
        let hint = match self.own.stale(OffsetDateTime::now_utc()) {
            Some(Stale::NoFiles) => {
                Some(" No file matches it any more. Change its files or delete it.")
            }
            Some(Stale::Unused) => Some(" No review has needed it for 90 days. Is it still right?"),
            None => None,
        };
        html_sync! { <p class="tc-quiet">"Last used: " {used} "." {hint}</p> }.render(cx)
    }
}

/// How often a rule fired and what became of it, with the question whether to go on when most of it
/// was rejected.
pub(in crate::admin) struct Counts {
    key: String,
    numbers: Numbers,
    is_suggested: bool,
    /// A rule from a file is counted in its own repository, and all others are counted in all.
    is_of_repo: bool,
    /// The page of the rule.
    back: String,
}

impl<L: DataLoader> WebRenderSync<L> for Counts {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            key,
            numbers,
            is_suggested,
            is_of_repo,
            back,
        } = self;
        let Numbers {
            fired,
            fixed,
            rejected,
            wrong,
            ..
        } = numbers;
        let place = if is_of_repo {
            "this repository"
        } else {
            "all repositories"
        };
        html_sync! {
            {SmallBox {
                title: "What became of its findings",
                children: html_sync! {
                    <p class="tc-quiet">"In " {place} ", over the last " {COUNTED_DAYS} " days."</p>
                    <ul>
                        <li>
                            <b>{fired} " fired"</b>
                            <span class="tc-quiet">": different findings that reviews showed, each counted once for a pull request."</span>
                        </li>
                        <li>
                            <b>{fixed} " fixed"</b>
                            <span class="tc-quiet">": findings that a later push resolved."</span>
                        </li>
                        <li>
                            <b>{rejected} " rejected"</b>
                            <span class="tc-quiet">": findings that somebody called wrong, trivial or \"won't fix\"."</span>
                        </li>
                    </ul>
                    {is_suggested.then(|| html_sync! {
                        <p>
                            <b>"Mostly rejected."</b>
                            " People rejected " {rejected} " findings, " {wrong} " as wrong and " {rejected - wrong}
                            " as not worth a fix, and " {fixed} " were fixed. If the rule does not help you, press \"Stop using\". It stays on until you do."
                        </p>
                        <form class="pb-answers" method="post" action="/agent-setup/knowledge/keep">
                            <input type="hidden" name="back" value={back} />
                            {ActionButton {
                                color: Some(ButtonColor::Secondary),
                                ..ActionButton::new("rule", key.as_str(), "Keep this rule")
                            }}
                        </form>
                    })}
                },
            }}
        }
        .render(cx)
    }
}

/// Before an own entry is deleted.
pub(in crate::admin) fn ask_delete(own: &OwnKnowledge, place: Spot) -> Question {
    Question {
        title: format!("Delete {}?", words::name(&own.title)),
        text: "Reviews no longer know it. Findings that name it stay.".into(),
        is_danger: true,
        button: "Delete",
        action: place.page(&format!("/own/{}/delete", own.id)),
        back: Chosen::Own(own.id).page(place),
        fields: Vec::new(),
    }
}

impl<L: DataLoader> WebRenderSync<L> for OwnDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            stored,
            origin,
            counts,
            similar,
            repos,
            on_github,
            form,
            place,
        } = self;
        let id = stored.as_ref().map(|own| own.id);
        let suggested = origin.as_ref().map(Origin::chosen);
        let chosen = id.map(Chosen::Own).or(suggested).unwrap_or(Chosen::New);
        let page = chosen.page(place);
        let delete = id.map(|id| place.page(&format!("/own/{id}/delete")));
        let overview = place.page("");
        let cancel = if id.is_some() { &page } else { &overview };
        let title = match (&stored, &origin) {
            (Some(own), _) => words::name(&own.title),
            (None, Some(_)) => "Suggested".into(),
            (None, None) => "Add knowledge".into(),
        };
        let refusal = form.refusal.as_ref();
        let is_wrong = |wrong: fn(&Invalid) -> bool| matches!(refusal, Some(Refusal::Invalid(reason)) if wrong(reason));
        let is_long = |part: &str| matches!(refusal, Some(Refusal::Invalid(Invalid::LongPart { what, .. })) if *what == part);
        let name_error = is_wrong(|reason| matches!(reason, Invalid::NoName | Invalid::LongName))
            || matches!(refusal, Some(Refusal::Refused(_, Refused::NameTaken)));
        let target = format!("{page}#detail");
        html_sync! {
            {DetailHead {
                title: &title,
                children: stored.as_ref().map(|own| StateOfOwn { own, place }),
            }}
            {stored.as_ref().map(|own| Reach { repos: &own.repos, place: place.seen() })}
            {stored.as_ref().map(|own| Used { own })}
            {counts}
            {origin.as_ref().map(|origin| From { origin, on_github: &on_github })}
            {(!similar.is_empty()).then(|| SmallBox {
                title: "You may have this already",
                children: html_sync! {
                    <ul>
                        {for (id, title) in &similar {
                            let page = Chosen::Own(*id).page(place);
                            html_sync! {
                                <li><a class="pb-link" href={page}>{&*words::name(title)}</a></li>
                            }.render(cx)?;
                        }}
                    </ul>
                },
            })}
            {Problem { refusal, theirs: form.theirs.as_deref() }}
            <form class="tc-form" method="post" action={target} data-guard={guard(refusal.is_some())}>
                <input type="hidden" name="seen" value={form.seen.as_str()} />
                <fieldset class="tc-choices">
                    <legend class="pb-sr">"Kind"</legend>
                    {KindChoice {
                        value: "rule",
                        name: "Rule",
                        about: "Reviews report code that breaks it",
                        is_chosen: form.kind == OwnKind::Rule,
                    }}
                    {KindChoice {
                        value: "background",
                        name: "Background",
                        about: "Reviews know it, but report nothing for it",
                        is_chosen: form.kind == OwnKind::Background,
                    }}
                </fieldset>
                {NameField {
                    label: "Short title",
                    value: &form.title,
                    placeholder: "A few words for the list",
                    invalid: name_error,
                }}
                {ShortText {
                    id: "text",
                    label: "What should reviews know?",
                    value: &form.text,
                    placeholder: "One rule or fact, in your own words",
                    most: MAX_TEXT_CHARS,
                    is_required: true,
                    invalid: is_wrong(|reason| matches!(reason, Invalid::NoText(_) | Invalid::LongText { .. })),
                }}
                <p class="tc-quiet">"For a rule, you can add why it exists and what it looks like in code. Findings can then say why. Background does not use these."</p>
                {ShortText {
                    id: "reason",
                    label: "Reason (optional)",
                    value: &form.reason,
                    placeholder: "What goes wrong without it",
                    most: MAX_REASON_CHARS,
                    is_required: false,
                    invalid: is_long("reason"),
                }}
                {ShortText {
                    id: "bad_example",
                    label: "Bad example (optional)",
                    value: &form.bad_example,
                    placeholder: "Code that breaks it",
                    most: MAX_EXAMPLE_CHARS,
                    is_required: false,
                    invalid: is_long("bad example"),
                }}
                {ShortText {
                    id: "good_example",
                    label: "Good example (optional)",
                    value: &form.good_example,
                    placeholder: "Code that keeps to it",
                    most: MAX_EXAMPLE_CHARS,
                    is_required: false,
                    invalid: is_long("good example"),
                }}
                {ReposField {
                    known: &repos.known,
                    picked: &form.repos,
                    invalid: is_wrong(|reason| matches!(reason, Invalid::UnknownRepo(_) | Invalid::TooManyRepos(_))),
                }}
                {FilesField {
                    label: "Folders or files, empty for all",
                    picked: &form.patterns,
                    invalid: is_wrong(|reason| matches!(reason, Invalid::BadPattern(_) | Invalid::TooManyPatterns)),
                }}
                {if let Some(suggested) = suggested {
                    SuggestionEnd { dismiss: &place.page(&format!("{}/dismiss", suggested.below())) }.render(cx)?;
                } else {
                    FormEnd { cancel, last: delete.as_deref().map(|delete| ("Delete", delete)) }.render(cx)?;
                }}
            </form>
            {(chosen == Chosen::New).then(|| SmallBox {
                title: "Examples",
                children: html_sync! {
                    <p><b>"Rule: "</b> <span class="tc-quiet">"Refunds over $500 need a second person."</span></p>
                    <p>
                        <b>"Background: "</b>
                        <span class="tc-quiet">"Invoices are sent by an old service that cannot be changed."</span>
                    </p>
                },
            })}
        }
        .render(cx)
    }
}

/// Where a suggestion comes from.
struct From<'a> {
    origin: &'a Origin,
    on_github: &'a OnGitHub,
}

impl<L: DataLoader> WebRenderSync<L> for From<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let on_github = self.on_github;
        let Suggestion {
            repo,
            numbers,
            asked_by,
            ..
        } = match self.origin {
            Origin::Lesson(suggestion) => suggestion,
            Origin::Unwritten(own) => return Counted { own, on_github }.render(cx),
        };
        let from = match asked_by {
            Some(login) => format!("{login} asked to remember this:"),
            None => "People said this in several pull requests:".to_owned(),
        };
        html_sync! {
            <p class="tc-quiet">
                {from}
                {for number in numbers {
                    let url = on_github.pull(repo, *number);
                    html_sync! {
                        " " <a class="pb-link" href={url} rel="noreferrer">"#" {*number}</a>
                    }.render(cx)?;
                }}
                ". Reviews use it only after you add it."
            </p>
        }
        .render(cx)
    }
}

/// What the code says about a rule that nobody wrote down.
struct Counted<'a> {
    own: &'a SuggestedRule,
    on_github: &'a OnGitHub,
}

impl<L: DataLoader> WebRenderSync<L> for Counted<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let SuggestedRule {
            repo,
            rule: Json(rule),
            commit_sha,
            ..
        } = self.own;
        let linker = Linker {
            on_github: self.on_github,
            repo,
            commit: commit_sha,
        };
        let exceptions = linker.links(&rule.exceptions);
        let more = rule.exceptions.len() - exceptions.len();
        html_sync! {
            <p>{CodeText(&rule.text)}</p>
            <p class="tc-quiet">
                "Nobody wrote this down. " {rule.describe()} " Reviews use it only after you add it."
            </p>
            {Places { title: "Follow it, for example", tone: "good", links: &linker.links(&rule.examples), more: 0 }}
            {Places { title: "Do not follow it", tone: "bad", links: &exceptions, more }}
        }
        .render(cx)
    }
}

struct SuggestionEnd<'a> {
    dismiss: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for SuggestionEnd<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="pb-form-end">
                {Button { children: Some("Add"), ..save_button() }}
                <span class="pb-space"></span>
                <button
                    type="submit"
                    formaction={self.dismiss}
                    formnovalidate
                    data-button
                    data-color="secondary"
                    data-variant="outline"
                >
                    "Dismiss"
                </button>
            </div>
        }
        .render(cx)
    }
}

/// All that is in a rule pack, so that nobody has to switch it on to find out.
pub(in crate::admin) struct PackDetail {
    pub pack: &'static Pack,
    pub is_on: bool,
    /// The ids of rules that are off, also those of other packs.
    pub off: BTreeSet<String>,
    pub numbers: HashMap<String, Numbers>,
    pub place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for PackDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            pack,
            is_on,
            off,
            numbers,
            place,
        } = self;
        let this = Chosen::Pack(pack.key);
        let files = pack.files.join(", ");
        let action = format!("{KNOWLEDGE}{}/switch", this.below());
        let state = StateAndSwitch {
            kind: if pack.is_style {
                "Style guide"
            } else {
                "Rule pack"
            },
            is_on,
            labels: ("Use this pack", "Stop using"),
            action,
            back: this.page(place),
        };
        let about = if pack.is_style {
            "How code should be written. A break of these rules is only told when an added line proves it, and as a suggestion."
        } else {
            "Usual mistakes that reviews look for on top of your own rules."
        };
        html_sync! {
            {DetailHead { title: pack.name, children: state }}
            <dl class="tc-facts">
                {FactLine { name: "Repositories", value: "All" }}
                {FactLine {
                    name: "Applies to",
                    value: html_sync! { <span class="pb-mono">{files}</span> },
                }}
            </dl>
            <p class="tc-quiet">
                {about}
                " Where your rules say otherwise, yours count. Each review compares its changes with the guides in extra calls to a model. Only the rules that the added lines can break are sent."
                {Sources(pack)}
            </p>
            <p class="tc-quiet">"It does not report " {pack.not_reported}</p>
            {for rule in pack.rules {
                let own = Chosen::PackRule(rule.id).page(place);
                let counted = numbers.get(rule.id).map(short);
                SmallBox {
                    title: rule.id,
                    children: html_sync! {
                        {off.contains(rule.id).then(|| html_sync! {
                            <p>"You switched this rule off."</p>
                        })}
                        {PackRuleText { rule }}
                        {counted.map(|counted| html_sync! { <p class="tc-quiet">{counted}</p> })}
                        <p><a class="pb-link" href={own}>"Numbers and switch"</a></p>
                    },
                }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

struct PackRuleText {
    rule: &'static PackRule,
}

impl<L: DataLoader> WebRenderSync<L> for PackRuleText {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { rule } = self;
        html_sync! {
            <p>{rule.text}</p>
            <p class="tc-quiet">{rule.reason}</p>
            <p class="tc-quiet">"Bad example"</p>
            <pre class="pb-prompt-text">{rule.bad}</pre>
            <p class="tc-quiet">"Good example"</p>
            <pre class="pb-prompt-text">{rule.good}</pre>
            {SourceOf(rule)}
        }
        .render(cx)
    }
}

/// One rule of a pack, which can be off while the others go on.
pub(in crate::admin) struct PackRuleDetail {
    pack: &'static Pack,
    rule: &'static PackRule,
    is_pack_on: bool,
    is_on: bool,
    counts: Option<Counts>,
    place: Spot,
}

impl PackRuleDetail {
    /// Returns nothing for an id that no pack has.
    pub fn new(id: &str, entries: &Entries, place: Spot) -> Option<Self> {
        let (pack, rule) = pack_rule(id)?;
        let is_pack_on = entries.packs.contains(pack.key);
        let is_on = !entries.pack_rules_off.contains(rule.id);
        let this = Chosen::PackRule(rule.id);
        Some(Self {
            pack,
            rule,
            is_pack_on,
            is_on,
            counts: entries.numbers_of(rule.id.to_owned(), is_pack_on && is_on, this, place),
            place,
        })
    }
}

impl<L: DataLoader> WebRenderSync<L> for PackRuleDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            pack,
            rule,
            is_pack_on,
            is_on,
            counts,
            place,
        } = self;
        let this = Chosen::PackRule(rule.id);
        let whole = Chosen::Pack(pack.key).page(place);
        let title = short_title(rule.text);
        let state = StateAndSwitch {
            kind: "Rule",
            is_on,
            labels: ("Use again", "Stop using"),
            action: format!("{KNOWLEDGE}{}/switch", this.below()),
            back: this.page(place),
        };
        html_sync! {
            {DetailHead {
                title: &title,
                children: html_sync! {
                    {if is_pack_on {
                        state.render(cx)?;
                    } else {
                        tag_of(BadgeVariant::Default, "Rule").render(cx)?;
                        tag_of(BadgeVariant::Secondary, "Off").render(cx)?;
                    }}
                },
            }}
            <dl class="tc-facts">
                {FactLine {
                    name: "Rule pack",
                    value: html_sync! { <a class="pb-link" href={whole}>{pack.name}</a> },
                }}
                {FactLine {
                    name: "Name",
                    value: html_sync! { <span class="pb-mono">{rule.id}</span> },
                }}
            </dl>
            {(!is_pack_on).then(|| html_sync! {
                <p class="tc-quiet">"Its rule pack is off, so reviews do not use it."</p>
            })}
            {counts}
            {PackRuleText { rule }}
        }
        .render(cx)
    }
}

/// The kind of an own entry, and whether reviews use it.
struct StateOfOwn<'a> {
    own: &'a OwnKnowledge,
    place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for StateOfOwn<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { own, place } = self;
        let kind = match own.kind {
            OwnKind::Rule => "Rule",
            OwnKind::Background => "Background",
        };
        StateAndSwitch {
            kind,
            is_on: own.is_on,
            labels: ("Use again", "Stop using"),
            action: format!("{KNOWLEDGE}/own/{}/switch", own.id),
            back: Chosen::Own(own.id).page(place),
        }
        .render(cx)
    }
}

/// What it is, whether reviews use it, and the button to change that.
struct StateAndSwitch {
    kind: &'static str,
    is_on: bool,
    /// What the button says to switch it on, and to switch it off.
    labels: (&'static str, &'static str),
    action: String,
    back: String,
}

impl<L: DataLoader> WebRenderSync<L> for StateAndSwitch {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            kind,
            is_on,
            labels: (on, off),
            action,
            back,
        } = self;
        let (tag, value, label) = if is_on {
            ((BadgeVariant::Success, "In use"), "off", off)
        } else {
            ((BadgeVariant::Secondary, "Off"), "on", on)
        };
        html_sync! {
            {tag_of(BadgeVariant::Default, kind)}
            {tag_of(tag.0, tag.1)}
            <form method="post" action={action}>
                <input type="hidden" name="back" value={back} />
                {ActionButton {
                    color: Some(ButtonColor::Secondary),
                    ..ActionButton::new("switch", value, label)
                }}
            </form>
        }
        .render(cx)
    }
}

struct KindChoice {
    value: &'static str,
    name: &'static str,
    about: &'static str,
    is_chosen: bool,
}

impl<L: DataLoader> WebRenderSync<L> for KindChoice {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <label class="tc-choice pb-cut">
                <input type="radio" name="kind" value={self.value} checked={self.is_chosen} />
                <b>{self.name}</b>
                <small>{self.about}</small>
            </label>
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_engine::knowledge::Tally;

    use super::*;

    fn evidence(follow: u32, against: u32) -> Evidence {
        let place = |line| Place {
            path: format!("src/{line}.py"),
            line,
        };
        Evidence {
            outcome: Outcome::Disagrees,
            tally: Tally {
                follow,
                against,
                files: 9,
                ..Tally::default()
            },
            follow: Vec::new(),
            against: (1..=against).map(place).collect(),
            is_outdated: false,
            note: String::new(),
        }
    }

    fn values(evidence: &Evidence) -> Vec<&'static str> {
        answers(evidence)
            .iter()
            .map(|answer| answer.value)
            .collect()
    }

    #[test]
    fn the_suggested_answer_comes_first() {
        assert_eq!(values(&evidence(41, 2)), ["use", "except", "outdated"]);
        assert_eq!(values(&evidence(2, 9)), ["outdated", "use", "except"]);
        // Too many files to name.
        assert_eq!(values(&evidence(50, 30)), ["use", "outdated"]);
        let mut old = evidence(41, 2);
        old.is_outdated = true;
        assert_eq!(values(&old)[0], "outdated");
    }

    #[test]
    fn places_link_to_the_version_that_was_read() {
        let linker = Linker {
            on_github: &OnGitHub::new("https://git.acme.test"),
            repo: "acme/web",
            commit: "c1",
        };
        let link = linker.link("src/[id]/a b#.ts", 3);
        assert_eq!(link.label, "src/[id]/a b#.ts:3");
        assert_eq!(
            link.url,
            "https://git.acme.test/acme/web/blob/c1/src/%5Bid%5D/a%20b%23.ts#L3"
        );
        assert_eq!(linker.links(&evidence(41, 9).against).len(), SHOWN_PLACES);
    }

    #[test]
    fn a_title_is_short_and_ends_with_a_whole_word() {
        assert_eq!(
            short_title("Dates are stored in UTC."),
            "Dates are stored in UTC"
        );
        let long = "Every amount is kept in cents until it is printed, also in tests.";
        assert_eq!(
            short_title(long),
            "Every amount is kept in cents until it is printed, also in..."
        );
        assert_eq!(short_title(&"x".repeat(90)).len(), TITLE_CHARS + 3);
    }
}

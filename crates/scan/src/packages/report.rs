//! Turns the answers of OSV into findings and says what was not checked.

use std::collections::HashMap;
use std::sync::Arc;

use knightsaber_core::finding::Severity;
use thiserror::Error;

use super::advisory::{Advisory, Danger, repaired_version};
use super::lockfile::Usage;
use super::{Answers, Ecosystem, PackageId, Place};
use crate::finding::{AdvisoryLink, FindingKind, ScanFinding};
use crate::texts::NoText;
use crate::words::{count, list, plain};

/// More than anybody reads. What is over the limit is counted.
const MAX_FINDINGS: usize = 50;
/// How many files and groups of packages the notes name one by one.
const MAX_NAMED: usize = 20;
/// How many holes one finding describes. The others are counted, and all are linked.
const MAX_DESCRIBED: usize = 3;
const MAX_LINKS: usize = 20;
const SUMMARY_CHARS: usize = 140;

/// What is known about the packages that a pull request adds or moves.
///
/// Nothing found means "no known holes" only when [`Self::is_complete`] holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageReport {
    pub findings: Vec<ScanFinding>,
    /// How many further packages with holes were left out of `findings`.
    pub more: usize,
    /// How many packages OSV was asked about.
    pub checked: usize,
    /// How many packages do not come from a public registry, so that their names stayed here.
    pub left_out: usize,
    /// How many entries of requirement files name no exact version.
    pub not_pinned: usize,
    /// How many packages have a version that nobody can compare.
    pub no_version: usize,
    pub not_checked: Vec<NotChecked>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotChecked {
    pub what: Unchecked,
    pub why: WhyNotChecked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unchecked {
    Everything,
    /// The path of a whole lock file.
    File(String),
    /// A number of packages.
    Packages(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum WhyNotChecked {
    #[error(transparent)]
    NoText(#[from] NoText),
    #[error("it is broken or has an unknown format")]
    Unreadable,
    #[error("there are too many lock files")]
    TooManyFiles,
    #[error("there are too many")]
    TooManyPackages,
    /// It did not answer in time, or not in a useful way.
    #[error("the OSV database did not answer")]
    NoAnswer,
    #[error("the scanner failed")]
    Failed,
}

impl PackageReport {
    /// Whether every package with a public name was compared with the database.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.not_checked.is_empty() && self.not_pinned == 0 && self.no_version == 0
    }

    /// Says in sentences what was not checked. Paths are in it as they are, so escape them.
    #[must_use]
    pub fn notes(&self) -> Vec<String> {
        let mut notes: Vec<String> = Vec::new();
        for NotChecked { what, why } in self.not_checked.iter().take(MAX_NAMED) {
            let what = match what {
                Unchecked::Everything => "The packages".to_owned(),
                Unchecked::File(path) => path.clone(),
                Unchecked::Packages(number) => count(*number, "package"),
            };
            notes.push(format!(
                "{what} could not be checked for known security holes: {why}."
            ));
        }
        let unnamed = self.not_checked.len().saturating_sub(MAX_NAMED);
        if unnamed > 0 {
            let files = count(unnamed, "more lock file");
            notes.push(format!(
                "{files} could not be checked for known security holes."
            ));
        }
        for (number, why) in [
            (
                self.left_out,
                "not checked, because the names of private packages stay on this server",
            ),
            (
                self.not_pinned,
                "not checked, because no exact version is written down",
            ),
            (
                self.no_version,
                "not checked, because the version is not a valid one",
            ),
        ] {
            if number > 0 {
                let verb = if number == 1 { "was" } else { "were" };
                notes.push(format!("{} {verb} {why}.", count(number, "package")));
            }
        }
        if self.more > 0 {
            let number = count(self.more, "more package");
            notes.push(format!("Known security holes are also in {number}."));
        }
        notes
    }

    /// For a check that ended without a result.
    pub(crate) fn failed() -> Self {
        Self {
            not_checked: vec![NotChecked {
                what: Unchecked::Everything,
                why: WhyNotChecked::Failed,
            }],
            ..Self::default()
        }
    }

    pub(super) fn skip_file(&mut self, path: &str, why: WhyNotChecked) {
        self.not_checked.push(NotChecked {
            what: Unchecked::File(path.to_owned()),
            why,
        });
    }

    pub(super) fn skip_packages(&mut self, number: usize, why: WhyNotChecked) {
        if number > 0 {
            self.not_checked.push(NotChecked {
                what: Unchecked::Packages(number),
                why,
            });
        }
    }

    pub(super) fn add_findings(
        &mut self,
        added: HashMap<PackageId, Vec<Place>>,
        answers: &Answers,
    ) {
        let mut no_answer = 0;
        let mut found = Vec::new();
        for (package, places) in added {
            match answers.new_holes(&package, places) {
                Some(holes) if holes.advisories.is_empty() => {}
                Some(holes) => found.push((package, holes)),
                None => no_answer += 1,
            }
        }
        self.checked -= no_answer;
        self.skip_packages(no_answer, WhyNotChecked::NoAnswer);
        found.sort_by(|(a, a_holes), (b, b_holes)| {
            (b_holes.rank().cmp(&a_holes.rank())).then_with(|| a.cmp(b))
        });
        self.more = found.len().saturating_sub(MAX_FINDINGS);
        found.truncate(MAX_FINDINGS);
        let findings = found.iter().map(|(package, holes)| holes.finding(package));
        self.findings = findings.collect();
    }
}

/// The holes that a pull request brings in with one package.
struct NewHoles {
    /// One for each hole, the worst first.
    advisories: Vec<Hole>,
    /// Never empty.
    places: Vec<Place>,
}

/// One hole, which several databases can describe.
struct Hole {
    /// The description to show.
    main: Arc<Advisory>,
    all: Vec<Arc<Advisory>>,
    danger: Danger,
}

impl Answers {
    /// Leaves out what an earlier version of the package had too. `None` when something is unknown.
    fn new_holes(&self, package: &PackageId, places: Vec<Place>) -> Option<NewHoles> {
        let current = self.advisories_of(package)?;
        let mut new: Vec<Arc<Advisory>> = Vec::new();
        let mut affected = Vec::new();
        for place in places {
            let mut old = Vec::new();
            if !current.is_empty() {
                for version in &place.before {
                    old.extend(self.advisories_of(&PackageId {
                        version: version.clone(),
                        ..package.clone()
                    })?);
                }
            }
            let is_new =
                |advisory: &&Arc<Advisory>| !old.iter().any(|old| old.is_same_as(advisory));
            let mut brings_any = false;
            for advisory in current.iter().filter(is_new) {
                brings_any = true;
                if !new.iter().any(|known| known.id == advisory.id) {
                    new.push(Arc::clone(advisory));
                }
            }
            if brings_any {
                affected.push(place);
            }
        }
        // The finding speaks about the first place, so that is one where the package really runs.
        affected.sort_by_key(|place| place.usage.is_only_for_development == Some(true));
        Some(NewHoles {
            advisories: group(new),
            places: affected,
        })
    }

    fn advisories_of(&self, package: &PackageId) -> Option<Vec<Arc<Advisory>>> {
        let mentions = self.holes.get(package)?.iter();
        let advisories = mentions.map(|mention| self.advisories.get(&mention.id).cloned());
        let mut advisories = advisories.collect::<Option<Vec<_>>>()?;
        advisories.retain(|advisory| !advisory.is_withdrawn());
        Some(advisories)
    }
}

/// Puts the descriptions of the same hole together, the worst hole first.
fn group(advisories: Vec<Arc<Advisory>>) -> Vec<Hole> {
    let mut groups: Vec<Vec<Arc<Advisory>>> = Vec::new();
    for advisory in advisories {
        // One can join groups that had nothing in common before.
        let (mut same, other): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|group| group.iter().any(|known| known.is_same_as(&advisory)));
        groups = other;
        same.push(vec![advisory]);
        groups.push(same.into_iter().flatten().collect());
    }
    let mut holes: Vec<Hole> = groups.into_iter().filter_map(Hole::new).collect();
    holes.sort_by(|a, b| (b.rank().cmp(&a.rank())).then_with(|| a.main.id.cmp(&b.main.id)));
    holes
}

impl Hole {
    fn new(all: Vec<Arc<Advisory>>) -> Option<Self> {
        // The database of GitHub is reviewed by people and names the severity in words.
        let main = all.iter().min_by_key(|advisory| {
            let is_reviewed = advisory.id.starts_with("GHSA-");
            (!advisory.is_malware, !is_reviewed, advisory.id.clone())
        })?;
        Some(Self {
            main: Arc::clone(main),
            danger: all.iter().map(|advisory| advisory.danger).max()?,
            all,
        })
    }

    fn rank(&self) -> (bool, Danger) {
        (self.main.is_malware, self.danger)
    }

    fn describe(&self) -> String {
        let summary = plain(&self.main.summary, SUMMARY_CHARS);
        let id = &self.main.id;
        if summary.is_empty() {
            format!("{id} ({})", self.danger.word())
        } else {
            format!("{summary} ({id}, {})", self.danger.word())
        }
    }
}

impl NewHoles {
    fn rank(&self) -> Option<(bool, Danger)> {
        self.advisories.first().map(Hole::rank)
    }

    fn finding(&self, package: &PackageId) -> ScanFinding {
        let (is_malware, danger) = self.rank().unwrap_or((false, Danger::Unknown));
        let place = &self.places[0];
        let PackageId { name, version, .. } = package;
        let mut text = arrival(package, place);
        let title = if is_malware {
            text.push_str(&format!(
                " This version is known to be malware: {}. Remove it and do not install it. If it \
                 was installed on a computer or in a build, change every password and key that was \
                 there.",
                self.describe()
            ));
            format!("Malware: `{name}` {version}")
        } else {
            let number = self.advisories.len();
            text.push_str(&format!(
                " This version has {}: {}.",
                count(number, "known security hole"),
                self.describe()
            ));
            let holes = if number == 1 {
                "a known security hole"
            } else {
                "known security holes"
            };
            format!("`{name}` {version} has {holes}")
        };
        let all = self.advisories.iter().flat_map(|hole| &hole.all);
        match repaired_version(all.map(Arc::as_ref), package) {
            Some(repaired) => text.push_str(&format!(" Use version {repaired} or a later one.")),
            None if is_malware => {}
            None => text.push_str(
                " No version that repairs all of this is known. Check if the affected part is \
                 used, or take another package.",
            ),
        }
        if let Some(usage) = usage(place.usage, package.ecosystem) {
            text.push(' ');
            text.push_str(usage);
        }
        if self.places.len() > 1 {
            let others = count(self.places.len() - 1, "other lock file");
            text.push_str(&format!(" It is also in {others}."));
        }
        ScanFinding {
            kind: if is_malware {
                FindingKind::MaliciousPackage
            } else {
                FindingKind::VulnerablePackage
            },
            path: place.path.clone(),
            line: Some(place.line),
            severity: severity(is_malware, danger, place.usage),
            uncertain: false,
            title,
            explanation: text,
            advisories: self.links(),
            identity: format!("{} {name} {version}", package.ecosystem.osv_name()),
        }
    }

    fn describe(&self) -> String {
        let shown = self.advisories.iter().take(MAX_DESCRIBED);
        let mut parts: Vec<String> = shown.map(Hole::describe).collect();
        let more = self.advisories.len().saturating_sub(MAX_DESCRIBED);
        if more > 0 {
            parts.push(format!("{more} more"));
        }
        list(&parts)
    }

    fn links(&self) -> Vec<AdvisoryLink> {
        let ids = self.advisories.iter().map(|hole| &hole.main.id);
        let links = ids.take(MAX_LINKS).map(|id| AdvisoryLink {
            url: format!("https://osv.dev/vulnerability/{id}"),
            id: id.clone(),
        });
        links.collect()
    }
}

/// Tells what the pull request did, so that the author sees why this is about them.
fn arrival(package: &PackageId, place: &Place) -> String {
    let PackageId { name, version, .. } = package;
    match place.before.as_slice() {
        [] => format!("This pull request adds `{name}` {version}."),
        // Only versions that can be read are safe to show.
        [old] if super::Version::parse(package.ecosystem, old).is_some() => {
            format!("This pull request moves `{name}` from {old} to {version}.")
        }
        _ => format!("This pull request adds version {version} of `{name}`."),
    }
}

fn usage(usage: Usage, ecosystem: Ecosystem) -> Option<&'static str> {
    Some(match (usage.is_direct, usage.is_only_for_development) {
        (Some(true), Some(true)) => "The project asks for it directly, and only for development.",
        (Some(false), Some(true)) => "Another package brings it in, and only for development.",
        (None, Some(true)) => "It is only used for development.",
        (Some(true), _) => "The project asks for it directly.",
        (Some(false), _) if ecosystem == Ecosystem::Npm => {
            "Another package brings it in. If that one has no update, set the version with \
             \"overrides\" or \"resolutions\" in package.json."
        }
        (Some(false), _) => "Another package brings it in.",
        (None, _) => return None,
    })
}

/// What only runs on the computers of developers can wait a little, unless it is malware.
fn severity(is_malware: bool, danger: Danger, usage: Usage) -> Severity {
    let is_only_for_development = usage.is_only_for_development == Some(true);
    match danger {
        _ if is_malware => Severity::MustFix,
        Danger::Critical | Danger::High if !is_only_for_development => Severity::MustFix,
        Danger::Low => Severity::Suggestion,
        Danger::Moderate if is_only_for_development => Severity::Suggestion,
        _ => Severity::ShouldFix,
    }
}

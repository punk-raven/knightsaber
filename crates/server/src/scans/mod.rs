//! Runs the scanners beside the models of a review.
//!
//! What they find goes into the review by plain code, so no model can drop or change it. They never
//! fail a review: what went wrong is part of the [`Scans`] that are stored with it.

mod outcome;
mod place;
mod reading;
mod store;

use std::collections::HashSet;
use std::time::Instant;

use futures_util::future::OptionFuture;
use knightsaber_core::diff::FileDiff;
use knightsaber_github::{BranchFile, RepoClient};
use knightsaber_scan::{
    Changes, FindingKind, History, NotChecked, NotSearched, OWN_RULES_PATH, Osv, PackageReport,
    PrivateNames, ProgramReport, Programs, QuietSecret, Registries, ScanFinding, ScanOptions,
    SecretReport, Unchecked, Unseen, WhyUnseen, check_names, find_shortcuts, scan,
    with_added_lines,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::queue::Job;
use crate::record::StoredFinding;
use outcome::Took;
use reading::{Branch, RepoTexts};
use store::SecretSearches;

pub(crate) use outcome::{Scan, ScanState, Scans};
pub(crate) use place::Placed;

/// The most patterns for names of private packages, and the most characters in one of them.
const MAX_PRIVATE_NAMES: usize = 200;
const MAX_NAME_CHARS: usize = 200;
const MAX_OWN_RULES_BYTES: usize = 64 * 1024;

/// A check that asks no model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scanner {
    Secrets,
    Packages,
    Patterns,
    Setup,
    Shortcuts,
    Names,
}

impl Scanner {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Secrets => "Secret check",
            Self::Packages => "Package check",
            Self::Patterns => "Code pattern check",
            Self::Setup => "Setup file check",
            Self::Shortcuts => "Shortcut check",
            Self::Names => "Package name check",
        }
    }

    /// Says on a finding where it comes from.
    pub const fn source(self) -> &'static str {
        match self {
            Self::Secrets => "Found by the secret check, not by a model.",
            Self::Packages => "Found by the package check, not by a model.",
            Self::Patterns => "Found by the code pattern check, not by a model.",
            Self::Setup => "Found by the setup file check, not by a model.",
            Self::Shortcuts => "Found by the shortcut check, not by a model.",
            Self::Names => "Found by the package name check, not by a model.",
        }
    }
}

impl From<FindingKind> for Scanner {
    fn from(kind: FindingKind) -> Self {
        match kind {
            FindingKind::LeakedSecret => Self::Secrets,
            FindingKind::VulnerablePackage | FindingKind::MaliciousPackage => Self::Packages,
            FindingKind::CodePattern => Self::Patterns,
            FindingKind::InsecureSetup => Self::Setup,
            FindingKind::Shortcut => Self::Shortcuts,
            FindingKind::MissingPackage => Self::Names,
        }
    }
}

/// Which scanners run, for all repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    pub secrets: bool,
    /// Sends names and versions of packages to osv.dev.
    pub packages: bool,
    /// Patterns for packages whose names are never sent there.
    pub private_packages: Vec<String>,
    /// Runs Opengrep, if it is installed.
    pub patterns: bool,
    /// Runs Trivy, if it is installed.
    pub setup: bool,
    /// Looks for checks that were made to pass, and for unfinished code.
    pub shortcuts: bool,
    /// Asks npm, PyPI and crates.io whether new packages exist.
    pub names: bool,
}

impl Default for ScanSettings {
    /// Nothing leaves the server until the owner decides so.
    fn default() -> Self {
        let ScanOptions {
            secrets, packages, ..
        } = ScanOptions::default();
        Self {
            secrets,
            packages,
            private_packages: Vec::new(),
            patterns: false,
            setup: false,
            shortcuts: true,
            names: false,
        }
    }
}

/// Why a list of private packages cannot be saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum InvalidNames {
    #[error("\"{0}\" is not a valid pattern. Write a name such as @acme/* on each line.")]
    BadPattern(String),
    #[error(
        "Enter at most {MAX_PRIVATE_NAMES} names, each with at most {MAX_NAME_CHARS} characters."
    )]
    TooMany,
}

/// Reads one pattern from each line, or says which one is wrong.
pub(crate) fn read_private_packages(text: &str) -> Result<Vec<String>, InvalidNames> {
    let mut names: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if line.chars().count() > MAX_NAME_CHARS {
            return Err(InvalidNames::TooMany);
        }
        // Two names on one line would match nothing, and both would be sent.
        let is_one_name = !line.contains(|c: char| c.is_whitespace() || c.is_control() || c == ',');
        if !is_one_name || PrivateNames::new([line]).is_err() {
            return Err(InvalidNames::BadPattern(line.to_owned()));
        }
        if !names.iter().any(|name| name == line) {
            names.push(line.to_owned());
        }
    }
    if names.len() > MAX_PRIVATE_NAMES
        || PrivateNames::new(names.iter().map(String::as_str)).is_err()
    {
        return Err(InvalidNames::TooMany);
    }
    Ok(names)
}

/// The change that is scanned.
#[derive(Clone, Copy)]
pub(crate) struct Subject<'a> {
    pub job: &'a Job,
    pub repo: &'a RepoClient,
    /// Every changed file, also those that no model reads.
    pub files: &'a [FileDiff],
    /// GitHub lists only a part of them.
    pub is_cut_off: bool,
    /// When the attempt began.
    pub start: Instant,
}

/// What came out, before it is part of a review.
pub(crate) struct Scanned {
    pub scans: Scans,
    findings: Vec<ScanFinding>,
    /// Findings of the last review that nobody could check again.
    unknown: Vec<StoredFinding>,
    quiet: Vec<QuietSecret>,
}

pub(crate) struct Scanners {
    searches: SecretSearches,
    osv: Osv,
    registries: Registries,
    programs: Programs,
}

impl Scanners {
    pub fn new(pool: PgPool, osv: Osv, registries: Registries, programs: Programs) -> Self {
        Self {
            searches: SecretSearches::new(pool),
            osv,
            registries,
            programs,
        }
    }

    /// The scanners that need a program from elsewhere.
    pub fn programs(&self) -> &Programs {
        &self.programs
    }

    /// Runs the scanners that are switched on, and ends within a few minutes.
    ///
    /// `listed` are the scanner findings of the last review.
    pub async fn run(
        &self,
        subject: Subject<'_>,
        settings: &ScanSettings,
        listed: &[StoredFinding],
    ) -> Scanned {
        let mut scanned = Scanned {
            scans: Scans::off(subject.job.claim),
            findings: Vec::new(),
            unknown: Vec::new(),
            quiet: Vec::new(),
        };
        let uses_programs = settings.patterns || settings.setup;
        if !settings.secrets
            && !settings.packages
            && !uses_programs
            && !settings.shortcuts
            && !settings.names
        {
            return scanned;
        }
        let branch = Branch::read(subject).await;
        let texts = branch.texts();
        let start = subject.start;
        let secrets = settings
            .secrets
            .then(|| Took::of(start, self.secrets(subject, &branch, &texts)));
        let private = &settings.private_packages;
        let packages = settings
            .packages
            .then(|| Took::of(start, self.packages(subject, &texts, private)));
        let patterns = settings.patterns.then(|| {
            Took::of(start, async {
                (Scanner::Patterns, self.patterns(subject, &branch).await)
            })
        });
        let setup = settings.setup.then(|| {
            Took::of(start, async {
                let texts = branch.texts();
                let report = self.programs.check_setup(subject.files, &texts).await;
                (Scanner::Setup, report)
            })
        });
        let shortcuts = settings.shortcuts.then(|| {
            Took::of(start, async {
                (Scanner::Shortcuts, shortcuts(subject.files, &texts).await)
            })
        });
        let names = settings.names.then(|| {
            Took::of(start, async {
                (Scanner::Names, self.names(subject, &texts, private).await)
            })
        });
        let (secrets, packages, patterns, setup, shortcuts, names) = tokio::join!(
            OptionFuture::from(secrets),
            OptionFuture::from(packages),
            OptionFuture::from(patterns),
            OptionFuture::from(setup),
            OptionFuture::from(shortcuts),
            OptionFuture::from(names),
        );
        if let Some((found, took)) = secrets {
            let SecretsFound { report, kept } = found;
            scanned.scans.secrets = Scan::of_secrets(&report, kept.len(), subject.is_cut_off, took);
            scanned.findings.extend(report.findings);
            scanned.findings.extend(kept);
            scanned.quiet.extend(report.quiet);
        }
        if let Some((report, took)) = packages {
            let unknown = unknown_packages(&report, listed, subject);
            scanned.scans.packages = match &report {
                Ok(report) => Scan::of_packages(report, unknown.len(), subject.is_cut_off, took),
                Err(UnreadableNames) => Scan::with_unreadable_names(unknown.len(), took),
            };
            scanned.unknown = unknown;
            scanned
                .findings
                .extend(report.into_iter().flat_map(|report| report.findings));
        }
        for ((scanner, report), took) in patterns
            .into_iter()
            .chain(setup)
            .chain(shortcuts)
            .chain(names)
        {
            let unknown = unknown_to_program(scanner, &report, listed, subject);
            let cut_off = subject.is_cut_off;
            let scan = Scan::of_program(scanner, &report, unknown.len(), cut_off, took);
            match scanner {
                Scanner::Setup => scanned.scans.setup = scan,
                Scanner::Shortcuts => scanned.scans.shortcuts = scan,
                Scanner::Names => scanned.scans.names = scan,
                _ => scanned.scans.patterns = scan,
            }
            scanned.unknown.extend(unknown);
            scanned.findings.extend(report.findings);
            scanned.quiet.extend(report.quiet);
        }
        scanned
    }

    async fn patterns(&self, subject: Subject<'_>, branch: &Branch<'_>) -> ProgramReport {
        let Subject { job, repo, .. } = subject;
        let own = if self.programs.can_check_patterns() {
            let base = &job.base_ref;
            repo.branch_file(base, OWN_RULES_PATH, MAX_OWN_RULES_BYTES)
                .await
        } else {
            Ok(BranchFile::Missing)
        };
        let (own, is_unusable) = match own {
            Ok(BranchFile::Text(rules)) => (Some(rules), false),
            Ok(BranchFile::Missing) => (None, false),
            Ok(BranchFile::Unusable) => (None, true),
            Err(error) => {
                tracing::warn!(%error, "the rules of the repository could not be read");
                (None, true)
            }
        };
        let texts = branch.texts();
        let report = self
            .programs
            .check_patterns(subject.files, &texts, own.as_deref());
        let mut report = report.await;
        if is_unusable {
            report.not_checked.push(Unseen::OwnRules);
        }
        report
    }

    async fn secrets(
        &self,
        subject: Subject<'_>,
        branch: &Branch<'_>,
        texts: &RepoTexts<'_>,
    ) -> SecretsFound {
        let Subject { job, files, .. } = subject;
        let known = self.searches.load(job).await;
        let known = known.inspect_err(|error| {
            tracing::warn!(%error, "could not load which commits were searched");
        });
        let is_remembered = known.is_ok();
        // Without it, all commits are searched again.
        let mut searched = known.unwrap_or_default();
        let (history, read) = branch.history(&searched).await;
        let changes = Changes {
            files: files.to_vec(),
            is_cut_off: subject.is_cut_off,
            history,
        };
        let options = ScanOptions {
            secrets: true,
            packages: false,
            private: PrivateNames::default(),
        };
        let report = scan(changes, texts, &options, &self.osv).await.secrets;
        let mut report = report.unwrap_or_default();
        let has_failed = report.not_searched.contains(&NotSearched::Everything);
        let kept = searched.kept(&report, |path| {
            has_failed || !files.iter().any(|file| file.path == path) && subject.is_cut_off
        });
        if !is_remembered {
            // Secrets of replaced commits are unknown now. Storing would forget them for good.
            if !report.not_searched.contains(&NotSearched::History) {
                report.not_searched.push(NotSearched::History);
            }
        } else if !has_failed {
            searched.add(&report, read, branch.commits(), branch.is_single());
            if let Err(error) = self.searches.save(job, &searched).await {
                // The next review searches these commits again.
                tracing::warn!(%error, "could not store which commits were searched");
            }
        }
        searched.add_gaps_to(&mut report);
        SecretsFound { report, kept }
    }

    async fn names(
        &self,
        subject: Subject<'_>,
        texts: &RepoTexts<'_>,
        private: &[String],
    ) -> ProgramReport {
        match PrivateNames::new(private.iter().map(String::as_str)) {
            Ok(private) => check_names(subject.files, texts, &private, &self.registries).await,
            Err(error) => {
                tracing::error!(%error, "the saved names of private packages cannot be read");
                ProgramReport {
                    not_checked: vec![Unseen::Everything(WhyUnseen::Failed)],
                    ..ProgramReport::default()
                }
            }
        }
    }

    async fn packages(
        &self,
        subject: Subject<'_>,
        texts: &RepoTexts<'_>,
        private: &[String],
    ) -> Result<PackageReport, UnreadableNames> {
        let private = PrivateNames::new(private.iter().map(String::as_str)).map_err(|error| {
            tracing::error!(%error, "the saved names of private packages cannot be read");
            UnreadableNames
        })?;
        let changes = Changes {
            files: subject.files.to_vec(),
            is_cut_off: subject.is_cut_off,
            history: History::Unknown,
        };
        let options = ScanOptions {
            secrets: false,
            packages: true,
            private,
        };
        let report = scan(changes, texts, &options, &self.osv).await.packages;
        Ok(report.unwrap_or_default())
    }
}

/// Nothing may be sent without knowing what is private.
struct UnreadableNames;

struct SecretsFound {
    report: SecretReport,
    /// Secrets that only older commits have.
    kept: Vec<ScanFinding>,
}

/// Lists the findings about packages that were not looked at again, so that no answer does not read
/// like a repair.
fn unknown_packages(
    report: &Result<PackageReport, UnreadableNames>,
    listed: &[StoredFinding],
    subject: Subject<'_>,
) -> Vec<StoredFinding> {
    let is_unknown = |path: &str| {
        let Ok(report) = report else { return true };
        let mut missing = report.not_checked.iter();
        // It can be among those that the report had no room for.
        report.more > 0
            || missing.any(|NotChecked { what, .. }| match what {
                Unchecked::Everything | Unchecked::Packages(_) => true,
                Unchecked::File(file) => file == path,
            })
    };
    let is_always_unknown = report.is_err();
    let found = report.iter().flat_map(|report| &report.findings);
    let earlier = Earlier {
        scanner: Scanner::Packages,
        listed,
        subject,
    };
    earlier.unknown(found, is_always_unknown, is_unknown)
}

/// The same for the findings of a program.
/// Reads the lines that GitHub left out first, because a long file can hide the most.
async fn shortcuts(files: &[FileDiff], texts: &RepoTexts<'_>) -> ProgramReport {
    let mut whole = Vec::with_capacity(files.len());
    for file in files {
        whole.push(with_added_lines(file, texts).await);
    }
    find_shortcuts(&whole)
}

fn unknown_to_program(
    scanner: Scanner,
    report: &ProgramReport,
    listed: &[StoredFinding],
    subject: Subject<'_>,
) -> Vec<StoredFinding> {
    let has_failed = report.failure().is_some();
    let is_unknown = |path: &str| {
        let mut missing = report.not_checked.iter();
        report.more > 0
            || missing.any(|unseen| matches!(unseen, Unseen::File(file) if file == path))
    };
    // An excused one is not open any more.
    let excused = report.quiet.iter().map(|quiet| &quiet.finding);
    let found = report.findings.iter().chain(excused);
    let earlier = Earlier {
        scanner,
        listed,
        subject,
    };
    earlier.unknown(found, has_failed, is_unknown)
}

/// What a scanner found in the last review.
struct Earlier<'a> {
    scanner: Scanner,
    listed: &'a [StoredFinding],
    subject: Subject<'a>,
}

impl Earlier<'_> {
    /// Leaves out what was `found` again, and what is gone together with its file. `is_unknown`
    /// tells for a changed file whether it was not looked at.
    fn unknown<'f>(
        &self,
        found: impl Iterator<Item = &'f ScanFinding>,
        is_all_unknown: bool,
        is_unknown: impl Fn(&str) -> bool,
    ) -> Vec<StoredFinding> {
        let files = self.subject.files.iter();
        let changed: HashSet<&str> = files.map(|file| file.path.as_str()).collect();
        let found: HashSet<_> = found.map(place::fingerprint).collect();
        let own = self.listed.iter();
        let own = own.filter(|finding| finding.scanner == Some(self.scanner));
        own.filter(|finding| !found.contains(&finding.fingerprint))
            .filter(|finding| {
                let path = finding.path.as_str();
                is_all_unknown
                    || if changed.contains(path) {
                        is_unknown(path)
                    } else {
                        self.subject.is_cut_off
                    }
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lists_that_keep_every_name_here_are_accepted() {
        let read = read_private_packages(" @acme/* \r\n\r\ngithub.com/acme\n@acme/*\n");
        assert_eq!(read.unwrap(), ["@acme/*", "github.com/acme"]);
        assert!(read_private_packages("").unwrap().is_empty());
        for bad in ["[", "a, b", "a b", "{x"] {
            let error = read_private_packages(&format!("ok\n{bad}")).unwrap_err();
            assert_eq!(error, InvalidNames::BadPattern(bad.to_owned()));
            assert!(error.to_string().contains(bad));
        }
        let many: Vec<String> = (0..=MAX_PRIVATE_NAMES).map(|n| format!("p{n}")).collect();
        for text in [many.join("\n"), "x".repeat(MAX_NAME_CHARS + 1)] {
            assert_eq!(read_private_packages(&text), Err(InvalidNames::TooMany));
        }
    }

    #[test]
    fn settings_from_before_or_after_this_version_still_load() {
        let read = |text: &str| serde_json::from_str::<ScanSettings>(text).unwrap();
        assert_eq!(read("{}"), ScanSettings::default());
        assert!(read(r#"{"packages": true, "new": 1}"#).packages);
        let default = ScanSettings::default();
        assert!(default.secrets && !default.packages);
        assert!(!default.patterns && !default.setup);
    }
}

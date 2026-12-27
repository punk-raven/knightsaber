//! Runs the scanners for secrets and packages beside the models of a review.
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
use knightsaber_github::RepoClient;
use knightsaber_scan::{
    Changes, FindingKind, History, NotChecked, NotSearched, Osv, PackageReport, PrivateNames,
    QuietSecret, ScanFinding, ScanOptions, SecretReport, Unchecked, scan,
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

/// A check that asks no model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scanner {
    Secrets,
    Packages,
}

impl Scanner {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Secrets => "Secret check",
            Self::Packages => "Package check",
        }
    }

    /// Says on a finding where it comes from.
    pub const fn source(self) -> &'static str {
        match self {
            Self::Secrets => "Found by the secret check, not by a model.",
            Self::Packages => "Found by the package check, not by a model.",
        }
    }
}

impl From<FindingKind> for Scanner {
    fn from(kind: FindingKind) -> Self {
        match kind {
            FindingKind::LeakedSecret => Self::Secrets,
            FindingKind::VulnerablePackage | FindingKind::MaliciousPackage => Self::Packages,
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
}

impl Scanners {
    pub fn new(pool: PgPool, osv: Osv) -> Self {
        Self {
            searches: SecretSearches::new(pool),
            osv,
        }
    }

    /// Looks for secrets and packages with known holes, and ends within a few minutes.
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
        if !settings.secrets && !settings.packages {
            return scanned;
        }
        let branch = Branch::read(subject).await;
        let texts = branch.texts();
        let secrets = settings.secrets.then_some(async {
            let took = Took::start(subject.start);
            let found = self.secrets(subject, &branch, &texts).await;
            (found, took.end())
        });
        let packages = settings.packages.then_some(async {
            let took = Took::start(subject.start);
            let report = self
                .packages(subject, &texts, &settings.private_packages)
                .await;
            (report, took.end())
        });
        let (secrets, packages) =
            tokio::join!(OptionFuture::from(secrets), OptionFuture::from(packages));
        if let Some((found, took)) = secrets {
            let SecretsFound { report, kept } = found;
            scanned.scans.secrets = Scan::of_secrets(&report, kept.len(), subject.is_cut_off, took);
            scanned.findings.extend(report.findings);
            scanned.findings.extend(kept);
            scanned.quiet = report.quiet;
        }
        if let Some((report, took)) = packages {
            let unknown = still_unknown(&report, listed, subject);
            scanned.scans.packages = match &report {
                Ok(report) => Scan::of_packages(report, unknown.len(), subject.is_cut_off, took),
                Err(UnreadableNames) => Scan::with_unreadable_names(unknown.len(), took),
            };
            scanned.unknown = unknown;
            scanned
                .findings
                .extend(report.into_iter().flat_map(|report| report.findings));
        }
        scanned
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
fn still_unknown(
    report: &Result<PackageReport, UnreadableNames>,
    listed: &[StoredFinding],
    subject: Subject<'_>,
) -> Vec<StoredFinding> {
    let changed: HashSet<&str> = subject
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let is_unknown = |path: &str| {
        let Ok(report) = report else { return true };
        if !changed.contains(path) {
            return subject.is_cut_off;
        }
        let mut missing = report.not_checked.iter();
        missing.any(|NotChecked { what, .. }| match what {
            Unchecked::Everything | Unchecked::Packages(_) => true,
            Unchecked::File(file) => file == path,
        })
    };
    let found: HashSet<_> = report
        .iter()
        .flat_map(|report| &report.findings)
        .map(place::fingerprint)
        .collect();
    let packages = listed
        .iter()
        .filter(|finding| finding.scanner == Some(Scanner::Packages));
    packages
        .filter(|finding| !found.contains(&finding.fingerprint) && is_unknown(&finding.path))
        .cloned()
        .collect()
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
    }
}

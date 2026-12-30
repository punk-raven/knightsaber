//! Runs the scanners that are switched on and says what they did not look at.

use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use knightsaber_core::diff::FileDiff;

use crate::finding::ScanFinding;
use crate::packages::{Osv, PackageReport, PrivateNames, check_packages};
use crate::programs::ProgramReport;
use crate::secrets::{SecretReport, search_secrets};
use crate::texts::FileTexts;

/// What the owner of the server chose.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub secrets: bool,
    /// Sends names of packages to the public database OSV.
    pub packages: bool,
    /// Packages that are never sent there.
    pub private: PrivateNames,
}

impl Default for ScanOptions {
    /// Only what keeps everything on this server is on.
    fn default() -> Self {
        Self {
            secrets: true,
            packages: false,
            private: PrivateNames::default(),
        }
    }
}

/// What a pull request changes.
#[derive(Debug, Clone)]
pub struct Changes {
    /// Every changed file, before any filter. Reviews leave out lock files and settings, which are
    /// what the scanners need most.
    pub files: Vec<FileDiff>,
    /// There are more changed files than `files` has.
    pub is_cut_off: bool,
    pub history: History,
}

/// The single commits of a pull request, which show secrets that a later commit removed.
#[derive(Debug, Clone)]
pub enum History {
    Unknown,
    Known {
        /// One entry for each file in each commit.
        files: Vec<FileDiff>,
        /// How many commits are missing in `files`, in part or as a whole.
        not_read: usize,
        /// How many commits merge another branch, and were not read for that reason.
        merges: usize,
    },
}

/// What the scanners found, and what they did not look at. A scanner that is off has no report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub secrets: Option<SecretReport>,
    pub packages: Option<PackageReport>,
    pub patterns: Option<ProgramReport>,
    pub setup: Option<ProgramReport>,
    pub shortcuts: Option<ProgramReport>,
    pub names: Option<ProgramReport>,
    /// Some changed files were not listed, so no scanner saw them.
    pub is_cut_off: bool,
}

impl ScanReport {
    /// All findings that should be shown, secrets first.
    pub fn findings(&self) -> impl Iterator<Item = &ScanFinding> {
        let secrets = self.secrets.iter().flat_map(|report| &report.findings);
        let packages = self.packages.iter().flat_map(|report| &report.findings);
        let programs = self.programs().flat_map(|(_, report)| &report.findings);
        secrets.chain(packages).chain(programs)
    }

    /// What each program looked for, and its report.
    fn programs(&self) -> impl Iterator<Item = (&'static str, &ProgramReport)> {
        let patterns = self.patterns.iter().map(|report| ("code patterns", report));
        let setup = self.setup.iter().map(|report| ("setup problems", report));
        let shortcuts = self.shortcuts.iter().map(|report| ("shortcuts", report));
        let names = self.names.iter().map(|report| ("missing packages", report));
        patterns.chain(setup).chain(shortcuts).chain(names)
    }

    /// Whether the scanners that are on saw everything. Only then does no finding mean that there
    /// is nothing to find.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.is_cut_off
            && self.secrets.as_ref().is_none_or(SecretReport::is_complete)
            && (self.packages.as_ref()).is_none_or(PackageReport::is_complete)
            && self.programs().all(|(_, report)| report.is_complete())
    }

    /// Says in sentences what was not looked at. Paths are in it as they are, so escape them.
    #[must_use]
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        let is_any_on =
            self.secrets.is_some() || self.packages.is_some() || self.programs().next().is_some();
        if self.is_cut_off && is_any_on {
            notes.push(
                "There are more changed files than GitHub lists. The others were not scanned."
                    .to_owned(),
            );
        }
        notes.extend(self.secrets.iter().flat_map(SecretReport::notes));
        notes.extend(self.packages.iter().flat_map(PackageReport::notes));
        notes.extend(
            self.programs()
                .flat_map(|(what, report)| report.notes(what)),
        );
        notes
    }
}

/// Looks for secrets and for packages with known holes, as far as `options` allow.
///
/// It never fails and ends within two minutes, whatever `texts` and `osv` do. What went wrong is in
/// the report. Nothing is sent to `osv` while the check of packages is off.
pub async fn scan(
    changes: Changes,
    texts: &impl FileTexts,
    options: &ScanOptions,
    osv: &Osv,
) -> ScanReport {
    let Changes {
        files,
        is_cut_off,
        history,
    } = changes;
    let secrets = async {
        if !options.secrets {
            return None;
        }
        let report = caught("secrets", search_secrets(&files, history, texts)).await;
        Some(report.unwrap_or_else(SecretReport::failed))
    };
    let packages = async {
        if !options.packages {
            return None;
        }
        let check = check_packages(&files, texts, &options.private, osv);
        let report = caught("packages", check).await;
        Some(report.unwrap_or_else(PackageReport::failed))
    };
    let (secrets, packages) = tokio::join!(secrets, packages);
    ScanReport {
        secrets,
        packages,
        is_cut_off,
        ..ScanReport::default()
    }
}

/// Keeps a bug in one scanner away from the review and from the other scanner.
async fn caught<T>(scanner: &'static str, work: impl Future<Output = T>) -> Option<T> {
    // The scanners share nothing but the cache of OSV, which stays usable after a panic.
    let result = AssertUnwindSafe(work).catch_unwind().await;
    // What the panic says is left out, because it can quote the text that was read.
    result
        .inspect_err(|_| tracing::error!(scanner, "a scanner failed"))
        .ok()
}

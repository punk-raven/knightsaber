//! What is told and stored about a run of the scanners, apart from the findings.

use std::fmt;
use std::time::{Duration, Instant};

use knightsaber_scan::{
    NotSearched, PackageReport, ProgramReport, ScanReport, SecretReport, Unchecked, WhyUnseen,
};
use serde::{Deserialize, Serialize};

use super::Scanner;

/// How a scanner ended. Each of them must look different to a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScanState {
    #[default]
    Off,
    /// It has looked at everything.
    Complete,
    /// The notes say what it has not looked at.
    Partial,
    Failed,
    /// It is on, but its program is not on this server.
    NotInstalled,
}

/// One scanner in one attempt of a review.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scan {
    pub state: ScanState,
    /// All open findings, also those of earlier reviews.
    pub found: usize,
    /// Sentences about what was not looked at. Paths are in them as they are, so escape them.
    pub notes: Vec<String>,
    #[serde(flatten)]
    pub took: Took,
}

/// When a scanner worked, in milliseconds since the attempt began.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Took {
    pub offset_ms: i64,
    pub duration_ms: i64,
}

impl Took {
    /// Does a piece of work of an attempt and measures it.
    pub(super) async fn of<T>(attempt: Instant, work: impl Future<Output = T>) -> (T, Self) {
        let millis = |time: Duration| i64::try_from(time.as_millis()).unwrap_or(i64::MAX);
        let start = Instant::now();
        let result = work.await;
        let took = Self {
            offset_ms: millis(start - attempt),
            duration_ms: millis(start.elapsed()),
        };
        (result, took)
    }
}

/// All scanners in one attempt of a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scans {
    /// Names the attempt.
    pub claim: i32,
    pub secrets: Scan,
    pub packages: Scan,
    pub patterns: Scan,
    pub setup: Scan,
    /// Missing in reviews from before there was this check.
    #[serde(default)]
    pub shortcuts: Scan,
    #[serde(default)]
    pub names: Scan,
}

impl Scans {
    pub(super) fn off(claim: i32) -> Self {
        Self {
            claim,
            secrets: Scan::default(),
            packages: Scan::default(),
            patterns: Scan::default(),
            setup: Scan::default(),
            shortcuts: Scan::default(),
            names: Scan::default(),
        }
    }

    pub fn each(&self) -> [(Scanner, &Scan); 6] {
        [
            (Scanner::Secrets, &self.secrets),
            (Scanner::Packages, &self.packages),
            (Scanner::Patterns, &self.patterns),
            (Scanner::Setup, &self.setup),
            (Scanner::Shortcuts, &self.shortcuts),
            (Scanner::Names, &self.names),
        ]
    }

    /// Everything that was not looked at, each sentence once.
    pub fn notes(&self) -> Vec<&str> {
        let mut notes: Vec<&str> = Vec::new();
        for note in self.each().into_iter().flat_map(|(_, scan)| &scan.notes) {
            if !notes.contains(&note.as_str()) {
                notes.push(note);
            }
        }
        notes
    }
}

/// One line, like `Secret check: nothing found. Package check: off.` The other checks are only in it
/// when they are on.
impl fmt::Display for Scans {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let is_told = |(scanner, scan): &(Scanner, &Scan)| {
            matches!(scanner, Scanner::Secrets | Scanner::Packages) || scan.state != ScanState::Off
        };
        for (index, (scanner, scan)) in self.each().into_iter().filter(is_told).enumerate() {
            let space = if index == 0 { "" } else { " " };
            let result = scan.result().to_lowercase();
            write!(formatter, "{space}{}: {result}.", scanner.name())?;
        }
        Ok(())
    }
}

impl Scan {
    pub(super) fn of_secrets(
        report: &SecretReport,
        kept: usize,
        is_cut_off: bool,
        took: Took,
    ) -> Self {
        let has_failed = report.not_searched.contains(&NotSearched::Everything);
        let found = count(report.findings.len(), report.more, kept);
        let report = ScanReport {
            secrets: Some(report.clone()),
            is_cut_off,
            ..ScanReport::default()
        };
        Self::of(&report, has_failed, found, took)
    }

    pub(super) fn of_packages(
        report: &PackageReport,
        unknown: usize,
        is_cut_off: bool,
        took: Took,
    ) -> Self {
        let mut missing = report.not_checked.iter();
        let has_failed = missing.any(|missing| missing.what == Unchecked::Everything);
        let found = count(report.findings.len(), report.more, unknown);
        let report = ScanReport {
            packages: Some(report.clone()),
            is_cut_off,
            ..ScanReport::default()
        };
        Self::of(&report, has_failed, found, took)
    }

    pub(super) fn of_program(
        scanner: Scanner,
        report: &ProgramReport,
        unknown: usize,
        is_cut_off: bool,
        took: Took,
    ) -> Self {
        let failure = report.failure();
        let found = count(report.findings.len(), report.more, unknown);
        let mut whole = ScanReport {
            is_cut_off,
            ..ScanReport::default()
        };
        match scanner {
            Scanner::Setup => whole.setup = Some(report.clone()),
            Scanner::Shortcuts => whole.shortcuts = Some(report.clone()),
            Scanner::Names => whole.names = Some(report.clone()),
            _ => whole.patterns = Some(report.clone()),
        }
        let mut scan = Self::of(&whole, failure.is_some(), found, took);
        if failure == Some(WhyUnseen::NotInstalled) {
            scan.state = ScanState::NotInstalled;
        }
        scan
    }

    fn of(report: &ScanReport, has_failed: bool, found: usize, took: Took) -> Self {
        Self {
            state: match (has_failed, report.is_complete()) {
                (true, _) => ScanState::Failed,
                (false, true) => ScanState::Complete,
                (false, false) => ScanState::Partial,
            },
            found,
            notes: report.notes(),
            took,
        }
    }

    pub(super) fn with_unreadable_names(unknown: usize, took: Took) -> Self {
        Self {
            state: ScanState::Failed,
            found: unknown,
            notes: vec![
                "The packages were not checked, because the saved names of private packages \
                 cannot be read. Save them again in Settings."
                    .to_owned(),
            ],
            took,
        }
    }

    /// Says in a few words how it ended.
    pub fn result(&self) -> String {
        let found = self.found;
        match (self.state, found) {
            (ScanState::Off, _) => "Off".to_owned(),
            (ScanState::Complete, 0) => "Nothing found".to_owned(),
            (ScanState::Complete, _) => format!("{found} found"),
            (ScanState::Partial, 0) => "Not everything looked at".to_owned(),
            (ScanState::Partial, _) => format!("{found} found, not everything looked at"),
            (ScanState::Failed, 0) => "Failed".to_owned(),
            (ScanState::Failed, _) => format!("Failed, {found} known from before"),
            (ScanState::NotInstalled, 0) => "Not installed".to_owned(),
            (ScanState::NotInstalled, _) => format!("Not installed, {found} known from before"),
        }
    }
}

/// Counts what is there at least. The `more` that a full report does not name can be the same as what
/// is `known` from before.
fn count(listed: usize, more: usize, known: usize) -> usize {
    listed + more.max(known)
}

#[cfg(test)]
mod tests {
    use knightsaber_scan::{NotChecked, WhyNotChecked};

    use super::*;

    #[test]
    fn a_person_can_tell_apart_how_a_scanner_ended() {
        let took = Took::default();
        let secrets = |missing: &[NotSearched], kept, is_cut_off| {
            let report = SecretReport {
                not_searched: missing.to_vec(),
                ..SecretReport::default()
            };
            Scan::of_secrets(&report, kept, is_cut_off, took)
        };
        for (scan, expected) in [
            (Scan::default(), "Off"),
            (secrets(&[], 0, false), "Nothing found"),
            (secrets(&[], 2, false), "2 found"),
            (secrets(&[], 0, true), "Not everything looked at"),
            (
                secrets(&[NotSearched::History], 0, false),
                "Not everything looked at",
            ),
            (
                secrets(&[NotSearched::Commits(2)], 1, false),
                "1 found, not everything looked at",
            ),
            (secrets(&[NotSearched::Everything], 0, false), "Failed"),
            (
                secrets(&[NotSearched::Everything], 1, false),
                "Failed, 1 known from before",
            ),
            (Scan::with_unreadable_names(0, took), "Failed"),
        ] {
            assert_eq!(scan.result(), expected);
            let has_notes = matches!(scan.state, ScanState::Partial | ScanState::Failed);
            assert_eq!(!scan.notes.is_empty(), has_notes, "{expected}");
        }
        let full = SecretReport {
            more: 2,
            ..SecretReport::default()
        };
        // Of the 2 without room, 1 is known from before.
        assert_eq!(Scan::of_secrets(&full, 1, false, took).found, 2);
        let packages = |what, why| {
            let report = PackageReport {
                not_checked: vec![NotChecked { what, why }],
                ..PackageReport::default()
            };
            Scan::of_packages(&report, 0, false, took).state
        };
        let down = packages(Unchecked::Packages(3), WhyNotChecked::NoAnswer);
        let failed = packages(Unchecked::Everything, WhyNotChecked::Failed);
        assert_eq!((down, failed), (ScanState::Partial, ScanState::Failed));
    }

    #[test]
    fn what_both_scanners_missed_is_told_once() {
        let took = Took::default();
        let scans = Scans {
            secrets: Scan::of_secrets(&SecretReport::default(), 0, true, took),
            packages: Scan::of_packages(&PackageReport::default(), 0, true, took),
            ..Scans::off(1)
        };
        assert_eq!(scans.notes().len(), 1);
        assert_eq!(
            Scans::off(1).to_string(),
            "Secret check: off. Package check: off."
        );
        let stored = serde_json::to_value(&scans).unwrap();
        assert_eq!(serde_json::from_value::<Scans>(stored).unwrap(), scans);
    }
}

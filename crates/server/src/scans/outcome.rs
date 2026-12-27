//! What is told and stored about a run of the scanners, apart from the findings.

use std::fmt;
use std::time::{Duration, Instant};

use knightsaber_scan::{NotSearched, PackageReport, ScanReport, SecretReport, Unchecked};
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

pub(super) struct Running {
    attempt: Instant,
    start: Instant,
}

impl Took {
    pub(super) fn start(attempt: Instant) -> Running {
        Running {
            attempt,
            start: Instant::now(),
        }
    }
}

impl Running {
    pub fn end(self) -> Took {
        let millis = |time: Duration| i64::try_from(time.as_millis()).unwrap_or(i64::MAX);
        Took {
            offset_ms: millis(self.start - self.attempt),
            duration_ms: millis(self.start.elapsed()),
        }
    }
}

/// All scanners in one attempt of a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scans {
    /// Names the attempt.
    pub claim: i32,
    pub secrets: Scan,
    pub packages: Scan,
}

impl Scans {
    pub(super) fn off(claim: i32) -> Self {
        Self {
            claim,
            secrets: Scan::default(),
            packages: Scan::default(),
        }
    }

    pub fn each(&self) -> [(Scanner, &Scan); 2] {
        [
            (Scanner::Secrets, &self.secrets),
            (Scanner::Packages, &self.packages),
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

/// One line, like `Secret check: nothing found. Package check: off.`
impl fmt::Display for Scans {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [(first, secrets), (second, packages)] = self.each();
        let [secrets, packages] = [secrets, packages].map(|scan| scan.result().to_lowercase());
        write!(
            formatter,
            "{}: {secrets}. {}: {packages}.",
            first.name(),
            second.name()
        )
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
        let found = report.findings.len() + report.more + kept;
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
        let found = report.findings.len() + report.more + unknown;
        let report = ScanReport {
            packages: Some(report.clone()),
            is_cut_off,
            ..ScanReport::default()
        };
        Self::of(&report, has_failed, found, took)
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
        }
    }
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

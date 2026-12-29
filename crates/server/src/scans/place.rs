//! Gives each finding of the scanners its place in a review.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use knightsaber_core::diff::FileDiff;
use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_core::placement::place;
use knightsaber_engine::{
    DropCause, FindingCalls, Fingerprint, PlacedFinding, Review, ReviewOptions,
};
use knightsaber_scan::{FindingKind as Kind, QuietReason, QuietSecret, ScanFinding};

use super::{Scanned, Scanner};
use crate::record::{FindingKind, StoredDrop, StoredFinding};

/// What the scanners add to a review.
#[derive(Debug, Default)]
pub(crate) struct Placed {
    /// Everything that is open now: what was reported before, then the new findings.
    pub open: Vec<StoredFinding>,
    /// The new findings that are posted, in the order in which `open` has them.
    pub posted: Vec<PlacedFinding>,
    pub dropped: Vec<StoredDrop>,
    /// There is something that no earlier review has told.
    pub has_new: bool,
}

impl Placed {
    /// How many findings the limits of a review had no room for.
    pub fn over_limit(&self) -> usize {
        let causes = self.dropped.iter().map(|dropped| dropped.cause);
        causes
            .filter(|cause| *cause == Some(DropCause::OverLimit))
            .count()
    }

    /// Leaves out what the models say about a secret that the secret check reports on the same line.
    /// The finding of the check stays, and becomes as serious as that of the model.
    ///
    /// `findings` are those of the `review` and what earlier ones have told, which stays.
    pub fn take_repeats(&mut self, review: &mut Review, findings: &mut Vec<StoredFinding>) {
        // Problems that quote the same line share their fingerprint, so the title tells them apart.
        let mut repeats = HashSet::new();
        for finding in findings.iter().filter(|finding| !finding.carried) {
            let Some(secret) = self
                .open
                .iter_mut()
                .find(|open| is_same_secret(open, finding))
            else {
                continue;
            };
            secret.severity = secret.severity.max(finding.severity);
            secret.uncertain &= finding.uncertain;
            let posted = self.posted.iter_mut();
            for own in posted.filter(|own| own.fingerprint == secret.fingerprint) {
                own.finding.severity = secret.severity;
                own.uncertain = secret.uncertain;
            }
            self.dropped.push(StoredDrop {
                path: finding.path.clone(),
                start_line: finding.start_line,
                severity: Some(finding.severity),
                category: Some(finding.category),
                title: finding.title.clone(),
                reason: "The secret check reports the same secret.".to_owned(),
                cause: Some(DropCause::Repeat),
                ruling: None,
                impact: None,
                mark: None,
                calls: finding.calls,
                scanner: None,
            });
            repeats.insert((finding.fingerprint.clone(), finding.title.clone()));
        }
        let is_repeat = |fingerprint: &Fingerprint, title: &str| {
            repeats.contains(&(fingerprint.clone(), title.to_owned()))
        };
        findings.retain(|own| own.carried || !is_repeat(&own.fingerprint, &own.title));
        for own in [&mut review.findings, &mut review.minor] {
            own.retain(|placed| !is_repeat(&placed.fingerprint, &placed.finding.title));
        }
    }
}

/// A finding about more lines than these is about more than one secret.
const MAX_SECRET_LINES: u32 = 3;

/// Whether a model says of a line that a secret is written there, as the secret check does. Another
/// problem with the same line, such as a weak comparison, is told on its own.
fn is_same_secret(secret: &StoredFinding, finding: &StoredFinding) -> bool {
    const IS_WRITTEN: [&str; 9] = [
        "hardcoded",
        "hard-coded",
        "hard coded",
        "in the source",
        "in source",
        "in the code",
        "in code",
        "committed",
        "checked in",
    ];
    const SECRETS: [&str; 6] = [
        "secret",
        "credential",
        "password",
        "passphrase",
        "token",
        "key",
    ];
    let lines = finding.start_line..=finding.end_line;
    let title = finding.title.to_lowercase();
    let names = |words: &[&str]| words.iter().any(|word| title.contains(word));
    secret.scanner == Some(Scanner::Secrets)
        && finding.scanner.is_none()
        && secret.path == finding.path
        && lines.contains(&secret.start_line)
        && finding.end_line - finding.start_line < MAX_SECRET_LINES
        && matches!(
            finding.category,
            Category::Security | Category::AccessAndPrivacy
        )
        && names(&IS_WRITTEN)
        && names(&SECRETS)
}

pub(super) fn fingerprint(found: &ScanFinding) -> Fingerprint {
    Fingerprint::of(&Finding::from(found.clone()))
}

impl Scanned {
    /// Follows the same limits as the findings of the models, and counts apart from them, so that
    /// neither takes the room of the other. What must be fixed is never left out.
    ///
    /// `reported` are the scanner findings that earlier reviews have told.
    pub fn place(
        self,
        reported: &HashMap<Fingerprint, StoredFinding>,
        files: &[FileDiff],
    ) -> Placed {
        let ReviewOptions {
            max_findings,
            max_minor,
            ..
        } = ReviewOptions::default();
        let mut placed = Placed::default();
        let unknown = self.unknown.into_iter().map(|earlier| StoredFinding {
            carried: true,
            mark: None,
            ..earlier
        });
        placed.open.extend(unknown);
        let mut findings = self.findings;
        findings.sort_by_key(|found| Reverse(found.severity));
        let (mut posted, mut minor) = (Vec::new(), Vec::new());
        for found in findings {
            let fingerprint = fingerprint(&found);
            let is_small = found.severity == Severity::Suggestion;
            let earlier = reported
                .get(&fingerprint)
                // One from the folded list counts as new once it has become more serious.
                .filter(|earlier| {
                    earlier.kind != FindingKind::Minor || found.severity <= earlier.severity
                });
            if let Some(earlier) = earlier {
                let mut open = StoredFinding {
                    carried: true,
                    ..stored(found, fingerprint, earlier.kind)
                };
                // A model may have known more about it.
                if open.scanner == Some(Scanner::Secrets) {
                    open.severity = open.severity.max(earlier.severity);
                    open.uncertain &= earlier.uncertain;
                }
                placed.open.push(open);
            } else if found.severity == Severity::MustFix
                || (!is_small && posted.len() < max_findings)
            {
                placed.posted.push(to_post(&found, &fingerprint, files));
                posted.push(stored(found, fingerprint, FindingKind::Bug));
            } else if minor.len() < max_minor {
                minor.push(stored(found, fingerprint, FindingKind::Minor));
            } else {
                placed
                    .dropped
                    .push(dropped(found, Some(DropCause::OverLimit), ""));
            }
        }
        placed.has_new = !posted.is_empty() || !minor.is_empty();
        placed.open.extend(posted);
        placed.open.extend(minor);
        let excused = self.quiet.into_iter();
        placed
            .dropped
            .extend(excused.map(|QuietSecret { finding, why }| {
                let why = match why {
                    QuietReason::IgnoreComment => {
                        "A comment beside it asks scanners to ignore it. The author of the pull request can write one, so have a look."
                    }
                    QuietReason::Sample
                        if matches!(
                            finding.kind,
                            Kind::CodePattern | Kind::InsecureSetup
                        ) =>
                    {
                        "It is in a test or an example, where this mostly does no harm."
                    }
                    QuietReason::Sample => {
                        "It is in a test, an example or a document, where such values are mostly made up."
                    }
                };
                dropped(finding, None, why)
            }));
        placed
    }
}

fn stored(found: ScanFinding, fingerprint: Fingerprint, kind: FindingKind) -> StoredFinding {
    let scanner = Scanner::from(found.kind);
    let uncertain = found.uncertain;
    let advisories = found.advisories.clone();
    let finding = Finding::from(found);
    StoredFinding {
        fingerprint,
        kind,
        uncertain,
        path: finding.path,
        start_line: finding.start_line,
        end_line: finding.end_line,
        severity: finding.severity,
        category: finding.category,
        title: finding.title,
        explanation: finding.explanation,
        example: finding.example,
        rule: None,
        code: None,
        carried: false,
        mark: None,
        calls: FindingCalls::default(),
        prompt: None,
        label_reason: None,
        scanner: Some(scanner),
        advisories,
    }
}

fn to_post(found: &ScanFinding, fingerprint: &Fingerprint, files: &[FileDiff]) -> PlacedFinding {
    let finding = Finding::from(found.clone());
    PlacedFinding {
        uncertain: found.uncertain,
        placement: place(&finding, files),
        fingerprint: fingerprint.clone(),
        finding,
        prompt: None,
        label_reason: None,
        calls: FindingCalls::default(),
    }
}

/// Without a cause, the reason says it all.
fn dropped(found: ScanFinding, cause: Option<DropCause>, reason: &str) -> StoredDrop {
    let scanner = Scanner::from(found.kind);
    let finding = Finding::from(found);
    StoredDrop {
        path: finding.path,
        start_line: finding.start_line,
        severity: Some(finding.severity),
        category: Some(finding.category),
        title: finding.title,
        reason: reason.to_owned(),
        cause,
        ruling: None,
        impact: None,
        mark: None,
        calls: FindingCalls::default(),
        scanner: Some(scanner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scans::Scans;

    fn package(name: usize, severity: Severity) -> ScanFinding {
        ScanFinding {
            kind: Kind::VulnerablePackage,
            path: "Cargo.lock".into(),
            line: Some(1),
            severity,
            uncertain: false,
            title: format!("p{name} has a known security hole"),
            explanation: String::new(),
            advisories: Vec::new(),
            identity: format!("p{name}"),
        }
    }

    fn scanned(findings: Vec<ScanFinding>) -> Scanned {
        Scanned {
            scans: Scans::off(1),
            findings,
            unknown: Vec::new(),
            quiet: Vec::new(),
        }
    }

    #[test]
    fn what_must_be_fixed_is_never_left_out_and_the_rest_keeps_to_the_limits() {
        let urgent = (0..12).map(|name| package(name, Severity::MustFix));
        let placed = scanned(urgent.collect()).place(&HashMap::new(), &[]);
        assert_eq!((placed.posted.len(), placed.dropped.len()), (12, 0));

        let usual = (0..20).map(|name| package(name, Severity::ShouldFix));
        let placed = scanned(usual.collect()).place(&HashMap::new(), &[]);
        let minor = placed
            .open
            .iter()
            .filter(|open| open.kind == FindingKind::Minor);
        assert_eq!((placed.posted.len(), minor.count()), (5, 10));
        assert_eq!(placed.over_limit(), 5);
    }

    fn secret() -> ScanFinding {
        ScanFinding {
            kind: Kind::LeakedSecret,
            path: "export.go".into(),
            line: Some(13),
            uncertain: true,
            title: "This looks like a secret in the code: password or key".into(),
            identity: "key".into(),
            ..package(1, Severity::ShouldFix)
        }
    }

    /// What a model says about line 13.
    fn said(title: &str, category: Category, severity: Severity) -> (PlacedFinding, StoredFinding) {
        let finding = Finding {
            title: title.into(),
            category,
            severity,
            evidence: title.into(),
            ..Finding::from(secret())
        };
        let fingerprint = Fingerprint::of(&finding);
        let stored = StoredFinding {
            title: title.into(),
            category,
            severity,
            uncertain: false,
            scanner: None,
            ..stored(secret(), fingerprint.clone(), FindingKind::Bug)
        };
        let placed = PlacedFinding {
            uncertain: false,
            placement: place(&finding, &[]),
            fingerprint,
            finding,
            prompt: None,
            label_reason: None,
            calls: FindingCalls::default(),
        };
        (placed, stored)
    }

    #[test]
    fn a_secret_that_a_model_names_too_is_told_once_and_other_problems_stay() {
        let (security, tests) = (Category::Security, Category::Tests);
        let told = [
            said(
                "The export signing credential is hardcoded",
                security,
                Severity::MustFix,
            ),
            said(
                "The key is compared in a way that leaks time",
                security,
                Severity::ShouldFix,
            ),
            said(
                "No test covers the hardcoded key",
                tests,
                Severity::ShouldFix,
            ),
        ];
        let (placed_by_models, mut findings): (Vec<_>, Vec<_>) = told.into_iter().unzip();
        let mut review = Review {
            findings: placed_by_models,
            ..Review::default()
        };
        // One that an earlier review has told keeps its comment.
        let mut carried = findings[0].clone();
        carried.carried = true;
        findings.insert(0, carried);
        let mut placed = scanned(vec![secret()]).place(&HashMap::new(), &[]);
        placed.take_repeats(&mut review, &mut findings);

        let titles: Vec<&str> = findings.iter().map(|own| own.title.as_str()).collect();
        assert_eq!(titles.len(), 3, "{titles:?}");
        assert!(findings[0].carried && titles[1].contains("leaks time"));
        assert_eq!(review.findings.len(), 2);
        assert_eq!(placed.dropped.len(), 1);
        assert_eq!(placed.dropped[0].cause, Some(DropCause::Repeat));
        // The model was sure, and called it more serious.
        let own = &placed.open[0];
        assert_eq!((own.severity, own.uncertain), (Severity::MustFix, false));
        let posted = &placed.posted[0];
        assert_eq!(posted.finding.severity, Severity::MustFix);
        assert!(!posted.uncertain);

        // It stays that serious after the next push.
        let reported = HashMap::from([(own.fingerprint.clone(), own.clone())]);
        let next = scanned(vec![secret()]).place(&reported, &[]);
        assert_eq!(next.open[0].severity, Severity::MustFix);

        // Another line is another secret.
        let (_, mut far) = said("The key is hardcoded", security, Severity::ShouldFix);
        (far.start_line, far.end_line) = (14, 14);
        let mut far = vec![far];
        placed.take_repeats(&mut Review::default(), &mut far);
        assert_eq!(far.len(), 1);
    }

    #[test]
    fn a_finding_is_told_once_unless_it_becomes_serious() {
        let first = scanned(vec![package(1, Severity::Suggestion)]).place(&HashMap::new(), &[]);
        assert!(first.has_new && first.posted.is_empty());
        let reported: HashMap<_, _> = first
            .open
            .into_iter()
            .map(|open| (open.fingerprint.clone(), open))
            .collect();
        let same = scanned(vec![package(1, Severity::Suggestion)]).place(&reported, &[]);
        assert!(!same.has_new && same.open[0].carried);
        let worse = scanned(vec![package(1, Severity::MustFix)]).place(&reported, &[]);
        assert!(worse.has_new && worse.posted.len() == 1);
    }
}

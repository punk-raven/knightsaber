use std::collections::BTreeMap;
use std::fmt;

use anyhow::Result;
use knightsaber_core::finding::{Category, Finding};

use crate::manifest::{Bug, BugCategory, Confidence, Manifest};
use crate::results::{HitId, Outcome, RunDir, SavedReview, Verdict, Verdicts};

/// A finding near the expected lines is only a possible hit until a person confirms it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BugState {
    Confirmed,
    Possible,
    Missed,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub confirmed: usize,
    pub possible: usize,
    pub missed: usize,
}

impl Tally {
    fn add(&mut self, state: BugState) {
        match state {
            BugState::Confirmed => self.confirmed += 1,
            BugState::Possible => self.possible += 1,
            BugState::Missed => self.missed += 1,
        }
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "confirmed {}, possible {}, missed {} (n={})",
            self.confirmed,
            self.possible,
            self.missed,
            self.confirmed + self.possible + self.missed
        )
    }
}

/// A finding near an expected bug that nobody has judged yet.
#[derive(Debug, PartialEq, Eq)]
pub struct PossibleHit {
    pub id: HitId,
    pub bug: String,
    pub finding: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub cases: usize,
    pub failed: usize,
    pub bug_cases: usize,
    pub clean_cases: usize,
    pub bugs: Tally,
    /// Of those, the ones that cannot be seen without code outside the change.
    pub needs_outside: Tally,
    /// Missed bugs in files that did not fit into the review.
    pub missed_unseen: usize,
    pub by_confidence: BTreeMap<Confidence, Tally>,
    pub by_category: BTreeMap<BugCategory, Tally>,
    /// These count bugs only, of any type.
    pub findings_in_bug_cases: usize,
    pub findings_in_clean_cases: usize,
    pub clean_cases_with_findings: usize,
    /// Of those, the ones marked as not certain.
    pub uncertain: usize,
    /// Wrong comments, slow code, poor design and the like.
    pub remarks: usize,
    pub about_tests: usize,
    /// Findings in the collapsed list. A known bug there counts as missed.
    pub minor: usize,
    pub misplaced: usize,
    pub ungrounded: usize,
    pub over_limit: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub unpriced_calls: u32,
    pub seconds: f64,
    pub to_judge: Vec<PossibleHit>,
}

/// `near` is how many lines a finding may be away from the expected ones and still count as possible.
pub fn score(manifest: &Manifest, results: &RunDir, near: u32) -> Result<Report> {
    let verdicts = results.verdicts()?;
    let mut report = Report {
        cases: manifest.cases.len(),
        ..Report::default()
    };
    for case in &manifest.cases {
        match results.result(case)?.map(|result| result.outcome) {
            Some(Outcome::Reviewed(review)) => {
                report.add(&case.id, &case.bugs, &review, &verdicts, near);
            }
            Some(Outcome::Failed(_)) => report.failed += 1,
            None => {}
        }
    }
    Ok(report)
}

impl Report {
    fn add(
        &mut self,
        case: &str,
        bugs: &[Bug],
        review: &SavedReview,
        verdicts: &Verdicts,
        near: u32,
    ) {
        let mut bug_reports = 0;
        for saved in &review.findings {
            match saved.finding.category {
                category if category.is_bug() => {
                    bug_reports += 1;
                    self.uncertain += usize::from(saved.uncertain);
                }
                Category::Tests => self.about_tests += 1,
                _ => self.remarks += 1,
            }
        }
        if bugs.is_empty() {
            self.clean_cases += 1;
            self.findings_in_clean_cases += bug_reports;
            self.clean_cases_with_findings += usize::from(bug_reports > 0);
        } else {
            self.bug_cases += 1;
            self.findings_in_bug_cases += bug_reports;
        }
        for (number, bug) in (1..).zip(bugs) {
            let state = self.judge(case, number, bug, review, verdicts, near);
            self.bugs.add(state);
            if bug.outside.is_some() {
                self.needs_outside.add(state);
            }
            self.by_confidence
                .entry(bug.confidence)
                .or_default()
                .add(state);
            self.by_category.entry(bug.category).or_default().add(state);
            if state == BugState::Missed && review.files_left_out.contains(&bug.path) {
                self.missed_unseen += 1;
            }
        }
        self.misplaced += review.findings.iter().filter(|f| !f.inline).count();
        self.minor += review.minor.len();
        self.ungrounded += review.ungrounded;
        self.over_limit += review.over_limit;
        self.input_tokens += review.input_tokens;
        self.output_tokens += review.output_tokens;
        self.cost_usd += review.cost_usd;
        self.unpriced_calls += review.unpriced_calls;
        self.seconds += review.seconds;
    }

    fn judge(
        &mut self,
        case: &str,
        number: usize,
        bug: &Bug,
        review: &SavedReview,
        verdicts: &Verdicts,
        near: u32,
    ) -> BugState {
        let mut state = BugState::Missed;
        let mut to_judge = Vec::new();
        for (position, saved) in (1..).zip(&review.findings) {
            let id = HitId {
                case: case.to_owned(),
                bug: number,
                finding: position,
            };
            match verdicts.get(&id.to_string()) {
                Some(Verdict::Confirmed) => return BugState::Confirmed,
                Some(Verdict::Rejected) => {}
                None if is_near(&saved.finding, bug, near) => {
                    state = BugState::Possible;
                    to_judge.push(PossibleHit {
                        id,
                        bug: format!(
                            "{} {}",
                            place(&bug.path, bug.start_line, bug.end_line),
                            bug.description
                        ),
                        finding: format!(
                            "{} {}",
                            place(
                                &saved.finding.path,
                                saved.finding.start_line,
                                saved.finding.end_line
                            ),
                            saved.finding.title
                        ),
                    });
                }
                None => {}
            }
        }
        self.to_judge.append(&mut to_judge);
        state
    }

    fn scored(&self) -> usize {
        self.bug_cases + self.clean_cases
    }
}

fn is_near(finding: &Finding, bug: &Bug, near: u32) -> bool {
    finding.category != Category::Tests
        && finding.path == bug.path
        && finding.start_line <= bug.end_line.saturating_add(near)
        && finding.end_line.saturating_add(near) >= bug.start_line
}

fn place(path: &str, start_line: u32, end_line: u32) -> String {
    format!("{path}:{start_line}-{end_line}")
}

/// Counts are far below the range where `f64` loses whole numbers.
fn mean(total: f64, count: usize) -> f64 {
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let findings = self.findings_in_bug_cases + self.findings_in_clean_cases;
        let scored = self.scored();
        writeln!(
            f,
            "Cases: {scored} of {} scored ({} with known bugs, {} with no known bug), {} failed",
            self.cases, self.bug_cases, self.clean_cases, self.failed
        )?;
        writeln!(f, "\nKnown bugs: {}", self.bugs)?;
        writeln!(f, "  Need code outside the change: {}", self.needs_outside)?;
        writeln!(
            f,
            "  Missed in files that were left out: {}",
            self.missed_unseen
        )?;
        for (confidence, tally) in &self.by_confidence {
            writeln!(f, "  {confidence:?} confidence: {tally}")?;
        }
        for (category, tally) in &self.by_category {
            writeln!(f, "  {category:?}: {tally}")?;
        }
        writeln!(
            f,
            "\nBugs reported: {findings}, {:.1} per case (n={scored})",
            mean(findings as f64, scored)
        )?;
        writeln!(
            f,
            "  Cases with no known bug: {} findings, in {} of {} cases",
            self.findings_in_clean_cases, self.clean_cases_with_findings, self.clean_cases
        )?;
        writeln!(f, "  Marked as not certain: {}", self.uncertain)?;
        writeln!(
            f,
            "  Counted apart: {} remarks, {} about tests, {} in the list of minor findings",
            self.remarks, self.about_tests, self.minor
        )?;
        writeln!(
            f,
            "  Misplaced, outside the change: {} of {}",
            self.misplaced,
            findings + self.remarks + self.about_tests
        )?;
        writeln!(
            f,
            "  Dropped before reporting: {} without proof, {} over the limit",
            self.ungrounded, self.over_limit
        )?;
        writeln!(
            f,
            "\nCost: ${:.4} known, plus {} calls without a price",
            self.cost_usd, self.unpriced_calls
        )?;
        writeln!(
            f,
            "Tokens: {} in, {} out",
            self.input_tokens, self.output_tokens
        )?;
        writeln!(
            f,
            "Time: {:.0} s in total, {:.1} s per case",
            self.seconds,
            mean(self.seconds, scored)
        )?;
        if !self.to_judge.is_empty() {
            writeln!(f, "\nPossible hits to judge:")?;
        }
        for hit in &self.to_judge {
            writeln!(
                f,
                "  {}\n    expected: {}\n    reported: {}",
                hit.id, hit.bug, hit.finding
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Outside;
    use crate::results::SavedFinding;
    use knightsaber_core::finding::{Category, Severity};

    fn bug(path: &str) -> Bug {
        Bug {
            path: path.into(),
            start_line: 20,
            end_line: 22,
            description: "The till opens twice.".into(),
            fix: "abc".into(),
            category: BugCategory::State,
            confidence: Confidence::Medium,
            outside: None,
        }
    }

    fn finding(line: u32, inline: bool) -> SavedFinding {
        SavedFinding {
            finding: Finding {
                path: "till.py".into(),
                start_line: line,
                end_line: line,
                severity: Severity::MustFix,
                category: Category::FunctionalCorrectness,
                title: "Opens twice".into(),
                explanation: String::new(),
                example: String::new(),
                evidence: String::new(),
                replacement: None,
                rule: None,
            },
            inline,
            uncertain: false,
        }
    }

    fn report(bugs: &[Bug], review: &SavedReview, verdicts: &[(&str, Verdict)]) -> Report {
        let verdicts = verdicts
            .iter()
            .map(|(id, verdict)| ((*id).to_owned(), *verdict))
            .collect();
        let mut report = Report::default();
        report.add("till", bugs, review, &verdicts, 5);
        report
    }

    #[test]
    fn only_findings_near_the_bug_are_possible_hits() {
        for (line, possible) in [(14, 0), (15, 1), (21, 1), (27, 1), (28, 0)] {
            let review = SavedReview {
                findings: vec![finding(line, true)],
                ..SavedReview::default()
            };
            let report = report(&[bug("till.py")], &review, &[]);
            assert_eq!(report.bugs.possible, possible, "line {line}");
            assert_eq!(report.to_judge.len(), possible, "line {line}");
        }
    }

    #[test]
    fn bugs_that_need_code_outside_the_change_are_counted_apart() {
        let outside = Bug {
            outside: Some(Outside {
                path: "shop.py".into(),
                line: 4,
                why: "The caller is not shown.".into(),
                fix_url: "https://example.org/fix".into(),
            }),
            ..bug("shop.py")
        };
        let review = SavedReview {
            findings: vec![finding(21, true)],
            ..SavedReview::default()
        };
        let report = report(&[bug("till.py"), outside], &review, &[]);
        assert_eq!((report.bugs.possible, report.bugs.missed), (1, 1));
        let missed = Tally {
            missed: 1,
            ..Tally::default()
        };
        assert_eq!(report.needs_outside, missed);
    }

    #[test]
    fn a_verdict_overrides_the_distance() {
        let review = SavedReview {
            findings: vec![finding(21, true), finding(90, true)],
            ..SavedReview::default()
        };
        let bugs = [bug("till.py")];
        let rejected = report(&bugs, &review, &[("till/1/1", Verdict::Rejected)]);
        assert_eq!(rejected.bugs.missed, 1);
        let confirmed = report(&bugs, &review, &[("till/1/2", Verdict::Confirmed)]);
        assert_eq!(confirmed.bugs.confirmed, 1);
        assert!(confirmed.to_judge.is_empty());
    }

    #[test]
    fn remarks_and_missing_tests_are_counted_apart() {
        let of = |category| {
            let mut saved = finding(90, true);
            saved.finding.category = category;
            saved
        };
        let mut missing_test = of(Category::Tests);
        missing_test.finding.start_line = 21;
        let review = SavedReview {
            findings: vec![missing_test, of(Category::Architecture)],
            ..SavedReview::default()
        };
        let scored = report(&[bug("till.py")], &review, &[]);
        assert_eq!(scored.bugs.missed, 1);
        assert_eq!((scored.remarks, scored.about_tests), (1, 1));
        assert_eq!(scored.findings_in_bug_cases, 0);
        assert_eq!(report(&[], &review, &[]).clean_cases_with_findings, 0);
    }

    #[test]
    fn unseen_files_clean_cases_and_misplaced_findings_are_counted() {
        let review = SavedReview {
            findings: vec![finding(1, false), finding(2, true)],
            files_left_out: vec!["large.py".into()],
            ..SavedReview::default()
        };
        let unseen = report(&[bug("large.py")], &review, &[]);
        assert_eq!((unseen.bugs.missed, unseen.missed_unseen), (1, 1));
        assert_eq!((unseen.findings_in_bug_cases, unseen.misplaced), (2, 1));

        let clean = report(&[], &review, &[]);
        assert_eq!(clean.findings_in_clean_cases, 2);
        assert_eq!(clean.clean_cases_with_findings, 1);
    }
}

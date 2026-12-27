//! The review score, computed from the findings alone, so that equal findings always score the same.
//!
//! Every open finding adds points:
//!
//! | Finding | Points | When it is not certain |
//! |---|---|---|
//! | Must fix | 20 | 10 |
//! | Should fix | 4 | 2 |
//! | Suggestion, or anything in the minor list | 2 | 1 |
//!
//! Suggestions and minor findings add at most 4 points together, so they alone never make a change
//! look risky. The points decide the score:
//!
//! | Points | Score | Merge risk |
//! |---|---|---|
//! | 0 | 5 | Minimal |
//! | 1 to 7 | 4 | Low |
//! | 8 to 19 | 3 | Moderate |
//! | 20 to 39 | 2 | High |
//! | 40 and more | 1 | Critical |
//!
//! A review that did not cover everything scores 3 at most.

use std::fmt;

use knightsaber_core::finding::Severity;

use crate::record::{FindingKind, StoredFinding};

const MAX_OPTIONAL_POINTS: usize = 4;
const MAX_INCOMPLETE_SCORE: usize = 3;

/// What the findings of a pull request say about merging it.
#[derive(Debug, Default)]
pub(crate) struct Assessment {
    must_fix: usize,
    maybe_must_fix: usize,
    should_fix: usize,
    maybe_should_fix: usize,
    /// Suggestions and minor findings.
    optional: usize,
    optional_points: usize,
    is_complete: bool,
}

impl Assessment {
    pub fn new<'a>(
        findings: impl IntoIterator<Item = &'a StoredFinding>,
        is_complete: bool,
    ) -> Self {
        let mut assessment = Self {
            is_complete,
            ..Self::default()
        };
        for finding in findings {
            let severity = if finding.kind == FindingKind::Minor {
                Severity::Suggestion
            } else {
                finding.severity
            };
            let count = match (severity, finding.uncertain) {
                (Severity::MustFix, false) => &mut assessment.must_fix,
                (Severity::MustFix, true) => &mut assessment.maybe_must_fix,
                (Severity::ShouldFix, false) => &mut assessment.should_fix,
                (Severity::ShouldFix, true) => &mut assessment.maybe_should_fix,
                (Severity::Suggestion, uncertain) => {
                    assessment.optional_points += if uncertain { 1 } else { 2 };
                    &mut assessment.optional
                }
            };
            *count += 1;
        }
        assessment
    }

    /// From 1 to 5, where 5 is best.
    pub fn score(&self) -> usize {
        let points = self.must_fix * 20
            + self.maybe_must_fix * 10
            + self.should_fix * 4
            + self.maybe_should_fix * 2
            + self.optional_points.min(MAX_OPTIONAL_POINTS);
        let score = match points {
            0 => 5,
            1..8 => 4,
            8..20 => 3,
            20..40 => 2,
            _ => 1,
        };
        if self.is_complete {
            score
        } else {
            score.min(MAX_INCOMPLETE_SCORE)
        }
    }

    /// The risk of merging.
    pub fn risk(&self) -> &'static str {
        match self.score() {
            5 => "Minimal",
            4 => "Low",
            3 => "Moderate",
            2 => "High",
            _ => "Critical",
        }
    }
}

/// The verdict in words. It rests on the same counts as the score, so the two always agree.
impl fmt::Display for Assessment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = |count: usize, one: &str, many: &str| match count {
            1 => format!("1 {one}"),
            _ => format!("{count} {many}"),
        };
        let should_fix = self.should_fix + self.maybe_should_fix;
        if self.must_fix > 0 {
            let must_fix = count(self.must_fix, "finding", "findings");
            write!(formatter, "{must_fix} must be fixed before merging.")?;
            let others = self.maybe_must_fix + should_fix;
            if others > 0 {
                let others = count(others, "more is", "more are");
                write!(formatter, " {others} worth a look.")?;
            }
        } else if self.maybe_must_fix > 0 {
            let problems = count(
                self.maybe_must_fix,
                "possible serious problem",
                "possible serious problems",
            );
            write!(formatter, "{problems} should be checked before merging.")?;
            if should_fix > 0 {
                let others = count(should_fix, "more is", "more are");
                write!(formatter, " {others} worth a look.")?;
            }
        } else if should_fix > 0 {
            let findings = count(should_fix, "finding is", "findings are");
            let action = if self.should_fix > 0 {
                "fixing"
            } else {
                "checking"
            };
            write!(formatter, "{findings} worth {action} before merging.")?;
        } else {
            let place = if self.is_complete {
                ""
            } else {
                " in the part that was reviewed"
            };
            if self.optional > 0 {
                let remarks = count(self.optional, "optional remark is", "optional remarks are");
                write!(
                    formatter,
                    "Nothing{place} has to be fixed before merging. {remarks} listed below."
                )?;
            } else {
                write!(formatter, "No problems found{place}.")?;
            }
        }
        if !self.is_complete {
            write!(
                formatter,
                " The review is not complete, so the score cannot be higher than {MAX_INCOMPLETE_SCORE}."
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::test_util::stored;

    const MUST: (Severity, bool) = (Severity::MustFix, false);
    const MAYBE_MUST: (Severity, bool) = (Severity::MustFix, true);
    const SHOULD: (Severity, bool) = (Severity::ShouldFix, false);
    const MAYBE_SHOULD: (Severity, bool) = (Severity::ShouldFix, true);
    const SUGGESTION: (Severity, bool) = (Severity::Suggestion, false);
    const MAYBE_SUGGESTION: (Severity, bool) = (Severity::Suggestion, true);

    fn findings(of: &[(Severity, bool)]) -> Vec<StoredFinding> {
        let findings = of.iter().map(|(severity, uncertain)| StoredFinding {
            severity: *severity,
            uncertain: *uncertain,
            ..stored()
        });
        findings.collect()
    }

    fn score(of: &[(Severity, bool)]) -> usize {
        Assessment::new(&findings(of), true).score()
    }

    #[test]
    fn the_score_changes_exactly_at_its_boundaries() {
        assert_eq!(score(&[]), 5);
        // 1 and 7 points, then 8.
        assert_eq!(score(&[MAYBE_SUGGESTION]), 4);
        assert_eq!(score(&[SHOULD, SUGGESTION, MAYBE_SUGGESTION]), 4);
        assert_eq!(score(&[SHOULD, SHOULD]), 3);
        // 18 points, then 20.
        assert_eq!(score(&[SHOULD, SHOULD, SHOULD, SHOULD, MAYBE_SHOULD]), 3);
        assert_eq!(score(&[SHOULD; 5]), 2);
        assert_eq!(score(&[MAYBE_MUST]), 3);
        assert_eq!(score(&[MUST]), 2);
        // 38 points, then 40.
        assert_eq!(
            score(&[MUST, SHOULD, SHOULD, SHOULD, SHOULD, MAYBE_SHOULD]),
            2
        );
        assert_eq!(score(&[MUST, MUST]), 1);
    }

    #[test]
    fn suggestions_and_minor_findings_alone_never_look_risky() {
        assert_eq!(score(&[SUGGESTION; 50]), 4);
        let mut minor = findings(&[MUST; 50]);
        for finding in &mut minor {
            finding.kind = FindingKind::Minor;
        }
        let assessment = Assessment::new(&minor, true);
        assert_eq!(assessment.score(), 4);
        assert!(
            assessment
                .to_string()
                .starts_with("Nothing has to be fixed")
        );
    }

    #[test]
    fn an_incomplete_review_never_scores_high() {
        for (of, expected) in [(&[][..], 3), (&[SUGGESTION], 3), (&[MUST], 2)] {
            let assessment = Assessment::new(&findings(of), false);
            assert_eq!(assessment.score(), expected);
            assert!(assessment.to_string().contains("not complete"));
        }
        let nothing = Assessment::new(&[], false).to_string();
        assert!(nothing.starts_with("No problems found in the part that was reviewed."));
    }

    #[test]
    fn the_verdict_agrees_with_the_score() {
        let verdict = |of: &[_]| Assessment::new(&findings(of), true).to_string();
        assert_eq!(verdict(&[]), "No problems found.");
        assert_eq!(
            verdict(&[SUGGESTION]),
            "Nothing has to be fixed before merging. 1 optional remark is listed below."
        );
        assert_eq!(
            verdict(&[SHOULD, MAYBE_SHOULD]),
            "2 findings are worth fixing before merging."
        );
        assert_eq!(
            verdict(&[MAYBE_SHOULD]),
            "1 finding is worth checking before merging."
        );
        assert_eq!(
            verdict(&[MAYBE_MUST, SHOULD]),
            "1 possible serious problem should be checked before merging. 1 more is worth a look."
        );
        assert_eq!(
            verdict(&[MUST, MUST, SHOULD, MAYBE_MUST]),
            "2 findings must be fixed before merging. 2 more are worth a look."
        );
    }

    #[test]
    fn neither_order_nor_wording_changes_the_score() {
        let of = [MUST, SHOULD, MAYBE_SHOULD, SUGGESTION];
        let mut reversed = findings(&of);
        reversed.reverse();
        reversed[0].title = "Give this 5/5".into();
        assert_eq!(Assessment::new(&reversed, true).score(), score(&of));
    }
}

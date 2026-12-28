//! What is kept of a review for the admin panel and for later reviews. It leaves out quoted code.

use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_engine::knowledge::RuleBook;
use knightsaber_engine::{
    ChangedFile, DropCause, FindingCalls, Fingerprint, Impact, PlacedFinding, Review, Ruling,
};
use knightsaber_scan::AdvisoryLink;
use serde::{Deserialize, Serialize};

use crate::open::code_id;
use crate::prompts::PromptNames;
use crate::scans::Scanner;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FindingKind {
    Bug,
    /// Slow code, wrong comments, poor design and the like.
    Remark,
    MissingTest,
    /// Only listed in the summary, whatever it is about.
    Minor,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredFinding {
    pub fingerprint: Fingerprint,
    pub kind: FindingKind,
    pub uncertain: bool,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub severity: Severity,
    pub category: Category,
    pub title: String,
    pub explanation: String,
    /// Empty in reviews from before it was asked for.
    #[serde(default)]
    pub example: String,
    /// The confirmed rule it breaks.
    #[serde(default)]
    pub rule: Option<StoredRule>,
    /// Finds the lines of the finding again after a later push.
    #[serde(default)]
    pub code: Option<String>,
    /// Comes from an earlier review, which also shows it in the panel.
    #[serde(default)]
    pub carried: bool,
    #[serde(default)]
    pub mark: Option<Mark>,
    /// The calls that led to it. One that comes from an earlier review keeps the calls of that review.
    #[serde(default)]
    pub calls: FindingCalls,
    /// The name of the custom prompt that found it.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Why it has its severity, in one short sentence. Only the panel shows it.
    #[serde(default)]
    pub label_reason: Option<String>,
    /// The scanner that found it. The findings of models have none.
    #[serde(default)]
    pub scanner: Option<Scanner>,
    /// The public reports about a package.
    #[serde(default)]
    pub advisories: Vec<AdvisoryLink>,
}

impl StoredFinding {
    /// A person does not want to hear of it again. Scanners go by what is in the code.
    pub fn is_rejected(&self) -> bool {
        self.scanner.is_none() && matches!(self.mark, Some(Mark::Wrong | Mark::Trivial))
    }

    /// The finding as a model gets it again. The code that proved it is not kept.
    pub fn as_finding(&self) -> Finding {
        let rule = self.rule.as_ref();
        let rule = rule.map(|rule| match rule.pack_rule {
            Some(_) => format!(
                " It breaks this rule of the rule pack {}: {}",
                rule.source, rule.text
            ),
            None => format!(" It breaks this rule of the team: {}", rule.text),
        });
        Finding {
            path: self.path.clone(),
            start_line: self.start_line,
            end_line: self.end_line,
            severity: self.severity,
            category: self.category,
            title: self.title.clone(),
            explanation: format!("{}{}", self.explanation, rule.unwrap_or_default()),
            example: self.example.clone(),
            evidence: String::new(),
            replacement: None,
            rule: None,
        }
    }
}

/// A rule as it was when a finding named it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredRule {
    pub text: String,
    /// The file and line it comes from, or the title that an admin gave it.
    pub source: String,
    /// An admin wrote it in the panel.
    #[serde(default)]
    pub is_own: bool,
    /// The id of a rule that came with a pack, like `go/ignored-error`. `source` is the name of the
    /// pack then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_rule: Option<String>,
    /// The key of a rule from a file or of an own one, for its numbers. Findings from before there were
    /// numbers have none, and are not counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_rule: Option<String>,
}

/// What the person who tries out the reviewer thinks of a finding. The mark itself never leaves the
/// server, but later reviews do not tell again what is trivial or wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mark {
    Useful,
    Trivial,
    Wrong,
}

/// The two lists of a stored review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StoredList {
    Findings,
    Dropped,
}

/// A finding that was left out.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StoredDrop {
    pub path: String,
    pub start_line: u32,
    /// Reviews from before this was recorded have none.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// Reviews from before this was recorded have none.
    #[serde(default)]
    pub category: Option<Category>,
    pub title: String,
    pub reason: String,
    /// Reviews from before this was recorded have none.
    #[serde(default)]
    pub cause: Option<DropCause>,
    /// What the check against the code said. Without its call it is only a guess, and reviews from
    /// before this was recorded have none.
    #[serde(default)]
    pub ruling: Option<Ruling>,
    /// The same goes for this.
    #[serde(default)]
    pub impact: Option<Impact>,
    #[serde(default)]
    pub mark: Option<Mark>,
    #[serde(default)]
    pub calls: FindingCalls,
    /// The scanner that found it. Without a cause, it was excused.
    #[serde(default)]
    pub scanner: Option<Scanner>,
}

impl StoredDrop {
    /// A scanner found it where such things mostly do no harm.
    pub fn is_excused(&self) -> bool {
        self.scanner.is_some() && self.cause.is_none()
    }

    /// Whether later reviews leave the same out again. A person can disagree by marking it as
    /// useful, and what was known or decided already is still known from there.
    pub fn stays_left_out(&self) -> bool {
        self.scanner.is_none()
            && !matches!(self.cause, Some(DropCause::Known | DropCause::Answered))
            && self.mark != Some(Mark::Useful)
    }
}

/// Lists what this review found, after the findings of earlier ones that are still open.
pub(crate) fn findings(
    review: &Review,
    files: &[ChangedFile],
    rules: &RuleBook,
    prompts: &PromptNames,
    carried: Vec<StoredFinding>,
) -> Vec<StoredFinding> {
    let store = |placed: &PlacedFinding, kind| {
        let finding = &placed.finding;
        let file = files.iter().find(|file| file.diff.path == finding.path);
        StoredFinding {
            fingerprint: placed.fingerprint.clone(),
            kind,
            uncertain: placed.uncertain,
            path: finding.path.clone(),
            start_line: finding.start_line,
            end_line: finding.end_line,
            severity: finding.severity,
            category: finding.category,
            title: finding.title.clone(),
            explanation: finding.explanation.clone(),
            example: finding.example.clone(),
            rule: finding
                .rule
                .and_then(|id| rules.get(id))
                .map(|rule| StoredRule {
                    text: rule.text.clone(),
                    source: rule.source.clone(),
                    is_own: rule.is_own,
                    pack_rule: rule.pack.map(|from| from.id.to_owned()),
                    team_rule: rule.key.clone(),
                }),
            code: file.and_then(|file| code_id(file, finding.start_line, finding.end_line)),
            carried: false,
            mark: None,
            calls: placed.calls,
            prompt: placed.prompt.and_then(|id| prompts.get(&id).cloned()),
            label_reason: placed.label_reason.clone(),
            scanner: None,
            advisories: Vec::new(),
        }
    };
    let posted = review.findings.iter();
    let posted =
        posted.map(|placed| store(placed, kind(&placed.finding, &placed.fingerprint, review)));
    let minor = review.minor.iter();
    let minor = minor.map(|placed| store(placed, FindingKind::Minor));
    carried.into_iter().chain(posted).chain(minor).collect()
}

pub(crate) fn dropped(review: &Review) -> Vec<StoredDrop> {
    let dropped = review.dropped.iter();
    dropped
        .map(|dropped| StoredDrop {
            path: dropped.finding.path.clone(),
            start_line: dropped.finding.start_line,
            severity: Some(dropped.finding.severity),
            category: Some(dropped.finding.category),
            title: dropped.finding.title.clone(),
            reason: dropped.reason.clone(),
            cause: Some(dropped.cause),
            ruling: Some(dropped.ruling),
            impact: Some(dropped.impact),
            mark: None,
            calls: dropped.calls,
            scanner: None,
        })
        .collect()
}

fn kind(finding: &Finding, fingerprint: &Fingerprint, review: &Review) -> FindingKind {
    if finding.category.is_bug() {
        return FindingKind::Bug;
    }
    // A test that cannot fail has the same category as a test that does not exist.
    let mut missing = review.candidates.missing_tests.iter();
    let is_missing = finding.category == Category::Tests
        && missing.any(|missing| Fingerprint::of(&missing.finding) == *fingerprint);
    if is_missing {
        FindingKind::MissingTest
    } else {
        FindingKind::Remark
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    /// A finding that a review posted, for tests to change.
    pub fn stored() -> StoredFinding {
        StoredFinding {
            fingerprint: Fingerprint::from("f1".to_owned()),
            kind: FindingKind::Bug,
            uncertain: false,
            path: "src/till.py".into(),
            start_line: 4,
            end_line: 4,
            severity: Severity::ShouldFix,
            category: Category::DataIntegrity,
            title: "The till can open twice".into(),
            explanation: "Two sales at once both open it.".into(),
            example: "Two cashiers press the button together.".into(),
            rule: None,
            code: None,
            carried: false,
            mark: None,
            calls: FindingCalls::default(),
            prompt: None,
            label_reason: None,
            scanner: None,
            advisories: Vec::new(),
        }
    }

    /// The same from an earlier review.
    pub fn carried() -> StoredFinding {
        StoredFinding {
            carried: true,
            ..stored()
        }
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_engine::DroppedFinding;
    use serde_json::json;

    use super::*;

    #[test]
    fn findings_saved_under_the_old_categories_still_load() {
        for (old, new) in [
            ("correctness", "Functional correctness"),
            ("security", "Security"),
            ("design", "Architecture"),
            ("complexity", "Maintainability"),
            ("tests", "Tests"),
            ("consistency", "Maintainability"),
            ("documentation", "Documentation"),
        ] {
            let saved = json!({
                "fingerprint": "f1", "kind": "remark", "uncertain": false, "path": "a.py",
                "start_line": 1, "end_line": 1, "severity": "should_fix", "category": old,
                "title": "", "explanation": "",
            });
            let finding: StoredFinding = serde_json::from_value(saved).unwrap();
            assert_eq!(finding.category.to_string(), new);
            assert_eq!(finding.example, "");
            assert_eq!(finding.calls, FindingCalls::default());
            assert_eq!(finding.label_reason, None);
            assert!(finding.scanner.is_none() && finding.advisories.is_empty());
        }
        let dropped = json!({"path": "a.py", "start_line": 1, "title": "", "reason": ""});
        let dropped: StoredDrop = serde_json::from_value(dropped).unwrap();
        assert_eq!((dropped.severity, dropped.category), (None, None));
        assert_eq!((dropped.ruling, dropped.impact), (None, None));
    }

    #[test]
    fn a_rule_of_a_pack_is_never_called_one_of_the_team() {
        let of_pack = StoredFinding {
            rule: Some(StoredRule {
                text: "Handle errors.".into(),
                source: "Go".into(),
                is_own: false,
                pack_rule: Some("go/ignored-error".into()),
                team_rule: None,
            }),
            ..test_util::stored()
        };
        let told = of_pack.as_finding().explanation;
        assert!(told.ends_with(" It breaks this rule of the rule pack Go: Handle errors."));
        // Saved before there were packs.
        let saved = json!({"text": "Handle errors.", "source": "AGENTS.md:3"});
        let rule: StoredRule = serde_json::from_value(saved).unwrap();
        assert_eq!((&rule.pack_rule, &rule.team_rule), (&None, &None));
        let saved = serde_json::to_value(rule).unwrap();
        assert_eq!(
            (saved.get("pack_rule"), saved.get("team_rule")),
            (None, None)
        );
    }

    #[test]
    fn what_was_left_out_keeps_what_the_check_said() {
        let review = Review {
            dropped: vec![DroppedFinding {
                finding: test_util::stored().as_finding(),
                cause: DropCause::TooSmall,
                reason: "Rare.".into(),
                ruling: Ruling::Unclear,
                impact: Impact::High,
                prompt: None,
                calls: FindingCalls::default(),
            }],
            ..Review::default()
        };
        let saved = serde_json::to_value(dropped(&review)).unwrap();
        assert_eq!(saved[0]["ruling"], "unclear");
        assert_eq!(saved[0]["impact"], "high");
        let loaded: Vec<StoredDrop> = serde_json::from_value(saved).unwrap();
        let said = (loaded[0].ruling, loaded[0].impact);
        assert_eq!(said, (Some(Ruling::Unclear), Some(Impact::High)));
    }
}

//! What is kept of a review for the admin panel and for later reviews. It leaves out quoted code.

use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_engine::knowledge::RuleBook;
use knightsaber_engine::{
    ChangedFile, DropCause, FindingCalls, Fingerprint, PlacedFinding, Review,
};
use serde::{Deserialize, Serialize};

use crate::open::code_id;
use crate::prompts::PromptNames;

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
}

/// A rule as it was when a finding named it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredRule {
    pub text: String,
    /// The file and line it comes from.
    pub source: String,
}

/// What the person who tries out the reviewer thinks of a finding. It never leaves the server.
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
    #[serde(default)]
    pub mark: Option<Mark>,
    #[serde(default)]
    pub calls: FindingCalls,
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
                }),
            code: file.and_then(|file| code_id(file, finding.start_line, finding.end_line)),
            carried: false,
            mark: None,
            calls: placed.calls,
            prompt: placed.prompt.and_then(|id| prompts.get(&id).cloned()),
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
            mark: None,
            calls: dropped.calls,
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
        }
        let dropped = json!({"path": "a.py", "start_line": 1, "title": "", "reason": ""});
        let dropped: StoredDrop = serde_json::from_value(dropped).unwrap();
        assert_eq!((dropped.severity, dropped.category), (None, None));
    }
}

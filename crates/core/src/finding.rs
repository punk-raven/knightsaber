use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Suggestion,
    ShouldFix,
    MustFix,
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Suggestion => "Suggestion",
            Self::ShouldFix => "Should fix",
            Self::MustFix => "Must fix",
        })
    }
}

// The aliases are the names in reviews from before these types. What each type means stands in the
// finder's prompt, because doc comments here would turn the schema into a `oneOf`, which strict
// providers refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    #[serde(alias = "correctness")]
    FunctionalCorrectness,
    Security,
    AccessAndPrivacy,
    DataIntegrity,
    Concurrency,
    Reliability,
    Performance,
    #[serde(alias = "design")]
    Architecture,
    ApiContract,
    #[serde(alias = "complexity", alias = "consistency")]
    Maintainability,
    Tests,
    Documentation,
}

impl Category {
    /// Whether the software behaves wrongly. Everything else is a remark.
    #[must_use]
    pub fn is_bug(self) -> bool {
        match self {
            Self::FunctionalCorrectness
            | Self::Security
            | Self::AccessAndPrivacy
            | Self::DataIntegrity
            | Self::Concurrency
            | Self::Reliability
            | Self::ApiContract => true,
            Self::Performance
            | Self::Architecture
            | Self::Maintainability
            | Self::Tests
            | Self::Documentation => false,
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::FunctionalCorrectness => "Functional correctness",
            Self::Security => "Security",
            Self::AccessAndPrivacy => "Access and privacy",
            Self::DataIntegrity => "Data integrity",
            Self::Concurrency => "Concurrency",
            Self::Reliability => "Reliability",
            Self::Performance => "Performance",
            Self::Architecture => "Architecture",
            Self::ApiContract => "API contract",
            Self::Maintainability => "Maintainability",
            Self::Tests => "Tests",
            Self::Documentation => "Documentation",
        })
    }
}

/// Identifies a rule that the owner of a repository confirmed.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct RuleId(pub i64);

impl fmt::Display for RuleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub path: String,
    /// First line of the affected code, numbered as in the new version of the file.
    pub start_line: u32,
    /// Last line of the affected code, numbered as in the new version of the file.
    pub end_line: u32,
    pub severity: Severity,
    /// The one type that names the cause best.
    pub category: Category,
    /// What is wrong, in at most twelve everyday words.
    pub title: String,
    /// What goes wrong, in one or two short sentences.
    pub explanation: String,
    /// One concrete situation in which it goes wrong, in one sentence. Empty in findings from before
    /// it was asked for.
    #[serde(default)]
    pub example: String,
    /// The code that proves the problem, quoted exactly.
    pub evidence: String,
    /// Exact replacement for start_line through end_line, or null when no safe replacement exists.
    pub replacement: Option<String>,
    /// The confirmed rule it breaks. Left out of the schema, because a model names it beside the
    /// finding, and only when it was shown rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub rule: Option<RuleId>,
}

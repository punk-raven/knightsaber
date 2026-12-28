//! A single written rule, and how the code compares with it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rationale::Rationale;
use super::rule_file::Source;
use super::scope::Scope;
use super::search::{Place, Tally};

/// What a broken rule would harm, the most consequential first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Access,
    Money,
    Data,
    Architecture,
    Other,
}

impl Topic {
    /// Whether a mistake about it costs more than time.
    pub(super) fn is_harmful(self) -> bool {
        matches!(self, Self::Access | Self::Money | Self::Data)
    }
}

/// Whether reviews can use a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Review,
    /// About how people or coding agents work.
    Workflow,
    /// A linter or another check with this name finds it already.
    Enforced(String),
    Vague,
}

/// A rule taken from a rule file. Its text is safe to show to a model, but not escaped for HTML or
/// Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub path: String,
    /// The first and last line of the quote, counted from 1.
    pub lines: (u32, u32),
    pub source: Source,
    pub quote: String,
    pub text: String,
    /// Asks whether the rule holds.
    pub question: String,
    pub topic: Topic,
    pub kind: Kind,
    pub scope: Scope,
    /// Copied from the file like the quote. Missing in what older versions stored.
    #[serde(default, skip_serializing_if = "Rationale::is_empty")]
    pub rationale: Rationale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Agrees,
    Disagrees,
    /// The repository has no code that the rule is about.
    NoCode,
    Unchecked,
}

/// How the code compares with a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub outcome: Outcome,
    /// Counted by the program, and zero when the rule could not be checked.
    pub tally: Tally,
    pub follow: Vec<Place>,
    /// All places that break it, among those that were looked at.
    pub against: Vec<Place>,
    /// The code shows a newer way, so the document is probably out of date.
    pub is_outdated: bool,
    /// What the places show, or why the rule could not be checked.
    pub note: String,
}

impl Evidence {
    /// Says for people what was counted. Empty when there is nothing to say beyond the outcome.
    #[must_use]
    pub fn describe(&self) -> String {
        let tally = self.tally;
        let places = tally.places();
        let mut text = match self.outcome {
            Outcome::Unchecked => return String::new(),
            Outcome::NoCode if tally.files == 0 => {
                return "The repository has no files that it applies to.".to_owned();
            }
            Outcome::NoCode => return "No code that it is about was found.".to_owned(),
            Outcome::Agrees if places == 0 => {
                let plural = if tally.files == 1 { "" } else { "s" };
                format!(
                    "Nothing that breaks it was found in {} file{plural}.",
                    tally.files
                )
            }
            Outcome::Agrees if places == 1 => "1 place follows it.".to_owned(),
            Outcome::Agrees => format!("{places} places follow it and none breaks it."),
            Outcome::Disagrees if places == 1 => "1 place breaks it.".to_owned(),
            Outcome::Disagrees => format!("{} of {places} places follow it.", tally.follow),
        };
        if tally.unclear > 0 {
            text.push_str(&format!(" {} could not be judged.", tally.unclear));
        }
        if tally.is_sample() {
            text.push_str(&format!(
                " Looked at {} of {} places found.",
                tally.looked_at, tally.found
            ));
        }
        text
    }

    pub(super) fn unchecked(note: impl Into<String>) -> Self {
        Self {
            outcome: Outcome::Unchecked,
            tally: Tally::default(),
            follow: Vec::new(),
            against: Vec::new(),
            is_outdated: false,
            note: note.into(),
        }
    }
}

/// A rule with what was found about it. Only rules for reviews are compared with the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedClaim {
    pub claim: Claim,
    pub evidence: Option<Evidence>,
}

//! What is written down about every call to a model: numbers, names and reasons from a fixed list.
//! It never holds what was asked or answered.

use std::fmt::{self, Debug};
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::budget::{Cost, Pending};
use crate::client::Usage;
use crate::error::LlmError;
use crate::gateway::GatewayKind;

/// Identifies a call in the [`CallLog`] that recorded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CallId(pub i64);

#[derive(Debug, Error)]
#[error("this name is not known")]
pub struct UnknownName;

/// Gives every variant the one name that it is stored and logged under.
macro_rules! named {
    ($type:ty { $($variant:ident = $name:literal),+ $(,)? }) => {
        impl $type {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            #[must_use]
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),+
                }
            }
        }

        impl fmt::Display for $type {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.name())
            }
        }

        impl FromStr for $type {
            type Err = UnknownName;

            fn from_str(name: &str) -> Result<Self, UnknownName> {
                let mut all = Self::ALL.iter().copied();
                all.find(|known| known.name() == name).ok_or(UnknownName)
            }
        }
    };
}

/// Identifies a prompt that an admin wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PromptId(pub i64);

/// What a model is asked to do.
// Stored under the same names as in `named!`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStep {
    /// Lists possible problems in a part of the change.
    Find,
    /// Checks those problems against the code.
    Verify,
    /// Compares all findings and decides which of them become comments.
    Sort,
    /// Names facts about the findings that would stop a merge.
    DoubtMustFix,
    Summarize,
    /// Compares the change with what the linked issues ask for.
    CheckTicket,
    /// Takes rule files apart into rules.
    ExtractRules,
    /// Proposes where to look for a rule in the code.
    SearchRules,
    /// Says for each place whether it keeps to a rule.
    JudgeRules,
    /// Looks again at the places that are said to break a rule.
    DoubtBreaks,
    /// Proposes rules that the code keeps to although nobody wrote them down.
    FindUnwritten,
    /// Tries to reject them.
    CheckUnwritten,
    /// Tries to reject what a changed rule is said to get wrong about the code.
    WeighRules,
    /// Compares comments with the code next to them.
    CheckComments,
    /// Tries to reject what those comments are said to get wrong.
    DoubtComments,
    /// Decides what to try in the app of a pull request.
    PlanProof,
    /// Rewrites the steps of a test that got stuck.
    RepairProof,
    /// Tries to reject what a test has shown.
    DoubtProof,
    /// Looks for what a prompt of an admin asks for.
    Custom,
    /// Compares the change with the guides that are on.
    CheckGuides,
    /// Answers a comment below a finding.
    AnswerComment,
    /// Tries to reject that a finding was wrong or is fixed.
    DoubtAnswer,
    /// Finds what the review comments of people say about the repository in general.
    LearnFromComments,
}

named!(CallStep {
    Find = "find",
    Verify = "verify",
    Sort = "sort",
    DoubtMustFix = "doubt_must_fix",
    Summarize = "summarize",
    CheckTicket = "check_ticket",
    ExtractRules = "extract_rules",
    SearchRules = "search_rules",
    JudgeRules = "judge_rules",
    DoubtBreaks = "doubt_breaks",
    FindUnwritten = "find_unwritten",
    CheckUnwritten = "check_unwritten",
    WeighRules = "weigh_rules",
    CheckComments = "check_comments",
    DoubtComments = "doubt_comments",
    PlanProof = "plan_proof",
    RepairProof = "repair_proof",
    DoubtProof = "doubt_proof",
    Custom = "custom",
    CheckGuides = "check_guides",
    AnswerComment = "answer_comment",
    DoubtAnswer = "doubt_answer",
    LearnFromComments = "learn_from_comments",
});

/// Why a call gave no answer, or none that helped. Unlike an [`LlmError`], it can never quote a provider or a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallProblem {
    /// The model stopped before its answer was complete.
    CutOff,
    /// The prompt was longer than what the model can read at once.
    TooLong,
    Declined,
    /// The answer did not have the expected structure.
    BadAnswer,
    /// It was answered, but following the answer led nowhere.
    NothingFound,
    RateLimited,
    TimedOut,
    Unreachable,
    /// The provider reported a problem of its own.
    ProviderError,
    /// The provider does not accept the request, so asking again cannot help.
    Rejected,
    OutOfCredit,
    KeyRefused,
    /// The key may not use this model, or it is retired.
    ModelUnavailable,
    /// A spending limit of this server kept the call from being made.
    SpendingLimit,
    /// The database could not keep track of the cost, so the call was not made.
    Accounting,
}

named!(CallProblem {
    CutOff = "cut_off",
    TooLong = "too_long",
    Declined = "declined",
    BadAnswer = "bad_answer",
    NothingFound = "nothing_found",
    RateLimited = "rate_limited",
    TimedOut = "timed_out",
    Unreachable = "unreachable",
    ProviderError = "provider_error",
    Rejected = "rejected",
    OutOfCredit = "out_of_credit",
    KeyRefused = "key_refused",
    ModelUnavailable = "model_unavailable",
    SpendingLimit = "spending_limit",
    Accounting = "accounting",
});

/// Where a call belongs in the work it is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Purpose {
    pub step: CallStep,
    /// Which part of the work it is about, counted from 1. A step that looks at everything has none.
    pub part: Option<u32>,
    /// The prompt of an admin that it is made for.
    pub prompt: Option<PromptId>,
    /// What went wrong when this was asked before, whether in the same words or in one larger piece.
    pub asked_again: Option<CallProblem>,
}

impl Purpose {
    #[must_use]
    pub const fn of(step: CallStep) -> Self {
        Self {
            step,
            part: None,
            prompt: None,
            asked_again: None,
        }
    }

    #[must_use]
    pub const fn in_part(self, part: u32) -> Self {
        Self {
            part: Some(part),
            ..self
        }
    }

    #[must_use]
    pub const fn for_prompt(self, prompt: Option<PromptId>) -> Self {
        Self { prompt, ..self }
    }

    #[must_use]
    pub const fn after(self, problem: Option<CallProblem>) -> Self {
        Self {
            asked_again: problem,
            ..self
        }
    }
}

/// One question to a model, with all attempts to get it answered.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRecord {
    /// Also tells what went wrong first when it took more than one attempt.
    pub purpose: Purpose,
    /// What each gateway that was asked had to do with it, in turn. The last one answered, or was
    /// asked last. There is always at least one.
    pub shares: Vec<CallShare>,
    pub took: Duration,
    /// Why there is no answer. An answered call has none.
    pub problem: Option<CallProblem>,
}

/// The part of a call that one model of one gateway caused, and has to be paid there.
#[derive(Debug, Clone, PartialEq)]
pub struct CallShare {
    pub gateway: GatewayKind,
    pub model: String,
    /// How often the question was sent. Zero when a limit kept it from being sent at all.
    pub turns: u32,
    /// The tokens of these attempts, as far as the provider reports them.
    pub usage: Usage,
    /// What they cost, whether reported or estimated.
    pub cost_usd: f64,
    /// The part of it that the provider did not report.
    pub estimated_usd: f64,
    /// Why this gateway gave no answer.
    pub problem: Option<CallProblem>,
}

impl CallRecord {
    /// Who answered, or who was asked last.
    #[must_use]
    pub fn last(&self) -> Option<&CallShare> {
        self.shares.last()
    }

    #[must_use]
    pub fn turns(&self) -> u32 {
        self.shares.iter().map(|share| share.turns).sum()
    }

    /// The tokens of all attempts.
    #[must_use]
    pub fn usage(&self) -> Usage {
        let mut all = Usage::default();
        self.shares.iter().for_each(|share| all += share.usage);
        all
    }

    /// What all attempts cost.
    #[must_use]
    pub fn cost_usd(&self) -> f64 {
        self.shares.iter().map(|share| share.cost_usd).sum()
    }

    /// The part of the cost that no provider reported.
    #[must_use]
    pub fn estimated_usd(&self) -> f64 {
        self.shares.iter().map(|share| share.estimated_usd).sum()
    }
}

/// Keeps a record of every call as soon as it has ended, whatever becomes of the work around it.
///
/// A call that is given up halfway is never recorded.
pub trait CallLog: Debug + Send + Sync {
    /// Returns nothing when the record could not be kept, because that must not stop the work.
    fn record(&self, call: CallRecord) -> Pending<'_, Option<CallId>>;
}

/// Adds up the attempts of one call.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    shares: Vec<CallShare>,
    first_problem: Option<CallProblem>,
}

impl Tally {
    /// Counts what follows for this model.
    pub fn ask(&mut self, gateway: GatewayKind, model: &str) {
        self.shares.push(CallShare {
            gateway,
            model: model.to_owned(),
            turns: 0,
            usage: Usage::default(),
            cost_usd: 0.0,
            estimated_usd: 0.0,
            problem: None,
        });
    }

    /// Counts a question that was sent. Without an answer there is no usage.
    pub fn sent(&mut self, usage: Option<Usage>, cost: Cost) {
        let Some(share) = self.shares.last_mut() else {
            return;
        };
        share.turns += 1;
        share.usage += usage.unwrap_or_default();
        share.cost_usd += cost.usd;
        if cost.is_estimate {
            share.estimated_usd += cost.usd;
        }
    }

    /// Notes why the gateway that was asked last gave no answer.
    pub fn gave_up(&mut self, error: &LlmError) {
        if let Some(share) = self.shares.last_mut() {
            share.problem = Some(error.problem());
        }
    }

    /// Notes why another attempt follows.
    pub fn retry_after(&mut self, error: &LlmError) {
        self.first_problem.get_or_insert(error.problem());
    }

    /// Returns nothing when there was nobody to ask.
    pub fn into_record(
        self,
        purpose: Purpose,
        took: Duration,
        error: Option<&LlmError>,
    ) -> Option<CallRecord> {
        (!self.shares.is_empty()).then(|| CallRecord {
            purpose: purpose.after(self.first_problem.or(purpose.asked_again)),
            shares: self.shares,
            took,
            problem: error.map(LlmError::problem),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_name_is_its_own_and_can_be_read_back() {
        for step in CallStep::ALL {
            assert_eq!(step.name().parse::<CallStep>().ok(), Some(*step));
            assert_eq!(serde_json::to_value(step).unwrap(), step.name());
        }
        for problem in CallProblem::ALL {
            assert_eq!(problem.name().parse::<CallProblem>().ok(), Some(*problem));
        }
        let names: HashSet<_> = CallProblem::ALL.iter().map(|own| own.name()).collect();
        assert_eq!(names.len(), CallProblem::ALL.len());
        assert!("made up".parse::<CallStep>().is_err());
    }
}

//! Who is asked in each step, and what they are told.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use knightsaber_llm::{CallStep, ModelClient, Share};

use crate::custom::CustomPrompt;
use crate::prompts::Prompts;

/// What a step is good at. Steps with the same role can share a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Finds problems and decides which of them matter.
    Finder,
    /// Compares what others claim with the code.
    Verifier,
    Summarizer,
}

impl Role {
    #[must_use]
    pub fn of(step: CallStep) -> Self {
        match step {
            CallStep::Find
            | CallStep::Sort
            | CallStep::PlanProof
            | CallStep::RepairProof
            | CallStep::Custom => Self::Finder,
            CallStep::Verify
            | CallStep::ExtractRules
            | CallStep::SearchRules
            | CallStep::JudgeRules
            | CallStep::DoubtBreaks
            | CallStep::FindUnwritten
            | CallStep::CheckUnwritten
            | CallStep::WeighRules
            | CallStep::DoubtMustFix
            | CallStep::CheckComments
            | CallStep::DoubtComments
            | CallStep::DoubtProof
            | CallStep::CheckTicket
            | CallStep::AnswerComment
            | CallStep::DoubtAnswer
            | CallStep::LearnFromComments => Self::Verifier,
            CallStep::Summarize => Self::Summarizer,
        }
    }
}

/// The models of one review or reading with their instructions. It never changes while they work.
#[derive(Clone)]
pub struct Crew {
    finder: ModelClient,
    verifier: ModelClient,
    summarizer: ModelClient,
    own: HashMap<CallStep, ModelClient>,
    pub prompts: Prompts,
    pub(crate) custom: Vec<CustomPrompt>,
}

impl From<ModelClient> for Crew {
    /// Uses one model for everything.
    fn from(model: ModelClient) -> Self {
        Self::new(model.clone(), model.clone(), model)
    }
}

impl Crew {
    /// Uses a model for each role. A client can carry a backup.
    #[must_use]
    pub fn new(finder: ModelClient, verifier: ModelClient, summarizer: ModelClient) -> Self {
        Self {
            finder,
            verifier,
            summarizer,
            own: HashMap::new(),
            prompts: Prompts::default(),
            custom: Vec::new(),
        }
    }

    /// Uses another model for a single step.
    #[must_use]
    pub fn with_model(mut self, step: CallStep, model: ModelClient) -> Self {
        self.own.insert(step, model);
        self
    }

    #[must_use]
    pub fn with_prompts(mut self, prompts: Prompts) -> Self {
        self.prompts = prompts;
        self
    }

    /// Adds looks at the change that an admin asked for.
    #[must_use]
    pub fn with_custom(mut self, custom: Vec<CustomPrompt>) -> Self {
        self.custom = custom;
        self
    }

    pub(crate) fn model(&self, step: CallStep) -> &ModelClient {
        self.own.get(&step).unwrap_or(match Role::of(step) {
            Role::Finder => &self.finder,
            Role::Verifier => &self.verifier,
            Role::Summarizer => &self.summarizer,
        })
    }

    /// The same crew for work that may use only a part of the money and time, whoever does it.
    pub(crate) fn sharing(&self, max_usd: f64, time: Duration) -> (Self, Arc<Share>) {
        let (verifier, share) = self.verifier.sharing(max_usd, time);
        let own = self.own.iter();
        let crew = Self {
            finder: self.finder.within(&share),
            verifier,
            summarizer: self.summarizer.within(&share),
            own: own
                .map(|(step, model)| (*step, model.within(&share)))
                .collect(),
            prompts: self.prompts.clone(),
            custom: Vec::new(),
        };
        (crew, share)
    }
}

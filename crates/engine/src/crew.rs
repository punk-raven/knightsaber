//! Who is asked in each step, and what they are told.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use knightsaber_llm::{
    CallStep, Completion, LlmError, ModelClient, Prompt, Purpose, Share, Windows,
};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;

use crate::custom::CustomPrompt;
use crate::prompts::{DefaultPrompt, Prompts};
use crate::redact::hide_tokens;

/// The part of what a review may cost after which guides, custom prompts and the comparison of rules
/// and comments with the code begin no more work, because the search for bugs comes first.
pub const SHARE_FOR_LOOKS: f64 = 0.5;
/// Longer than any review.
const NO_TIME_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);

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
            | CallStep::WeighFindings
            | CallStep::PlanProof
            | CallStep::RepairProof
            | CallStep::Custom => Self::Finder,
            CallStep::Verify
            | CallStep::CheckGuides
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

    /// Leaves enough of what a review may cost for its search for bugs, which the others run beside.
    #[must_use]
    pub fn sparing(mut self, review_usd: f64) -> Self {
        // The budget of the second one is that of all steps in [`Self::sharing`].
        for step in [CallStep::CheckGuides, CallStep::CheckComments] {
            let model = self.model(step);
            let (model, _) = model.sharing(review_usd * SHARE_FOR_LOOKS, NO_TIME_LIMIT);
            self = self.with_model(step, model);
        }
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

    /// Asks the model of a step, with the instructions of that step.
    pub(crate) async fn ask<T: DeserializeOwned + JsonSchema>(
        &self,
        prompt: &DefaultPrompt,
        user: &str,
        max_output_tokens: u32,
    ) -> Result<Completion<T>, LlmError> {
        self.model(prompt.step)
            .complete(&Prompt {
                purpose: Purpose::of(prompt.step),
                system: &self.prompts.system(prompt),
                user: &hide_tokens(user),
                max_output_tokens,
            })
            .await
    }

    /// The same crew with what its own servers say about how much their models read at once.
    pub(crate) async fn measured(&self) -> Self {
        let mut crew = self.clone();
        let mut known = Windows::default();
        let models = [&mut crew.finder, &mut crew.verifier, &mut crew.summarizer].into_iter();
        let custom = crew.custom.iter_mut().map(|prompt| &mut prompt.model);
        for model in models.chain(crew.own.values_mut()).chain(custom) {
            model.measure(&mut known).await;
        }
        crew
    }

    /// How many tokens every model that reads changed code can take, where that is known.
    pub(crate) fn window(&self) -> Option<u32> {
        let steps = [CallStep::Find, CallStep::CheckGuides, CallStep::Verify].into_iter();
        steps.filter_map(|step| self.model(step).window()).min()
    }

    /// The same crew for the comparison of rules and comments with the code. All its steps together
    /// may use only a part of the money and time, within what the first of them may use.
    pub(crate) fn sharing(&self, max_usd: f64, time: Duration) -> (Self, Arc<Share>) {
        let (_, share) = self.model(CallStep::CheckComments).sharing(max_usd, time);
        let own = self.own.iter();
        let crew = Self {
            finder: self.finder.within(&share),
            verifier: self.verifier.within(&share),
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

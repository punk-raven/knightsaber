//! The one place where learning rules asks a model, whatever the step.

use std::time::Instant;

use knightsaber_llm::{CallProblem, Completion, LlmError, Prompt, Purpose, Usage};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::crew::Crew;
use crate::prompts::DefaultPrompt;
use crate::redact::hide_tokens;

const MAX_OUTPUT_TOKENS: u32 = 16_000;

pub(crate) const PARALLEL_CALLS: u32 = 6;

/// Whether a spending limit kept the call from being made.
pub(crate) fn is_limit(error: &LlmError) -> bool {
    matches!(
        error,
        LlmError::DailyLimit { .. } | LlmError::ReviewLimit { .. } | LlmError::ProviderLimit { .. }
    )
}

/// The model for one part of a reading.
#[derive(Clone, Copy)]
pub(crate) struct Asker<'a> {
    pub crew: &'a Crew,
    /// Limits the calls at the same time, whichever parts of the reading make them.
    pub room: &'a Semaphore,
    /// Counted from 1.
    pub part: u32,
    /// Why its questions are asked a second time.
    pub asked_again: Option<CallProblem>,
}

impl Asker<'_> {
    /// Asks once more when the answer does not end. That is chance with models that think first.
    pub async fn ask<T: DeserializeOwned + JsonSchema>(
        self,
        prompt: &DefaultPrompt,
        user: &str,
    ) -> Result<Completion<T>, LlmError> {
        let answer = self.ask_once(prompt, user, 1, self.asked_again).await;
        let permits = match &answer {
            Err(LlmError::Incomplete { .. }) => 1,
            // Running calls hold back more money than they cost, so this one may fit after them.
            Err(error) if is_limit(error) => PARALLEL_CALLS,
            _ => return answer,
        };
        let problem = answer.err().map(|error| error.problem());
        self.ask_once(prompt, user, permits, problem).await
    }

    /// Goes on without an answer that does not end, so that it costs only a few rules.
    pub async fn ask_leniently<T: DeserializeOwned + JsonSchema + Default>(
        self,
        prompt: &DefaultPrompt,
        user: &str,
    ) -> Result<(T, Usage), LlmError> {
        match self.ask(prompt, user).await {
            Ok(answer) => Ok((answer.output, answer.usage)),
            Err(error) if error.is_cut_off() => Ok(Default::default()),
            Err(error) => Err(error),
        }
    }

    /// With all permits, it waits until no other call is running.
    async fn ask_once<T: DeserializeOwned + JsonSchema>(
        self,
        prompt: &DefaultPrompt,
        user: &str,
        permits: u32,
        asked_again: Option<CallProblem>,
    ) -> Result<Completion<T>, LlmError> {
        // Nobody closes the semaphore, and without a permit the call would only come early.
        let _permit = self.room.acquire_many(permits).await.ok();
        let name = prompt.step;
        let start = Instant::now();
        let answer = self
            .crew
            .model(name)
            .complete::<T>(&Prompt {
                purpose: Purpose::of(name).in_part(self.part).after(asked_again),
                system: &self.crew.prompts.system(prompt),
                user: &hide_tokens(user),
                max_output_tokens: MAX_OUTPUT_TOKENS,
            })
            .await;
        let step = name.name();
        let seconds = start.elapsed().as_secs_f64();
        match &answer {
            Ok(Completion { usage, model, .. }) => tracing::info!(
                step,
                seconds,
                model,
                input_tokens = usage.input_tokens,
                output_tokens = usage.output_tokens,
                cost_usd = usage.cost_usd,
                "a model answered"
            ),
            Err(error) => tracing::info!(step, seconds, %error, "a model did not answer"),
        }
        answer
    }
}

//! Keeps a record of every call to a model, for the pages that show what a review or reading did.

use std::sync::Arc;
use std::time::{Duration, Instant};

use knightsaber_llm::{CallId, CallLog, CallRecord, Connection, Pending};
use sqlx::PgPool;

use crate::prompts::PromptsUsed;
use crate::providers::Providers;

/// What has a page of its own that shows its calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    Review(i64),
    /// A reading of the rules of a repository.
    Reading(i64),
}

/// What a call is made and paid for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Payer {
    Work(Work),
    /// An answer to a comment below a finding.
    Answer(i64),
    /// Learning from the comments of a merged pull request. Only the limits for a day and for the
    /// provider count.
    Comments(i64),
    /// The server itself. Only the limits for a day and for the provider count.
    Server,
}

impl Work {
    /// The number of the review and of the reading. One of them is always missing.
    pub fn ids(self) -> (Option<i64>, Option<i64>) {
        match self {
            Self::Review(id) => (Some(id), None),
            Self::Reading(id) => (None, Some(id)),
        }
    }
}

impl Payer {
    /// The number of the review, of the reading and of the answer. At most one of them is there.
    pub fn ids(self) -> (Option<i64>, Option<i64>, Option<i64>) {
        match self {
            Self::Work(work) => {
                let (review_id, reading_id) = work.ids();
                (review_id, reading_id, None)
            }
            Self::Answer(id) => (None, None, Some(id)),
            Self::Comments(_) | Self::Server => (None, None, None),
        }
    }
}

/// Records the calls of one attempt, which begins when this is made.
#[derive(Debug)]
pub(crate) struct AttemptLog {
    pool: PgPool,
    /// Learns from the calls which keys and models work.
    providers: Providers,
    /// How the providers are reached in this attempt, even if someone changes that meanwhile.
    asked: Vec<Connection>,
    payer: Payer,
    claim: i32,
    prompts: PromptsUsed,
    start: Instant,
}

impl AttemptLog {
    pub fn start(
        pool: PgPool,
        providers: Providers,
        asked: Vec<Connection>,
        payer: Payer,
        claim: i32,
        prompts: PromptsUsed,
    ) -> Arc<dyn CallLog> {
        Arc::new(Self {
            pool,
            providers,
            asked,
            payer,
            claim,
            prompts,
            start: Instant::now(),
        })
    }

    async fn insert(&self, call: &CallRecord) -> sqlx::Result<CallId> {
        let (review_id, reading_id, answer_id) = self.payer.ids();
        let merged_id = match self.payer {
            Payer::Comments(id) => Some(id),
            _ => None,
        };
        let offset = self.start.elapsed().saturating_sub(call.took);
        let purpose = call.purpose;
        let part = purpose
            .part
            .map(|part| i32::try_from(part).unwrap_or(i32::MAX));
        let usage = call.usage();
        let last = call.last();
        let mut transaction = self.pool.begin().await?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO model_calls
                 (review_id, reading_id, claim, step, part, gateway, model, input_tokens,
                  output_tokens, thinking_tokens, turns, offset_ms, duration_ms, cost_usd,
                  estimated_usd, problem, asked_again, prompt_id, prompt_name,
                  is_repo_prompt, answer_id, merged_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                     $18, $19, $20, $21, $22)
             RETURNING id",
        )
        .bind(review_id)
        .bind(reading_id)
        .bind(self.claim)
        .bind(purpose.step.name())
        .bind(part)
        .bind(last.map_or("", |last| last.gateway.id()))
        .bind(last.map_or("", |last| &last.model))
        .bind(stored(usage.input_tokens))
        .bind(stored(usage.output_tokens))
        .bind(usage.thinking_tokens.map(stored))
        .bind(turns(call.turns()))
        .bind(millis(offset))
        .bind(millis(call.took))
        .bind(call.cost_usd())
        .bind(call.estimated_usd())
        .bind(call.problem.map(|problem| problem.name()))
        .bind(purpose.asked_again.map(|problem| problem.name()))
        .bind(purpose.prompt.map(|prompt| prompt.0))
        .bind(
            purpose
                .prompt
                .and_then(|prompt| self.prompts.names.get(&prompt)),
        )
        .bind(self.prompts.of_repo.contains(&purpose.step))
        .bind(answer_id)
        .bind(merged_id)
        .fetch_one(&mut *transaction)
        .await?;
        for (place, share) in (0_i32..).zip(&call.shares) {
            let usage = &share.usage;
            sqlx::query(
                "INSERT INTO model_call_shares
                     (call_id, place, gateway, model, input_tokens, cached_tokens,
                      cache_write_tokens, output_tokens, thinking_tokens, turns, cost_usd,
                      estimated_usd, problem)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
            )
            .bind(id)
            .bind(place)
            .bind(share.gateway.id())
            .bind(&share.model)
            .bind(stored(usage.input_tokens))
            .bind(stored(usage.cached_tokens))
            .bind(stored(usage.cache_write_tokens))
            .bind(stored(usage.output_tokens))
            .bind(usage.thinking_tokens.map(stored))
            .bind(turns(share.turns))
            .bind(share.cost_usd)
            .bind(share.estimated_usd)
            .bind(share.problem.map(|problem| problem.name()))
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(CallId(id))
    }
}

impl CallLog for AttemptLog {
    fn record(&self, call: CallRecord) -> Pending<'_, Option<CallId>> {
        Box::pin(async move {
            if let Err(error) = self.providers.learn_from(&call, &self.asked).await {
                let error = format!("{error:#}");
                tracing::error!(error, "could not note what a provider answered");
            }
            match self.insert(&call).await {
                Ok(id) => Some(id),
                Err(error) => {
                    tracing::error!(%error, "could not record a model call");
                    None
                }
            }
        })
    }
}

fn turns(count: u32) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

fn stored(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

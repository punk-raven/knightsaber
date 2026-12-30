//! Turns texts into vectors that lie close together when the texts mean something similar.

use serde::Deserialize;
use serde_json::json;

use crate::budget::{Budget, PlannedCall};
use crate::client::{HttpClient, Sent, Usage, cost};
use crate::error::LlmError;
use crate::gateway::{GatewayConfig, GatewayKind};
use crate::price::Price;
use crate::provider::{Answer, Unread};

/// A model that people can pick. Any other works too, as long as its provider has this format.
#[derive(Debug, Clone, Copy)]
pub struct SuggestedEmbedding {
    pub provider: GatewayKind,
    pub model: &'static str,
    /// Dollars per million tokens, as listed in December 2026.
    price: f64,
}

const fn suggested(provider: GatewayKind, model: &'static str, price: f64) -> SuggestedEmbedding {
    SuggestedEmbedding {
        provider,
        model,
        price,
    }
}

pub const SUGGESTED_EMBEDDINGS: [SuggestedEmbedding; 7] = [
    suggested(GatewayKind::OpenAi, "text-embedding-3-small", 0.02),
    suggested(GatewayKind::OpenAi, "text-embedding-3-large", 0.13),
    suggested(GatewayKind::Mistral, "mistral-embed", 0.1),
    suggested(
        GatewayKind::OpenRouter,
        "openai/text-embedding-3-small",
        0.02,
    ),
    suggested(
        GatewayKind::OpenRouter,
        "openai/text-embedding-3-large",
        0.13,
    ),
    suggested(GatewayKind::Vercel, "openai/text-embedding-3-small", 0.02),
    suggested(GatewayKind::Vercel, "openai/text-embedding-3-large", 0.13),
];

impl Price {
    /// What a model for vectors costs. One that is not known counts far more than any that is.
    #[must_use]
    pub fn of_embedding(model: &str) -> Self {
        let mut known = SUGGESTED_EMBEDDINGS.iter();
        let known = known.find(|known| known.model == model);
        Self::flat(known.map_or(1.0, |known| known.price), 0.0)
    }
}

#[derive(Deserialize)]
struct Vectors {
    data: Vec<Vector>,
}

#[derive(Deserialize)]
struct Vector {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct Paid {
    usage: Option<PaidUsage>,
}

#[derive(Deserialize)]
struct PaidUsage {
    #[serde(default)]
    prompt_tokens: u64,
    cost: Option<f64>,
}

impl HttpClient {
    /// Returns one vector for each text, in the same order. Asks only once, because whoever needs it
    /// can do without it or comes back later.
    ///
    /// # Errors
    ///
    /// Fails when the budget has no room or the gateway gives no usable answer.
    pub async fn embed(
        &self,
        gateway: &GatewayConfig,
        texts: &[&str],
        budget: &dyn Budget,
    ) -> Result<Vec<Vec<f32>>, LlmError> {
        let kind = gateway.connection.kind;
        if !gateway.retention.fits(kind) {
            return Err(gateway.cannot_promise("nothing was sent"));
        }
        let mut body = json!({"model": gateway.model, "input": texts});
        gateway.retention.demand(&mut body);
        let body = body.to_string();
        let price = gateway.price.clone();
        let price = price.unwrap_or_else(|| Price::of_embedding(&gateway.model));
        // Two bytes for a token is less than prose has, so this errs on the high side.
        let most_tokens = u64::try_from(body.len() / 2).unwrap_or(u64::MAX);
        let most_usd = price.most_for(most_tokens, 0);
        let call = PlannedCall {
            gateway: kind,
            model: &gateway.model,
            most_usd,
            likely_usd: most_usd,
        };
        let reservation = budget.reserve(call).await?;
        let sent = self.post(gateway, "/embeddings", body).await;
        let answer = sent.map(answer_of);
        budget
            .settle(reservation, cost(&price, &answer, most_usd, most_usd))
            .await;
        let text = answer?.text.map_err(|unread| gateway.explain(unread))?;
        read(&text, texts.len())
    }
}

fn answer_of(sent: Sent) -> Answer {
    let paid = serde_json::from_str::<Paid>(&sent.text).ok();
    let usage = paid.and_then(|paid| paid.usage).map(|paid| Usage {
        input_tokens: paid.prompt_tokens,
        ..Usage::of_call(paid.cost)
    });
    Answer {
        usage: usage.unwrap_or_else(Usage::of_unpriced_call),
        text: match sent.broken {
            Some(error) => Err(Unread::Failed(error)),
            None => Ok(sent.text),
        },
    }
}

fn read(text: &str, count: usize) -> Result<Vec<Vec<f32>>, LlmError> {
    let Vectors { mut data } = serde_json::from_str(text).map_err(LlmError::InvalidOutput)?;
    data.sort_by_key(|vector| vector.index);
    let size = data.first().map_or(0, |vector| vector.embedding.len());
    let is_whole = data.len() == count
        && size > 0
        && data.iter().enumerate().all(|(place, vector)| {
            let numbers = &vector.embedding;
            // A vector without a direction is close to nothing.
            vector.index == place
                && numbers.len() == size
                && numbers.iter().all(|number| number.is_finite())
                && numbers.iter().any(|number| *number != 0.0)
        });
    if !is_whole {
        return Err(LlmError::Incomplete {
            reason: "not every text has a usable vector".to_owned(),
        });
    }
    Ok(data.into_iter().map(|vector| vector.embedding).collect())
}

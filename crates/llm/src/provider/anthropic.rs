use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Unread};
use crate::client::{Prompt, Usage};
use crate::error::LlmError;
use crate::schema::split_optional_names;

pub(super) fn body(model: &str, prompt: &Prompt<'_>, mut schema: Value) -> Value {
    split_optional_names(&mut schema);
    json!({
        "model": model,
        "max_tokens": prompt.max_output_tokens,
        "system": prompt.system,
        "messages": [{"role": "user", "content": prompt.user}],
        "output_config": {"format": {"type": "json_schema", "schema": schema}},
    })
}

pub(super) fn read(text: &str) -> Result<Answer, Unread> {
    let reply: Reply = serde_json::from_str(text)?;
    let reason = reply.stop_reason.unwrap_or_default();
    let text = match reason.as_str() {
        // Thinking and progress notes may come before the answer.
        "end_turn" => Ok(reply
            .content
            .into_iter()
            .rfind(|block| block.kind == "text")
            .map(|block| block.text)
            .unwrap_or_default()),
        "refusal" => Err(LlmError::Refused {
            reason: reply
                .stop_details
                .and_then(|details| details.explanation.or(details.category))
                .unwrap_or_else(|| "no details given".to_owned()),
        }),
        "schema_enforcement_failed" => Err(LlmError::SchemaNotFollowed),
        _ => Err(LlmError::Incomplete { reason }),
    };
    Ok(Answer {
        text: text.map_err(Unread::Failed),
        usage: reply.usage.count(),
    })
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    content: Vec<Block>,
    stop_reason: Option<String>,
    stop_details: Option<StopDetails>,
    #[serde(default)]
    usage: ReplyUsage,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct StopDetails {
    category: Option<String>,
    explanation: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReplyUsage {
    /// Leaves out what was read from the cache or written to it.
    input_tokens: u64,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    /// Includes the thinking.
    output_tokens: u64,
    output_tokens_details: Option<OutputDetails>,
}

impl ReplyUsage {
    fn count(self) -> Usage {
        let cached = self.cache_read_input_tokens.unwrap_or_default();
        let written = self.cache_creation_input_tokens.unwrap_or_default();
        Usage {
            input_tokens: self.input_tokens + cached + written,
            cached_tokens: cached,
            cache_write_tokens: written,
            output_tokens: self.output_tokens,
            thinking_tokens: self
                .output_tokens_details
                .and_then(|details| details.thinking_tokens),
            ..Usage::of_unpriced_call()
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OutputDetails {
    thinking_tokens: Option<u64>,
}

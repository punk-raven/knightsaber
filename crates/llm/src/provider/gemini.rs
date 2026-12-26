use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Unread};
use crate::client::{Prompt, Usage};
use crate::error::LlmError;

pub(super) fn body(model: &str, prompt: &Prompt<'_>, schema: Value) -> Value {
    json!({
        "model": model,
        "system_instruction": prompt.system,
        "input": prompt.user,
        "generation_config": {"max_output_tokens": prompt.max_output_tokens},
        "response_format": {
            "type": "text",
            "mime_type": "application/json",
            "schema": schema,
        },
        // Google keeps the prompt and answer for weeks unless told not to.
        "store": false,
        // No prompt is sent twice, and from 12 January 2027 Gemini 4 bills what it writes to its
        // cache at 1.25 times the price.
        "cache_control": {"mode": "off"},
    })
}

pub(super) fn read(text: &str) -> Result<Answer, Unread> {
    let reply: Reply = serde_json::from_str(text)?;
    let text = if reply.status == "completed" {
        Ok(reply
            .steps
            .into_iter()
            .filter(|step| step.kind == "model_output")
            .flat_map(|step| step.content)
            .map(|content| content.text)
            .collect())
    } else {
        Err(Unread::Failed(LlmError::Incomplete {
            reason: reply.status,
        }))
    };
    let usage = reply.usage;
    Ok(Answer {
        text,
        usage: Usage {
            input_tokens: usage.total_input_tokens,
            cached_tokens: usage.total_cached_tokens,
            // Thinking is billed as output but counted apart.
            output_tokens: usage.total_output_tokens
                + usage.total_thought_tokens.unwrap_or_default(),
            thinking_tokens: usage.total_thought_tokens,
            ..Usage::of_unpriced_call()
        },
    })
}

#[derive(Deserialize)]
struct Reply {
    status: String,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    usage: ReplyUsage,
}

#[derive(Deserialize)]
struct Step {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    content: Vec<Content>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReplyUsage {
    total_input_tokens: u64,
    total_cached_tokens: u64,
    total_output_tokens: u64,
    total_thought_tokens: Option<u64>,
}

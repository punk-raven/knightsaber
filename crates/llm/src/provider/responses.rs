//! OpenAI's Responses format, which other makers speak too.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Rejection, Unread, whole_output};
use crate::client::{Prompt, Usage};
use crate::error::LlmError;

pub(crate) struct Style {
    /// Whether it keeps answers unless told not to.
    pub stores: bool,
    /// The first version of the models that bill what they write to their cache. A whole prompt is
    /// hardly ever read again, only the instructions at its start. Older ones do not know the
    /// setting.
    pub bills_cache_writes_from: Option<(u32, u32)>,
}

/// The first GPT that bills what it writes to its cache.
pub(super) const GPT_BILLS_CACHE_WRITES_FROM: (u32, u32) = (5, 6);

pub(super) fn body(style: &Style, model: &str, prompt: &Prompt<'_>, schema: Value) -> Value {
    let mut body = json!({
        "model": model,
        "instructions": prompt.system,
        "input": prompt.user,
        "max_output_tokens": prompt.max_output_tokens,
        "text": {
            "format": {"type": "json_schema", "name": "answer", "strict": true, "schema": schema},
        },
    });
    if style.stores {
        body["store"] = json!(false);
    }
    let version = gpt_version(model);
    if style
        .bills_cache_writes_from
        .is_some_and(|first| version >= Some(first))
    {
        // Without any marked place, this mode neither writes nor reads. `instructions` cannot be
        // marked.
        body["prompt_cache_options"] = json!({"mode": "explicit"});
    }
    body
}

/// Reads the version in a name such as `gpt-6.2-sol`.
pub(super) fn gpt_version(model: &str) -> Option<(u32, u32)> {
    let version = model.strip_prefix("gpt-")?.split('-').next()?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((major.parse().ok()?, minor.parse().ok()?))
}

pub(super) fn read(text: &str) -> Result<Answer, Unread> {
    let reply: Reply = serde_json::from_str(text)?;
    if !reply.error.is_null() {
        return Err(Unread::Rejected(Rejection::inside(&reply.error)));
    }
    let usage = reply.usage.count();
    let reason = reply.incomplete_details.and_then(|details| details.reason);
    let text = match (reply.status.as_str(), reason.as_deref()) {
        ("completed", _) => written(reply.output),
        (_, Some("content_filter")) => Err(LlmError::Refused {
            reason: "content_filter".to_owned(),
        }),
        _ => Err(LlmError::Incomplete {
            reason: reason.unwrap_or(reply.status),
        }),
    };
    Ok(Answer {
        text: text.map_err(Unread::Failed),
        usage,
    })
}

fn written(output: Vec<Item>) -> Result<String, LlmError> {
    let messages = output.into_iter().filter(|item| item.kind == "message");
    let mut text = String::new();
    for part in messages.flat_map(|message| message.content) {
        if let Some(reason) = part.refusal {
            return Err(LlmError::Refused { reason });
        }
        text.push_str(&part.text);
    }
    Ok(text)
}

#[derive(Deserialize)]
struct Reply {
    status: String,
    #[serde(default)]
    error: Value,
    incomplete_details: Option<IncompleteDetails>,
    #[serde(default)]
    output: Vec<Item>,
    #[serde(default)]
    usage: ReplyUsage,
}

#[derive(Deserialize)]
struct IncompleteDetails {
    reason: Option<String>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
    /// Thinking has parts of its own kind, which are skipped with it.
    #[serde(default, deserialize_with = "parts")]
    content: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(default)]
    text: String,
    refusal: Option<String>,
}

/// Leaves out what does not look like a part, because only messages have to be understood.
fn parts<'de, D: serde::Deserializer<'de>>(source: D) -> Result<Vec<Part>, D::Error> {
    let Value::Array(items) = Value::deserialize(source)? else {
        return Ok(Vec::new());
    };
    let parts = items.into_iter().map(serde_json::from_value);
    Ok(parts.filter_map(Result::ok).collect())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReplyUsage {
    /// Includes what was read from the cache or written to it.
    input_tokens: u64,
    input_tokens_details: Option<InputDetails>,
    output_tokens: u64,
    output_tokens_details: Option<OutputDetails>,
    total_tokens: Option<u64>,
    /// xAI says what a call cost, in ten-billionths of a dollar.
    cost_in_usd_ticks: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InputDetails {
    cached_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OutputDetails {
    reasoning_tokens: Option<u64>,
}

impl ReplyUsage {
    fn count(self) -> Usage {
        let input = self.input_tokens_details.unwrap_or_default();
        let output = self.output_tokens_details.unwrap_or_default();
        let thinking = output.reasoning_tokens;
        let output = whole_output(
            self.input_tokens,
            self.output_tokens,
            thinking,
            self.total_tokens,
        );
        Usage {
            input_tokens: self.input_tokens,
            cached_tokens: input.cached_tokens.unwrap_or_default(),
            cache_write_tokens: input.cache_write_tokens.unwrap_or_default(),
            output_tokens: output,
            thinking_tokens: thinking,
            ..Usage::of_call(self.cost_in_usd_ticks.map(|ticks| ticks / 1e10))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_names() {
        assert_eq!(gpt_version("gpt-6.2-sol"), Some((6, 2)));
        assert_eq!(gpt_version("gpt-6-luna"), Some((6, 0)));
        assert_eq!(gpt_version("gpt-4o"), None);
        assert_eq!(gpt_version("o9"), None);
        assert!(gpt_version("gpt-5.5") < Some((5, 6)));
    }
}

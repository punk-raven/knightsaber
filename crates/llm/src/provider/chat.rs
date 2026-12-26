//! The chat completions format, which nearly every platform and own server speaks.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Answer, Rejection, Reply, Unread, whole_output};
use crate::client::{Prompt, Usage};
use crate::error::LlmError;

/// Text and code have about three or four bytes for a token. A server that counts far fewer tokens
/// than that has cut the prompt.
const MOST_BYTES_FOR_A_TOKEN: usize = 8;
const LONG_PROMPT_BYTES: usize = 16 * 1024;

pub(crate) struct Style {
    /// The field that limits the output.
    pub limit_field: &'static str,
    /// Adds the fields that only this provider knows.
    pub add_fields: Option<fn(&mut Map<String, Value>)>,
    /// Whether the schema also has to be in the prompt.
    pub repeats_schema: bool,
    /// Whether it lets another model answer in place of a retired one.
    pub can_replace_model: bool,
    /// Whether it writes 0 for thinking that it knows nothing about.
    pub hides_unknown_thinking: bool,
    /// Whether it may cut a long prompt without a word.
    pub can_cut_prompt: bool,
}

pub(super) const PLAIN: Style = Style {
    limit_field: "max_tokens",
    add_fields: None,
    repeats_schema: false,
    can_replace_model: false,
    hides_unknown_thinking: false,
    can_cut_prompt: false,
};

pub(super) fn body(style: &Style, model: &str, prompt: &Prompt<'_>, schema: Value) -> Value {
    let system = if style.repeats_schema {
        format!(
            "{}\n\nAnswer with JSON that follows this schema:\n{schema}",
            prompt.system
        )
    } else {
        prompt.system.to_owned()
    };
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert(
        "messages".into(),
        json!([
            {"role": "system", "content": system},
            {"role": "user", "content": prompt.user},
        ]),
    );
    body.insert(style.limit_field.into(), json!(prompt.max_output_tokens));
    body.insert(
        "response_format".into(),
        json!({
            "type": "json_schema",
            "json_schema": {"name": "answer", "strict": true, "schema": schema},
        }),
    );
    if let Some(add_fields) = style.add_fields {
        add_fields(&mut body);
    }
    Value::Object(body)
}

pub(super) fn read(style: &Style, reply: &Reply<'_>) -> Result<Answer, Unread> {
    let body: Body = serde_json::from_str(reply.text)?;
    if !body.error.is_null() {
        return Err(Unread::Rejected(Rejection::inside(&body.error)));
    }
    let mut choices = body.choices.into_iter();
    let Some(choice) = choices.next() else {
        return Err(Unread::Failed(LlmError::Incomplete {
            reason: "no answer".into(),
        }));
    };
    let counted = body.usage.unwrap_or_default();
    let from_header = reply.headers.get("x-litellm-response-cost");
    let from_header = from_header.and_then(|cost| cost.to_str().ok()?.parse().ok());
    let through_vercel = &choice.message.provider_metadata["gateway"]["gatewayCost"];
    let cost = [counted.charged(), from_header, dollars(through_vercel)]
        .into_iter()
        .flatten()
        .filter(|cost: &f64| cost.is_finite() && *cost >= 0.0)
        .reduce(f64::max);
    let mut thinking = counted.completion_tokens_details.reasoning_tokens;
    if style.hides_unknown_thinking {
        thinking.take_if(|thinking| *thinking == 0);
    }
    let input = &counted.prompt_tokens_details;
    let usage = Usage {
        input_tokens: counted.prompt_tokens,
        cached_tokens: input
            .cached_tokens
            .or(counted.cached_tokens)
            .unwrap_or_default(),
        cache_write_tokens: input.cache_write_tokens.unwrap_or_default(),
        output_tokens: whole_output(
            counted.prompt_tokens,
            counted.completion_tokens,
            thinking,
            counted.total_tokens,
        ),
        thinking_tokens: thinking,
        ..Usage::of_call(cost)
    };

    let is_replaced = style.can_replace_model
        && body
            .model
            .as_deref()
            .is_some_and(|model| model != reply.model);
    let is_cut = style.can_cut_prompt
        && reply.sent_bytes >= LONG_PROMPT_BYTES
        && (1..reply.sent_bytes / MOST_BYTES_FOR_A_TOKEN)
            .contains(&usize::try_from(counted.prompt_tokens).unwrap_or(usize::MAX));
    let text = if !choice.error.is_null() {
        Err(Unread::Rejected(Rejection::inside(&choice.error)))
    } else if is_replaced {
        Err(Unread::Failed(LlmError::ModelReplaced {
            model: reply.model.to_owned(),
        }))
    } else if is_cut {
        // Smaller parts can still fit, which is what this error leads to.
        Err(Unread::Failed(LlmError::Incomplete {
            reason: "the server read only the start of the prompt, so raise its context length"
                .into(),
        }))
    } else {
        choice
            .message
            .text(choice.finish_reason.unwrap_or_default())
    };
    Ok(Answer { text, usage })
}

#[derive(Deserialize)]
struct Body {
    model: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<ReplyUsage>,
    #[serde(default)]
    error: Value,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    message: Message,
    finish_reason: Option<String>,
    #[serde(default)]
    error: Value,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    content: Value,
    refusal: Option<String>,
    provider_metadata: Value,
}

impl Message {
    fn text(self, reason: String) -> Result<String, Unread> {
        if let Some(reason) = self.refusal.filter(|refusal| !refusal.is_empty()) {
            return Err(Unread::Failed(LlmError::Refused { reason }));
        }
        match reason.as_str() {
            "stop" | "eos" => Ok(match self.content {
                Value::String(text) => text,
                // Thinking comes as parts of its own.
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect(),
                _ => String::new(),
            }),
            "content_filter" => Err(Unread::Failed(LlmError::Refused { reason })),
            _ => Err(Unread::Failed(LlmError::Incomplete { reason })),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReplyUsage {
    prompt_tokens: u64,
    completion_tokens: u64,
    total_tokens: Option<u64>,
    #[serde(deserialize_with = "or_default")]
    prompt_tokens_details: InputDetails,
    /// Where some models at Together put it.
    cached_tokens: Option<u64>,
    #[serde(deserialize_with = "or_default")]
    completion_tokens_details: OutputDetails,
    cost: Option<f64>,
    is_byok: bool,
    #[serde(deserialize_with = "or_default")]
    cost_details: CostDetails,
}

fn or_default<'de, D, T>(source: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::deserialize(source).map(Option::unwrap_or_default)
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

#[derive(Deserialize, Default)]
#[serde(default)]
struct CostDetails {
    upstream_inference_cost: Option<f64>,
}

impl ReplyUsage {
    /// With a provider key of your own at OpenRouter, the provider charges you on top of its fee.
    fn charged(&self) -> Option<f64> {
        if self.is_byok {
            Some(self.cost? + self.cost_details.upstream_inference_cost?)
        } else {
            self.cost
        }
    }
}

/// An amount that can come as a number or as a text.
fn dollars(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

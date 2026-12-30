//! What differs between the model APIs: a table with facts about each of them, and one file for
//! each format that they speak.

mod anthropic;
mod chat;
mod gemini;
mod registry;
mod rejection;
mod responses;

use reqwest::RequestBuilder;
use reqwest::header::HeaderMap;
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;

use crate::client::{Prompt, Usage};
use crate::error::LlmError;
use crate::gateway::GatewayGroup;
use crate::listing::{Endpoint, List};
use crate::retention::{Retention, ZeroRetention};

pub(crate) use registry::OWN_SERVER_ID;
pub(crate) use rejection::Rejection;

/// The facts about one provider.
pub(crate) struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub initials: &'static str,
    pub group: GatewayGroup,
    pub warning: Option<&'static str>,
    pub key_variable: &'static str,
    pub base_url: &'static str,
    /// Takes the key instead of the usual `Authorization` header.
    pub key_header: Option<&'static str>,
    pub headers: &'static [(&'static str, &'static str)],
    pub format: Format,
    /// What its errors mean where the status alone does not tell.
    pub rules: &'static [rejection::Rule],
    /// Proves the key. Without one, reading the lists proves it.
    pub key_check: Option<Endpoint>,
    /// All of them together describe the models. The first one names those that exist.
    pub lists: &'static [List],
    /// The name in the price catalog.
    pub catalog_id: Option<&'static str>,
    /// Whether it turns texts into vectors in the format of OpenAI, which most have taken over.
    pub has_embeddings: bool,
    pub zero_retention: ZeroRetention,
}

pub(crate) enum Format {
    /// Claude's own.
    Messages,
    /// Gemini's own.
    Interactions,
    Responses(responses::Style),
    Chat(chat::Style),
}

impl Provider {
    /// Adds the headers that every request needs, and the key in `key_header` or the usual one.
    pub fn authorize(
        &self,
        mut request: RequestBuilder,
        key: Option<&SecretString>,
        key_header: Option<&str>,
    ) -> RequestBuilder {
        for (name, value) in self.headers {
            request = request.header(*name, *value);
        }
        match (key, key_header) {
            (Some(key), Some(header)) => request.header(header, key.expose_secret()),
            (Some(key), None) => request.bearer_auth(key.expose_secret()),
            (None, _) => request,
        }
    }

    pub fn path(&self) -> &'static str {
        match self.format {
            Format::Messages => "/messages",
            Format::Interactions => "/interactions",
            Format::Responses(_) => "/responses",
            Format::Chat(_) => "/chat/completions",
        }
    }

    pub fn body(
        &self,
        model: &str,
        prompt: &Prompt<'_>,
        schema: Value,
        retention: &Retention,
    ) -> Value {
        let mut body = match &self.format {
            Format::Messages => anthropic::body(model, prompt, schema),
            Format::Interactions => gemini::body(model, prompt, schema),
            Format::Responses(style) => responses::body(style, model, prompt, schema),
            Format::Chat(style) => chat::body(style, model, prompt, schema),
        };
        retention.demand(&mut body);
        body
    }

    /// Takes the answer out of a successful response.
    pub fn read(&self, reply: &Reply<'_>) -> Result<Answer, Unread> {
        match &self.format {
            Format::Messages => anthropic::read(reply.text),
            Format::Interactions => gemini::read(reply.text),
            Format::Responses(_) => responses::read(reply.text),
            Format::Chat(style) => chat::read(style, reply),
        }
    }
}

/// A successful response and what was asked.
pub(crate) struct Reply<'a> {
    pub model: &'a str,
    pub sent_bytes: usize,
    pub headers: &'a HeaderMap,
    pub text: &'a str,
}

/// The JSON text a model wrote, before it is parsed. An answer without it still has to be paid.
pub(crate) struct Answer {
    pub text: Result<String, Unread>,
    pub usage: Usage,
}

/// Why a successful response holds no answer.
pub(crate) enum Unread {
    /// It reports an error after all.
    Rejected(Rejection),
    Failed(LlmError),
}

impl From<serde_json::Error> for Unread {
    fn from(error: serde_json::Error) -> Self {
        Self::Failed(LlmError::InvalidOutput(error))
    }
}

/// Everything that is billed as output. Some APIs count the thinking beside the answer, which shows
/// in the total or when there is more thinking than output.
fn whole_output(input: u64, output: u64, thinking: Option<u64>, total: Option<u64>) -> u64 {
    match thinking {
        Some(thinking)
            if thinking > output || (thinking > 0 && total == Some(input + output + thinking)) =>
        {
            output + thinking
        }
        _ => output,
    }
}

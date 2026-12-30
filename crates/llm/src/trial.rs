//! Tries out a model by its name, for servers whose list does not have it.

use schemars::JsonSchema;

use crate::call::{CallStep, Purpose};
use crate::client::{HttpClient, Prompt, Sent};
use crate::error::LlmError;
use crate::gateway::{Connection, GatewayConfig};
use crate::provider::{Answer, Reply, Unread};
use crate::retention::Retention;
use crate::schema::strict_schema;

/// Enough to see that the model answers.
const MAX_OUTPUT_TOKENS: u32 = 16;

#[derive(JsonSchema)]
#[expect(dead_code, reason = "only its schema is sent")]
struct Reaction {
    is_ready: bool,
}

impl HttpClient {
    /// Asks a model one short question in the form that reviews use. What it answers does not matter,
    /// and the answer may be cut off.
    ///
    /// # Errors
    ///
    /// Fails when the server refuses the key, the model or the form of the question.
    pub async fn try_model(&self, connection: &Connection, model: &str) -> Result<(), LlmError> {
        let provider = connection.kind.provider();
        let gateway = GatewayConfig {
            connection: connection.clone(),
            model: model.to_owned(),
            price: None,
            max_output_tokens: None,
            context: None,
            // Nothing in the question is worth a promise.
            retention: Retention::Any,
        };
        let prompt = Prompt {
            purpose: Purpose::of(CallStep::Find),
            system: "This only tests the connection.",
            user: "Say that you are ready.",
            max_output_tokens: MAX_OUTPUT_TOKENS,
        };
        let schema = strict_schema::<Reaction>();
        let body = provider
            .body(model, &prompt, schema, &gateway.retention)
            .to_string();
        let sent_bytes = body.len();
        let Sent { headers, text, .. } = self.post(&gateway, provider.path(), body).await?;
        let reply = Reply {
            model,
            sent_bytes,
            headers: &headers,
            text: &text,
        };
        match provider.read(&reply) {
            Err(unread)
            | Ok(Answer {
                text: Err(unread @ Unread::Rejected(_)),
                ..
            }) => Err(gateway.explain(unread)),
            Ok(_) => Ok(()),
        }
    }
}

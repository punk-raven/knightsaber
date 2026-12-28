//! Finds out how much a model on an own server reads at once. Such servers often start with far less
//! than the model could, and some cut a longer prompt without a word.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::timeout;

use crate::client::{HttpClient, ModelClient};
use crate::gateway::{Connection, GatewayKind};
use crate::listing::{Endpoint, Shape};

/// A server that is there answers these at once.
const MAX_WAIT: Duration = Duration::from_secs(10);
/// Large models take minutes to load.
const MAX_LOAD: Duration = Duration::from_secs(240);

/// What is known about own servers during one piece of work, by address and model.
#[derive(Debug, Default)]
pub struct Windows(HashMap<(String, String), Option<u32>>);

impl ModelClient {
    /// How many tokens the first choice reads and writes together, where it is known.
    #[must_use]
    pub fn window(&self) -> Option<u32> {
        self.gateways.first()?.context
    }

    /// Asks own servers how much their models read at once. Nothing is lost when they do not say.
    pub async fn measure(&mut self, known: &mut Windows) {
        for gateway in &mut self.gateways {
            let connection = &gateway.connection;
            if connection.kind != GatewayKind::OwnServer {
                continue;
            }
            let key = (connection.base_url.clone(), gateway.model.clone());
            let window = match known.0.get(&key) {
                Some(window) => *window,
                None => {
                    let window = self.http.window(connection, &gateway.model).await;
                    tracing::info!(model = gateway.model, ?window, "measured an own server");
                    known.0.insert(key, window);
                    window
                }
            };
            gateway.context = window.or(gateway.context);
        }
    }
}

impl HttpClient {
    /// Of several numbers the smallest counts, because a proxy can pass on what the model could read.
    async fn window(&self, connection: &Connection, model: &str) -> Option<u32> {
        let windows = tokio::join!(
            self.listed_window(connection, model),
            self.window_of_llama(connection),
            self.window_of_ollama(connection, model),
            self.window_of_lm_studio(connection, model),
        );
        let windows = [windows.0, windows.1, windows.2, windows.3].into_iter();
        let smallest = windows.flatten().filter(|window| *window > 0).min()?;
        Some(u32::try_from(smallest).unwrap_or(u32::MAX))
    }

    async fn peek(&self, connection: &Connection, endpoint: Endpoint) -> Option<Value> {
        let asked = self.ask(connection, endpoint, &[]);
        timeout(MAX_WAIT, asked).await.ok()?.ok()
    }

    /// vLLM and others name it in the list of models.
    async fn listed_window(&self, connection: &Connection, model: &str) -> Option<u64> {
        let list = self.peek(connection, Endpoint::Base("/models")).await?;
        let entry = named(&list["data"], "id", model)?;
        Shape::OwnServer.model(entry)?.context
    }

    async fn window_of_llama(&self, connection: &Connection) -> Option<u64> {
        let props = self.peek(connection, Endpoint::Host("/props")).await?;
        props["default_generation_settings"]["n_ctx"].as_u64()
    }

    /// Ollama decides it when it loads a model, so it is loaded first. The review needs it anyway.
    async fn window_of_ollama(&self, connection: &Connection, model: &str) -> Option<u64> {
        let running = Endpoint::Host("/api/ps");
        let of = |list: &Value| named(&list["models"], "name", model)?["context_length"].as_u64();
        let list = self.peek(connection, running).await?;
        if !list["models"].is_array() {
            return None;
        }
        if let Some(window) = of(&list) {
            return Some(window);
        }
        self.load(connection, model).await?;
        of(&self.peek(connection, running).await?)
    }

    async fn load(&self, connection: &Connection, model: &str) -> Option<()> {
        let url = Endpoint::Host("/api/generate").on(&connection.base_url);
        let request = self.request(reqwest::Method::POST, url.ok()?).ok()?;
        let request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(json!({"model": model, "stream": false}).to_string())
            .timeout(MAX_LOAD);
        let provider = connection.kind.provider();
        let request = provider.authorize(request, connection.api_key.as_ref());
        let answer = request.send().await.ok()?;
        answer.status().is_success().then_some(())
    }

    async fn window_of_lm_studio(&self, connection: &Connection, model: &str) -> Option<u64> {
        let models = Endpoint::Host("/api/v0/models");
        let list = self.peek(connection, models).await?;
        named(&list["data"], "id", model)?["loaded_context_length"].as_u64()
    }
}

/// The entry of a model. Ollama adds a tag to a name that has none.
fn named<'a>(list: &'a Value, field: &str, model: &str) -> Option<&'a Value> {
    let is_it = |entry: &&Value| {
        let name = entry[field].as_str().unwrap_or_default();
        name == model || name.strip_suffix(":latest") == Some(model)
    };
    list.as_array()?.iter().find(is_it)
}

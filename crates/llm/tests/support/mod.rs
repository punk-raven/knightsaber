#![allow(dead_code, reason = "each test uses a part of it")]

use std::time::Duration;

use knightsaber_llm::{
    CallStep, Connection, GatewayConfig, GatewayKind, HttpClient, ModelClient, Price, Prompt,
    Purpose, Retention,
};
use schemars::JsonSchema;
use serde::Deserialize;
use wiremock::MockServer;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Answer {
    pub word: String,
}

pub const PROMPT: Prompt<'static> = Prompt {
    purpose: Purpose::of(CallStep::Find),
    system: "system",
    user: "user",
    max_output_tokens: 100,
};

pub fn connection(kind: GatewayKind, server: &MockServer) -> Connection {
    Connection {
        kind,
        base_url: server.uri(),
        api_key: Some("test-key".into()),
    }
}

pub fn gateway(kind: GatewayKind, server: &MockServer) -> GatewayConfig {
    gateway_for("vendor/model", kind, server)
}

pub fn gateway_for(model: &str, kind: GatewayKind, server: &MockServer) -> GatewayConfig {
    GatewayConfig {
        connection: connection(kind, server),
        model: model.into(),
        price: Price::of(model),
        max_output_tokens: None,
        context: None,
        retention: Retention::Any,
    }
}

pub fn client(gateways: Vec<GatewayConfig>) -> ModelClient {
    ModelClient::new(HttpClient::new().unwrap(), gateways)
        .with_retry_delay(Duration::from_millis(1))
}

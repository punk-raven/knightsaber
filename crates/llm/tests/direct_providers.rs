#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod support;

use knightsaber_llm::{GatewayKind, LlmError, strict_schema};
use serde_json::{Value, json};
use support::{Answer, PROMPT, client, gateway};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn claude(stop_reason: &str, text: &str) -> Value {
    json!({
        "content": [
            {"type": "thinking", "thinking": ""},
            {"type": "text", "text": "Let me look."},
            {"type": "text", "text": text},
        ],
        "stop_reason": stop_reason,
        "stop_details": null,
        "usage": {"input_tokens": 7, "output_tokens": 3},
    })
}

fn gemini(status: &str, text: &str) -> Value {
    json!({
        "status": status,
        "steps": [
            {"type": "thought", "signature": "x"},
            {"type": "model_output", "content": [{"type": "text", "text": text}]},
        ],
        "usage": {"total_input_tokens": 7, "total_output_tokens": 1, "total_thought_tokens": 2},
    })
}

async fn answers(server: &MockServer, status: u16, body: Value, times: u64) {
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .expect(times)
        .mount(server)
        .await;
}

async fn error_from(kind: GatewayKind, status: u16, body: Value, calls: u64) -> LlmError {
    let server = MockServer::start().await;
    answers(&server, status, body, calls).await;
    client(vec![gateway(kind, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap_err()
}

#[tokio::test]
async fn claude_gets_the_strict_schema_and_reports_unknown_cost() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/messages"))
        .and(header("authorization", "Bearer test-key"))
        .and(header("anthropic-version", "2026-10-21"))
        .and(body_json(json!({
            "model": "vendor/model",
            "max_tokens": 100,
            "system": "system",
            "messages": [{"role": "user", "content": "user"}],
            "output_config": {
                "format": {"type": "json_schema", "schema": strict_schema::<Answer>()},
            },
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(claude("end_turn", r#"{"word":"ok"}"#)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let completion = client(vec![gateway(GatewayKind::Anthropic, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(completion.output.word, "ok");
    assert_eq!(completion.gateway, GatewayKind::Anthropic);
    let usage = completion.usage;
    assert_eq!((usage.input_tokens, usage.output_tokens), (7, 3));
    assert_eq!(usage.unpriced_calls, 1);
}

#[tokio::test]
async fn gemini_gets_the_strict_schema_and_is_told_not_to_store_anything() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/interactions"))
        .and(header("x-goog-api-key", "test-key"))
        .and(body_json(json!({
            "model": "vendor/model",
            "system_instruction": "system",
            "input": "user",
            "generation_config": {"max_output_tokens": 100},
            "response_format": {
                "type": "text",
                "mime_type": "application/json",
                "schema": strict_schema::<Answer>(),
            },
            "store": false,
            "cache_control": {"mode": "off"},
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(gemini("completed", r#"{"word":"ok"}"#)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let completion = client(vec![gateway(GatewayKind::Gemini, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(completion.output.word, "ok");
    assert_eq!(completion.gateway, GatewayKind::Gemini);
    let usage = completion.usage;
    assert_eq!((usage.input_tokens, usage.output_tokens), (7, 3));
    assert_eq!(usage.unpriced_calls, 1);
}

#[tokio::test]
async fn refusals_are_reported_without_retrying() {
    let mut declined = claude("refusal", "I cannot");
    declined["stop_details"] =
        json!({"type": "refusal", "category": "cyber", "explanation": "too risky"});
    let error = error_from(GatewayKind::Anthropic, 200, declined, 1).await;
    assert!(matches!(error, LlmError::Refused { reason } if reason == "too risky"));

    let blocked = json!({"error": {"code": "safety", "message": "blocked"}});
    let error = error_from(GatewayKind::Gemini, 400, blocked, 1).await;
    assert!(matches!(error, LlmError::Refused { reason } if reason == "blocked"));
}

#[tokio::test]
async fn cut_off_answers_are_errors() {
    for (kind, body, expected) in [
        (
            GatewayKind::Anthropic,
            claude("max_tokens", "{\"wo"),
            "max_tokens",
        ),
        (
            GatewayKind::Gemini,
            gemini("incomplete", "{\"wo"),
            "incomplete",
        ),
    ] {
        let error = error_from(kind, 200, body, 1).await;
        assert!(matches!(error, LlmError::Incomplete { reason } if reason == expected));
    }
}

#[tokio::test]
async fn an_answer_outside_the_schema_is_asked_for_again() {
    let error = error_from(
        GatewayKind::Anthropic,
        200,
        claude("schema_enforcement_failed", ""),
        3,
    )
    .await;
    assert!(matches!(error, LlmError::SchemaNotFollowed));
}

#[tokio::test]
async fn rate_limits_and_overload_are_retried() {
    for (kind, overloaded, body) in [
        (
            GatewayKind::Anthropic,
            529,
            claude("end_turn", r#"{"word":"third"}"#),
        ),
        (
            GatewayKind::Gemini,
            503,
            gemini("completed", r#"{"word":"third"}"#),
        ),
    ] {
        let server = MockServer::start().await;
        for status in [429, overloaded] {
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).insert_header("retry-after", "0"))
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        answers(&server, 200, body, 1).await;

        let completion = client(vec![gateway(kind, &server)])
            .complete::<Answer>(&PROMPT)
            .await
            .unwrap();
        assert_eq!(completion.output.word, "third");
    }
}

#[tokio::test]
async fn a_long_rate_limit_moves_straight_to_the_backup() {
    let limited = MockServer::start().await;
    let backup = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "3600"))
        .expect(1)
        .mount(&limited)
        .await;
    answers(&backup, 200, gemini("completed", r#"{"word":"backup"}"#), 1).await;

    let completion = client(vec![
        gateway(GatewayKind::Anthropic, &limited),
        gateway(GatewayKind::Gemini, &backup),
    ])
    .complete::<Answer>(&PROMPT)
    .await
    .unwrap();
    assert_eq!(completion.output.word, "backup");
    assert_eq!(completion.gateway, GatewayKind::Gemini);
}

#[tokio::test]
async fn the_backup_answers_what_the_primary_refuses() {
    let primary = MockServer::start().await;
    let backup = MockServer::start().await;
    let blocked = json!({"error": {"code": "prohibited_content", "message": "Input blocked: x"}});
    answers(&primary, 400, blocked, 1).await;
    answers(&backup, 200, claude("end_turn", r#"{"word":"ok"}"#), 1).await;

    let completion = client(vec![
        gateway(GatewayKind::Gemini, &primary),
        gateway(GatewayKind::Anthropic, &backup),
    ])
    .complete::<Answer>(&PROMPT)
    .await
    .unwrap();
    assert_eq!(completion.gateway, GatewayKind::Anthropic);
}

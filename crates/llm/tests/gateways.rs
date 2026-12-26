#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod support;

use knightsaber_llm::{GatewayKind, LlmError};
use serde_json::{Value, json};
use support::{Answer, PROMPT, client, gateway};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn answer(content: &str) -> Value {
    json!({
        "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3, "cost": 0.25},
    })
}

#[tokio::test]
async fn every_openrouter_request_refuses_training_on_prompts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("authorization", "Bearer test-key"))
        .and(body_partial_json(json!({
            "provider": {"data_collection": "deny", "require_parameters": true},
            "response_format": {"json_schema": {"strict": true}},
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer(r#"{"word":"ok"}"#)))
        .expect(1)
        .mount(&server)
        .await;

    let completion = client(vec![gateway(GatewayKind::OpenRouter, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(completion.output.word, "ok");
    assert_eq!(completion.usage.input_tokens, 7);
    assert_eq!(completion.usage.cost_usd, 0.25);
}

#[tokio::test]
async fn retries_rate_limits_and_malformed_answers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer("not json")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer(r#"{"word":"third"}"#)))
        .mount(&server)
        .await;

    let completion = client(vec![gateway(GatewayKind::OpenRouter, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(completion.output.word, "third");
}

#[tokio::test]
async fn a_model_without_an_endpoint_fails_without_retrying() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(404).set_body_json(
            json!({"error": {"code": 404, "message": "No endpoints found matching your data policy"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(vec![gateway(GatewayKind::OpenRouter, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::ModelUnavailable { .. }));
}

#[tokio::test]
async fn a_cut_off_answer_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "{\"wo"}, "finish_reason": "length"}],
        })))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(vec![gateway(GatewayKind::OpenRouter, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::Incomplete { reason } if reason == "length"));
}

#[tokio::test]
async fn mesh_requests_skip_the_response_cache_and_report_unknown_cost() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("x-mesh-version", "2026-11-12"))
        .and(body_partial_json(
            json!({"cache": false, "model": "vendor/model"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": r#"{"word":"ok"}"#}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3},
        })))
        .expect(1)
        .mount(&server)
        .await;

    let completion = client(vec![gateway(GatewayKind::MeshApi, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(completion.usage.unpriced_calls, 1);
}

#[tokio::test]
async fn the_second_gateway_answers_when_the_first_fails() {
    let first = MockServer::start().await;
    let second = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(402).set_body_json(
                json!({"error": {"code": "insufficient_balance", "message": "Top up"}}),
            ),
        )
        .expect(1)
        .mount(&first)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer(r#"{"word":"backup"}"#)))
        .expect(1)
        .mount(&second)
        .await;

    let completion = client(vec![
        gateway(GatewayKind::MeshApi, &first),
        gateway(GatewayKind::OpenRouter, &second),
    ])
    .complete::<Answer>(&PROMPT)
    .await
    .unwrap();
    assert_eq!(completion.output.word, "backup");
    assert_eq!(completion.gateway, GatewayKind::OpenRouter);
}

#[tokio::test]
async fn a_backup_with_a_lasting_problem_does_not_hide_a_passing_outage() {
    let (primary, backup) = (MockServer::start().await, MockServer::start().await);
    let gateways = || {
        vec![
            gateway(GatewayKind::OpenRouter, &primary),
            gateway(GatewayKind::MeshApi, &backup),
        ]
    };
    for status in [503, 402] {
        for (server, status) in [(&primary, status), (&backup, 401)] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status))
                .mount(server)
                .await;
        }

        let error = client(gateways())
            .complete::<Answer>(&PROMPT)
            .await
            .unwrap_err();

        assert!(error.can_recover(), "{error}");
    }
}

#[tokio::test]
async fn missing_credit_is_asked_for_again_only_when_the_gateway_names_a_time() {
    for (header, calls) in [(None, 1), (Some(("retry-after", "0")), 3)] {
        let server = MockServer::start().await;
        let mut refusal = ResponseTemplate::new(402)
            .set_body_json(json!({"error": {"code": 402, "message": "Insufficient credits"}}));
        if let Some((name, value)) = header {
            refusal = refusal.insert_header(name, value);
        }
        Mock::given(method("POST"))
            .respond_with(refusal)
            .expect(calls)
            .mount(&server)
            .await;

        let error = client(vec![gateway(GatewayKind::OpenRouter, &server)])
            .complete::<Answer>(&PROMPT)
            .await
            .unwrap_err();

        assert!(matches!(error, LlmError::OutOfCredit { .. }), "{error}");
        let text = error.to_string();
        assert!(text.starts_with("OpenRouter is out of credit"), "{text}");
    }
}

#[tokio::test]
async fn a_spent_openrouter_limit_is_missing_credit_and_other_refusals_last() {
    for (source, is_spent) in [
        (json!({"limit_source": "openrouter_key_limit"}), true),
        (json!({"limit_source": "openrouter_guardrail_budget"}), true),
        (json!({"limit_source": "openrouter_workspace_budget"}), true),
        (json!({"limit_source": "something_new"}), false),
        (json!({"reasons": ["violence"]}), false),
        (json!(null), false),
    ] {
        let server = MockServer::start().await;
        let message = "Budget limit exceeded (weekly limit).";
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "error": {"code": 403, "message": message, "metadata": source},
            })))
            .expect(1)
            .mount(&server)
            .await;
        let error = client(vec![gateway(GatewayKind::OpenRouter, &server)])
            .complete::<Answer>(&PROMPT)
            .await
            .unwrap_err();
        let is_credit = matches!(error, LlmError::OutOfCredit { .. });
        assert_eq!(is_credit, is_spent, "{source}: {error}");
        assert_eq!(error.can_recover(), is_spent);
    }
}

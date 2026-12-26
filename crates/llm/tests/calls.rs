#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

//! What is recorded about every call.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use knightsaber_llm::{
    CallId, CallLog, CallProblem, CallRecord, CallShare, CallStep, GatewayConfig, GatewayKind,
    LlmError, Pending, Prompt, Purpose, Usage,
};
use serde_json::{Value, json};
use support::{Answer, PROMPT, client, gateway, gateway_for};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Debug, Default)]
struct Log(Mutex<Vec<CallRecord>>);

impl CallLog for Log {
    fn record(&self, call: CallRecord) -> Pending<'_, Option<CallId>> {
        Box::pin(async move {
            let mut calls = self.0.lock().unwrap();
            calls.push(call);
            Some(CallId(calls.len() as i64))
        })
    }
}

/// Answers one request like this, and leaves later requests to later answers.
async fn then(server: &MockServer, status: u16, body: Value) {
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .up_to_n_times(1)
        .mount(server)
        .await;
}

async fn ask(gateways: Vec<GatewayConfig>) -> (Result<Option<CallId>, LlmError>, CallRecord) {
    let log = Arc::new(Log::default());
    let client = client(gateways).with_log(log.clone());
    let prompt = Prompt {
        purpose: Purpose::of(CallStep::Find).in_part(2),
        ..PROMPT
    };
    let answer = client.complete::<Answer>(&prompt).await;
    let mut calls = log.0.lock().unwrap();
    assert_eq!(calls.len(), 1, "one question is one record");
    let answer = answer.map(|completion| {
        assert_eq!(completion.output.word, "ok");
        completion.call
    });
    (answer, calls.remove(0))
}

fn chat(reason: &str, usage: Value) -> Value {
    json!({
        "choices": [{"message": {"content": r#"{"word":"ok"}"#}, "finish_reason": reason}],
        "usage": usage,
    })
}

#[tokio::test]
async fn thinking_is_counted_once_and_missing_when_the_provider_does_not_report_it() {
    let claude = |usage| {
        json!({
            "content": [{"type": "text", "text": r#"{"word":"ok"}"#}],
            "stop_reason": "end_turn", "usage": usage,
        })
    };
    let gemini = |usage| {
        let content = json!([{"type": "text", "text": r#"{"word":"ok"}"#}]);
        let steps = json!([{"type": "model_output", "content": content}]);
        json!({"status": "completed", "steps": steps, "usage": usage})
    };
    let chat = |completion: u64, details: Value| {
        let usage = json!({
            "prompt_tokens": 7, "completion_tokens": completion,
            "completion_tokens_details": details,
        });
        chat("stop", usage)
    };
    let open_router = GatewayKind::OpenRouter;
    let mesh = GatewayKind::MeshApi;
    for (kind, body, expected) in [
        // Claude and OpenRouter include the thinking in the output.
        (
            GatewayKind::Anthropic,
            claude(json!({
                "input_tokens": 7, "output_tokens": 30,
                "output_tokens_details": {"thinking_tokens": 20},
            })),
            (30, Some(20)),
        ),
        (
            GatewayKind::Anthropic,
            claude(json!({
                "input_tokens": 4, "cache_read_input_tokens": 2, "cache_creation_input_tokens": 1,
                "output_tokens": 30, "output_tokens_details": null,
            })),
            (30, None),
        ),
        (
            open_router,
            chat(30, json!({"reasoning_tokens": 20})),
            (30, Some(20)),
        ),
        (
            open_router,
            chat(30, json!({"reasoning_tokens": 0})),
            (30, Some(0)),
        ),
        (
            open_router,
            chat(30, json!({"reasoning_tokens": null})),
            (30, None),
        ),
        (open_router, chat(30, Value::Null), (30, None)),
        // Gemini counts the thinking beside the output.
        (
            GatewayKind::Gemini,
            gemini(json!({
                "total_input_tokens": 7, "total_output_tokens": 10, "total_thought_tokens": 20,
            })),
            (30, Some(20)),
        ),
        (
            GatewayKind::Gemini,
            gemini(json!({"total_input_tokens": 7, "total_output_tokens": 10})),
            (10, None),
        ),
        // MeshAPI follows the provider behind it, and writes 0 for what that does not report.
        (
            mesh,
            chat(30, json!({"reasoning_tokens": 20})),
            (30, Some(20)),
        ),
        (
            mesh,
            chat(10, json!({"reasoning_tokens": 20})),
            (30, Some(20)),
        ),
        (mesh, chat(30, json!({"reasoning_tokens": 0})), (30, None)),
    ] {
        let server = MockServer::start().await;
        then(&server, 200, body.clone()).await;
        let (answer, call) = ask(vec![gateway(kind, &server)]).await;
        assert_eq!(answer.unwrap(), Some(CallId(1)));
        let usage = call.usage();
        assert_eq!(usage.input_tokens, 7, "{kind}: {body}");
        assert_eq!(
            (usage.output_tokens, usage.thinking_tokens),
            expected,
            "{kind}: {body}"
        );
    }
}

#[tokio::test]
async fn an_answered_call_counts_the_attempts_that_failed_before_it() {
    let server = MockServer::start().await;
    then(&server, 429, json!({"error": {"message": "slow down"}})).await;
    let usage = |cost: f64| {
        json!({
            "prompt_tokens": 7, "completion_tokens": 3, "cost": cost,
            "completion_tokens_details": {"reasoning_tokens": 2},
        })
    };
    let mut odd = chat("stop", usage(0.5));
    odd["choices"][0]["message"]["content"] = "secret text".into();
    then(&server, 200, odd).await;
    then(&server, 200, chat("stop", usage(0.25))).await;

    let (answer, call) = ask(vec![gateway(GatewayKind::OpenRouter, &server)]).await;
    assert_eq!(answer.unwrap(), Some(CallId(1)));
    assert!(call.took > Duration::ZERO);
    let expected = CallRecord {
        purpose: Purpose::of(CallStep::Find)
            .in_part(2)
            .after(Some(CallProblem::RateLimited)),
        shares: vec![CallShare {
            gateway: GatewayKind::OpenRouter,
            model: "vendor/model".into(),
            turns: 3,
            usage: Usage {
                input_tokens: 14,
                output_tokens: 6,
                thinking_tokens: Some(4),
                cost_usd: 0.75,
                ..Usage::default()
            },
            cost_usd: 0.75,
            estimated_usd: 0.0,
            problem: None,
        }],
        took: call.took,
        problem: None,
    };
    assert_eq!(call, expected);
}

#[tokio::test]
async fn a_failed_call_is_recorded_with_its_cost_and_a_reason_that_quotes_nobody() {
    let server = MockServer::start().await;
    let usage = json!({"prompt_tokens": 7, "completion_tokens": 3, "cost": 0.25});
    then(&server, 200, chat("length", usage)).await;
    let (answer, call) = ask(vec![gateway(GatewayKind::OpenRouter, &server)]).await;
    assert!(answer.is_err());
    assert_eq!(call.problem, Some(CallProblem::CutOff));
    assert_eq!((call.turns(), call.cost_usd()), (1, 0.25));
    assert_eq!(call.purpose.asked_again, None);

    for (status, message, problem) in [
        (400, "bad", CallProblem::Rejected),
        (402, "pay", CallProblem::OutOfCredit),
        (401, "who?", CallProblem::KeyRefused),
        (404, "no such model", CallProblem::ModelUnavailable),
    ] {
        let server = MockServer::start().await;
        then(&server, status, json!({"error": {"message": message}})).await;
        let (_, call) = ask(vec![gateway(GatewayKind::OpenRouter, &server)]).await;
        assert_eq!((call.problem, call.cost_usd()), (Some(problem), 0.0));
        assert!(!format!("{call:?}").contains(message));
    }
}

#[tokio::test]
async fn a_backup_that_answers_is_named_and_the_first_problem_is_kept() {
    let (first, second) = (MockServer::start().await, MockServer::start().await);
    // The first one answers twice, but never in a way that helps, and wants money for it.
    let paid = json!({"prompt_tokens": 10, "completion_tokens": 4, "cost": 0.5});
    let mut useless = chat("stop", paid);
    useless["choices"][0]["message"]["content"] = "no JSON".into();
    then(&first, 503, json!({"error": {"message": "down"}})).await;
    then(&first, 200, useless.clone()).await;
    then(&first, 200, useless).await;
    let usage = json!({"input_tokens": 1_000_000, "output_tokens": 0});
    let body = json!({
        "content": [{"type": "text", "text": r#"{"word":"ok"}"#}],
        "stop_reason": "end_turn", "usage": usage,
    });
    then(&second, 200, body).await;
    let backup = gateway_for("claude-sonnet-5-6", GatewayKind::Anthropic, &second);
    let (answer, call) = ask(vec![gateway(GatewayKind::OpenRouter, &first), backup]).await;
    assert!(answer.is_ok());
    assert_eq!(call.purpose.asked_again, Some(CallProblem::ProviderError));
    let [failed, answered] = &call.shares[..] else {
        panic!("{call:?}");
    };
    // Each pays for its own attempts and is billed for its own tokens.
    assert_eq!((failed.gateway, failed.turns), (GatewayKind::OpenRouter, 3));
    assert_eq!(
        (failed.usage.input_tokens, failed.usage.output_tokens),
        (20, 8)
    );
    assert_eq!((failed.cost_usd, failed.estimated_usd), (1.0, 0.0));
    assert_eq!(failed.problem, Some(CallProblem::BadAnswer));
    assert_eq!(
        (answered.gateway, answered.model.as_str(), answered.turns),
        (GatewayKind::Anthropic, "claude-sonnet-5-6", 1)
    );
    // Claude does not report a price, so it comes from the price list.
    assert_eq!((answered.cost_usd, answered.estimated_usd), (2.0, 2.0));
    assert_eq!(
        (answered.usage.input_tokens, answered.problem),
        (1_000_000, None)
    );
    assert_eq!((call.turns(), call.cost_usd()), (4, 3.0));
}

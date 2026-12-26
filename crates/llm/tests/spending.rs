#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

//! What a budget is told about every request, because a wrong price lets a server overspend.

mod support;

use std::sync::{Arc, Mutex};

use knightsaber_llm::{
    Budget, Cost, GatewayConfig, GatewayKind, LlmError, Pending, PlannedCall, Price, ReservationId,
};
use serde_json::{Value, json};
use support::{Answer, PROMPT, client, gateway, gateway_for};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Allows a number of requests and writes down what they cost.
#[derive(Debug, Default)]
struct Ledger {
    allowed: usize,
    reserved: Mutex<Vec<f64>>,
    settled: Mutex<Vec<Cost>>,
}

impl Budget for Ledger {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            let mut reserved = self.reserved.lock().unwrap();
            if reserved.len() == self.allowed {
                return Err(LlmError::DailyLimit { limit_usd: 1.0 });
            }
            reserved.push(call.most_usd);
            Ok(ReservationId(0))
        })
    }

    fn settle(&self, _: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move { self.settled.lock().unwrap().push(cost) })
    }
}

async fn ask(ledger: &Arc<Ledger>, gateways: Vec<GatewayConfig>) -> Result<(), LlmError> {
    let client = client(gateways).with_budget(ledger.clone());
    let answer = client.complete::<Answer>(&PROMPT).await?;
    assert_eq!(answer.output.word, "ok");
    Ok(())
}

/// Sends one request that is answered like this and returns what was reserved and settled.
async fn price_of(model: &str, answer: ResponseTemplate) -> (f64, Cost) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer)
        .mount(&server)
        .await;
    let ledger = Arc::new(Ledger {
        allowed: 1,
        ..Ledger::default()
    });
    let gateway = gateway_for(model, GatewayKind::OpenRouter, &server);
    let _ = ask(&ledger, vec![gateway]).await;
    let settled = ledger.settled.lock().unwrap();
    assert_eq!(settled.len(), 1, "every reservation is settled once");
    (ledger.reserved.lock().unwrap()[0], settled[0])
}

fn answered(content: &str, reason: &str, usage: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": content}, "finish_reason": reason}],
        "usage": usage,
    }))
}

#[tokio::test]
async fn a_reported_price_counts_and_a_missing_one_is_never_zero() {
    let good = r#"{"word": "ok"}"#;
    let million = json!({"prompt_tokens": 1_000_000, "completion_tokens": 0});
    let with = |more: Value| {
        let mut usage = million.clone();
        let more = more.as_object().unwrap().clone();
        usage.as_object_mut().unwrap().extend(more);
        usage
    };
    let own_key = json!({
        "cost": 0.05, "is_byok": true, "cost_details": {"upstream_inference_cost": 0.5},
    });
    let own_key_without_price = json!({"cost": 0.05, "is_byok": true});
    for (model, reason, text, usage, expected) in [
        (
            "vendor/model",
            "stop",
            good,
            with(json!({"cost": 0.25})),
            (0.25, false),
        ),
        // An answer that cannot be used has to be paid too.
        (
            "vendor/model",
            "length",
            "",
            with(json!({"cost": 0.25})),
            (0.25, false),
        ),
        (
            "vendor/model",
            "stop",
            "odd",
            with(json!({"cost": 0.25})),
            (0.25, false),
        ),
        ("vendor/model", "stop", good, with(own_key), (0.55, false)),
        (
            "openai/gpt-6.2-sol",
            "stop",
            good,
            with(own_key_without_price),
            (2.0, true),
        ),
        (
            "openai/gpt-6.2-sol",
            "stop",
            good,
            million.clone(),
            (2.0, true),
        ),
        (
            "vendor/model",
            "stop",
            good,
            million.clone(),
            (Price::CAUTIOUS.rates.input, true),
        ),
        (
            "vendor/model",
            "stop",
            good,
            with(json!({"cost": -1.0})),
            (Price::CAUTIOUS.rates.input, true),
        ),
    ] {
        let (_, cost) = price_of(model, answered(text, reason, usage)).await;
        assert!((cost.usd - expected.0).abs() < 1e-9, "{model} {cost:?}");
        assert_eq!(cost.is_estimate, expected.1, "{model} {cost:?}");
    }
}

#[tokio::test]
async fn an_answer_without_any_usage_counts_as_the_most_it_can_cost() {
    let answers = [
        answered(r#"{"word": "ok"}"#, "stop", Value::Null),
        ResponseTemplate::new(200).set_body_string("not JSON"),
    ];
    for answer in answers {
        let (reserved, cost) = price_of("openai/gpt-6.2-sol", answer).await;
        // The prompt allows 100 tokens of output at 10 dollars a million.
        assert!((0.001..0.01).contains(&reserved), "{reserved}");
        assert_eq!(
            cost,
            Cost {
                usd: reserved,
                is_estimate: true
            }
        );
    }
}

#[tokio::test]
async fn a_refused_request_costs_nothing() {
    let refusal = json!({"error": {"code": 400, "message": "no"}});
    for refused in [
        ResponseTemplate::new(400).set_body_json(&refusal),
        ResponseTemplate::new(200).set_body_json(&refusal),
    ] {
        let (_, cost) = price_of("vendor/model", refused).await;
        assert_eq!(
            cost,
            Cost {
                usd: 0.0,
                is_estimate: false
            }
        );
    }
}

#[tokio::test]
async fn every_retry_is_reserved_and_a_reached_limit_is_not_passed_on_to_the_backup() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(2)
        .mount(&server)
        .await;
    let ledger = Arc::new(Ledger {
        allowed: 2,
        ..Ledger::default()
    });
    let gateways = [GatewayKind::OpenRouter, GatewayKind::MeshApi];
    let gateways = gateways.map(|kind| gateway(kind, &server)).to_vec();
    let error = ask(&ledger, gateways).await.unwrap_err();
    assert!(matches!(error, LlmError::DailyLimit { .. }), "{error}");
    assert_eq!(ledger.settled.lock().unwrap().len(), 2);
}

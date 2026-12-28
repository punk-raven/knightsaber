#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

//! Texts as vectors.

mod support;

use std::sync::Mutex;

use knightsaber_llm::{
    Budget, Cost, GatewayKind, HttpClient, LlmError, Pending, PlannedCall, Price, ReservationId,
    Retention,
};
use serde_json::{Value, json};
use support::gateway_for;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Debug, Default)]
struct Purse {
    limit_usd: f64,
    paid: Mutex<Vec<Cost>>,
}

impl Budget for Purse {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        let limit_usd = self.limit_usd;
        Box::pin(async move {
            if call.most_usd > limit_usd {
                return Err(LlmError::DailyLimit { limit_usd });
            }
            Ok(ReservationId(1))
        })
    }

    fn settle(&self, _: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move { self.paid.lock().unwrap().push(cost) })
    }
}

const MODEL: &str = "text-embedding-3-small";

async fn embed(
    status: u16,
    answer: Value,
    limit_usd: f64,
) -> (Result<Vec<Vec<f32>>, LlmError>, Vec<Cost>, usize) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/embeddings"))
        .and(header("authorization", "Bearer test-key"))
        .and(body_partial_json(
            json!({"model": MODEL, "input": ["one", "two"]}),
        ))
        .respond_with(ResponseTemplate::new(status).set_body_json(answer))
        .mount(&server)
        .await;
    let gateway = gateway_for(MODEL, GatewayKind::OpenAi, &server);
    assert!(matches!(gateway.retention, Retention::Any));
    let purse = Purse {
        limit_usd,
        ..Purse::default()
    };
    let http = HttpClient::new().unwrap();
    let vectors = http.embed(&gateway, &["one", "two"], &purse).await;
    let asked = server.received_requests().await.unwrap().len();
    (vectors, purse.paid.into_inner().unwrap(), asked)
}

fn answer(vectors: &Value) -> Value {
    json!({"data": vectors, "usage": {"prompt_tokens": 1_000_000, "total_tokens": 1_000_000}})
}

#[tokio::test]
async fn every_text_gets_its_own_vector_and_the_call_is_paid() {
    let swapped = json!([
        {"index": 1, "embedding": [0.0, 1.0]},
        {"index": 0, "embedding": [1.0, 0.0]},
    ]);
    let (vectors, paid, _) = embed(200, answer(&swapped), 1.0).await;
    assert_eq!(vectors.unwrap(), [[1.0, 0.0], [0.0, 1.0]]);
    assert_eq!(paid.len(), 1);
    assert!((paid[0].usd - 0.02).abs() < 1e-9, "{paid:?}");
    assert!(paid[0].is_estimate);
}

#[tokio::test]
async fn an_answer_that_is_not_whole_is_refused_but_paid() {
    for broken in [
        json!([{"index": 0, "embedding": [1.0]}]),
        json!([{"index": 0, "embedding": [1.0]}, {"index": 0, "embedding": [1.0]}]),
        json!([{"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": [1.0, 2.0]}]),
        json!([{"index": 0, "embedding": [1.0]}, {"index": 1, "embedding": [0.0]}]),
        json!([{"index": 0, "embedding": []}, {"index": 1, "embedding": []}]),
        json!("none"),
    ] {
        let (vectors, paid, _) = embed(200, answer(&broken), 1.0).await;
        assert!(vectors.is_err(), "{broken}");
        assert!(paid[0].usd > 0.0, "{broken}");
    }
    let (refused, paid, asked) = embed(500, json!({}), 1.0).await;
    assert!(refused.unwrap_err().is_transient());
    assert!((paid[0].usd).abs() < 1e-9 && asked == 1, "{paid:?} {asked}");
}

#[tokio::test]
async fn nothing_is_sent_without_money() {
    let (refused, paid, asked) = embed(200, json!({}), 0.0).await;
    assert!(matches!(refused, Err(LlmError::DailyLimit { .. })));
    assert!(paid.is_empty() && asked == 0);
}

#[test]
fn an_unknown_model_counts_more_than_the_known_ones() {
    let price = |model| Price::of_embedding(model).rates.input;
    assert!((price(MODEL) - 0.02).abs() < 1e-9);
    assert!(price("something-new") > price("text-embedding-3-large"));
}

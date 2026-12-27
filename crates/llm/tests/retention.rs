//! What is sent when nothing may be kept, and what is not sent at all.

#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod support;

use knightsaber_llm::{
    Assurance, CallProblem, Completion, GatewayConfig, GatewayKind, HttpClient, LlmError,
    Retention, ZeroRoute,
};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use support::{Answer, PROMPT, client, connection, gateway_for};

const SOL: &str = "openai/gpt-6.2-sol";
const LUNA: &str = "openai/gpt-6-luna";

/// Lists one model with a route and one without, like OpenRouter and Vercel do.
async fn lists(server: &MockServer) {
    let endpoint = |model, tag, safety| {
        json!({
            "model_id": model, "tag": tag, "safety_retention": safety, "service_tier": null,
            "supported_parameters":
                ["response_format", "structured_outputs", "max_completion_tokens"],
        })
    };
    let endpoints = json!({"data": [
        endpoint(LUNA, "openai", true), endpoint(LUNA, "azure", false),
        endpoint(SOL, "openai", true),
    ]});
    let models = json!({"data": [
        {"id": LUNA, "zdr": "some"}, {"id": SOL, "zdr": "none"}, {"id": "vercel/auto"},
    ]});
    for (place, body) in [("/endpoints/zdr", endpoints), ("/models", models)] {
        Mock::given(method("GET"))
            .and(path(place))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }
}

async fn route(kind: GatewayKind, model: &str, server: &MockServer) -> Option<ZeroRoute> {
    let http = HttpClient::new().unwrap();
    let routes = http.zero_routes(&connection(kind, server)).await.unwrap();
    routes.of(model).cloned()
}

fn demanding(
    kind: GatewayKind,
    model: &str,
    assurance: Assurance,
    server: &MockServer,
) -> GatewayConfig {
    GatewayConfig {
        retention: Retention::Zero(assurance),
        ..gateway_for(model, kind, server)
    }
}

async fn answers(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn ask(gateway: GatewayConfig) -> Result<Completion<Answer>, LlmError> {
    client(vec![gateway]).complete(&PROMPT).await
}

async fn sent(server: &MockServer) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    let posts = requests
        .iter()
        .filter(|request| request.method.as_str() == "POST");
    posts.map(|request| request.body_json().unwrap()).collect()
}

fn chat() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": r#"{"word": "hi"}"#}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "cost": 0.1},
    }))
}

#[tokio::test]
async fn openrouter_may_only_ask_companies_that_keep_nothing() {
    let server = MockServer::start().await;
    lists(&server).await;
    answers(&server, chat()).await;
    let kind = GatewayKind::OpenRouter;
    assert_eq!(route(kind, SOL, &server).await, None);
    let route = route(kind, LUNA, &server).await.unwrap();
    ask(demanding(kind, LUNA, Assurance::Asked(route), &server))
        .await
        .unwrap();
    let [body] = &sent(&server).await[..] else {
        panic!("one call was expected");
    };
    assert_eq!(
        body["provider"],
        json!({
            "data_collection": "deny", "require_parameters": true, "zdr": true, "only": ["azure"],
        })
    );
    // The only company left knows no other field.
    assert_eq!(body["max_completion_tokens"], 100);
    assert!(body.get("max_tokens").is_none());
}

#[tokio::test]
async fn vercel_is_told_with_the_call() {
    let server = MockServer::start().await;
    lists(&server).await;
    answers(&server, chat()).await;
    let kind = GatewayKind::Vercel;
    assert_eq!(route(kind, SOL, &server).await, None);
    let route = route(kind, LUNA, &server).await.unwrap();
    ask(demanding(kind, LUNA, Assurance::Asked(route), &server))
        .await
        .unwrap();
    let options = json!({"gateway": {"zeroDataRetention": true}});
    assert_eq!(sent(&server).await[0]["providerOptions"], options);
}

#[tokio::test]
async fn without_the_demand_nothing_is_added() {
    for kind in [GatewayKind::OpenRouter, GatewayKind::Vercel] {
        let server = MockServer::start().await;
        answers(&server, chat()).await;
        ask(gateway_for(LUNA, kind, &server)).await.unwrap();
        let body = &sent(&server).await[0];
        assert!(body["provider"].get("zdr").is_none());
        assert!(body["provider"].get("only").is_none());
        assert!(body.get("providerOptions").is_none());
        assert_eq!(body["max_tokens"], 100);
    }
}

#[tokio::test]
async fn nothing_is_sent_to_a_provider_that_cannot_promise_it() {
    let server = MockServer::start().await;
    answers(&server, chat()).await;
    for (kind, assurance) in [
        (GatewayKind::DeepSeek, Assurance::Confirmed),
        (GatewayKind::MeshApi, Assurance::Documented),
        // It has to be demanded with the call there.
        (GatewayKind::OpenRouter, Assurance::Confirmed),
        (GatewayKind::OpenAi, Assurance::Documented),
    ] {
        let error = ask(demanding(kind, LUNA, assurance, &server))
            .await
            .unwrap_err();
        assert!(matches!(error, LlmError::NoZeroRetention { .. }), "{error}");
        assert!(!error.can_recover());
    }
    assert!(sent(&server).await.is_empty());
}

#[tokio::test]
async fn a_model_without_a_route_is_not_taken_for_one_that_is_gone() {
    for (kind, status, error) in [
        (
            GatewayKind::OpenRouter,
            404,
            json!({"message": "No endpoints found", "code": 404}),
        ),
        (
            GatewayKind::Vercel,
            400,
            json!({"message": "No provider", "type": "no_zdr_providers_available"}),
        ),
    ] {
        let server = MockServer::start().await;
        lists(&server).await;
        let refusal = ResponseTemplate::new(status).set_body_json(json!({"error": error}));
        answers(&server, refusal).await;
        let route = route(kind, LUNA, &server).await.unwrap();
        let error = ask(demanding(kind, LUNA, Assurance::Asked(route), &server))
            .await
            .unwrap_err();
        assert!(matches!(error, LlmError::NoZeroRetention { .. }), "{error}");
        assert_eq!(error.problem(), CallProblem::Rejected);
    }
}

#[tokio::test]
async fn xai_is_believed_when_it_says_that_the_account_keeps_data() {
    let kind = GatewayKind::Xai;
    for (says, is_denied) in [(Some("false"), true), (Some("true"), false), (None, false)] {
        let server = MockServer::start().await;
        let with_header = |response: ResponseTemplate| match says {
            Some(says) => response.insert_header("x-zero-data-retention", says),
            None => response,
        };
        let answer = json!({
            "status": "completed",
            "output": [{"type": "message", "content": [
                {"type": "output_text", "text": r#"{"word": "hi"}"#},
            ]}],
            "usage": {"input_tokens": 1, "output_tokens": 1},
        });
        answers(
            &server,
            with_header(ResponseTemplate::new(200).set_body_json(answer)),
        )
        .await;
        Mock::given(path("/api-key"))
            .respond_with(with_header(
                ResponseTemplate::new(200).set_body_json(json!({})),
            ))
            .mount(&server)
            .await;
        let http = HttpClient::new().unwrap();
        let denies = http.denies_zero_retention(&connection(kind, &server)).await;
        assert_eq!(denies.unwrap(), is_denied);
        let answer = ask(demanding(kind, "grok", Assurance::Confirmed, &server)).await;
        match answer {
            Err(LlmError::NoZeroRetention { .. }) => assert!(is_denied),
            other => assert!(other.is_ok() && !is_denied, "{other:?}"),
        }
        // Without the demand, the header changes nothing.
        ask(gateway_for("grok", kind, &server)).await.unwrap();
    }
}

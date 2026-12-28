//! How much a model reads and writes at once, which own servers often keep small.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod support;

use knightsaber_llm::{CallProblem, GatewayKind, LlmError, Prompt, Windows};
use serde_json::{Value, json};
use support::{Answer, PROMPT, client, gateway};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const MODEL: &str = "vendor/model";

fn good() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": r#"{"word": "hi"}"#}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 5},
    }))
}

async fn asked(server: &MockServer) -> Vec<u64> {
    let requests = server.received_requests().await.unwrap().into_iter();
    let bodies = requests
        .filter(|request| request.url.path() == "/chat/completions")
        .map(|request| serde_json::from_slice::<Value>(&request.body).unwrap());
    bodies
        .map(|body| body["max_tokens"].as_u64().unwrap())
        .collect()
}

/// Refuses like vLLM, which adds what the answer may take to the prompt.
fn strict(window: u64) -> impl Fn(&Request) -> ResponseTemplate {
    move |request: &Request| {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let output = body["max_tokens"].as_u64().unwrap();
        let input = body["messages"].to_string().len() as u64 / 4;
        if input + output <= window {
            return good();
        }
        let message = format!(
            "This model's maximum context length is {window} tokens. However, you requested \
             {output} output tokens and your prompt contains at least {input} input tokens, for a \
             total of at least {} tokens.",
            input + output
        );
        ResponseTemplate::new(400)
            .set_body_json(json!({"error": {"message": message, "type": "BadRequestError"}}))
    }
}

#[tokio::test]
async fn an_answer_gets_the_room_that_a_small_server_has_left() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(strict(8192))
        .mount(&server)
        .await;
    let user = "x".repeat(9_000);
    let prompt = Prompt {
        user: &user,
        max_output_tokens: 32_000,
        ..PROMPT
    };
    // Nobody has said how much it reads, so its refusal does.
    let unknown = client(vec![gateway(GatewayKind::OwnServer, &server)]);
    let answer = unknown.complete::<Answer>(&prompt).await.unwrap();
    assert_eq!(answer.output.word, "hi");
    let sent = asked(&server).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], 32_000);
    assert!((4_000..6_000).contains(&sent[1]), "{sent:?}");

    // Where it is known, the first request fits.
    let mut own = gateway(GatewayKind::OwnServer, &server);
    own.context = Some(8192);
    client(vec![own]).complete::<Answer>(&prompt).await.unwrap();
    assert_eq!(asked(&server).await[2..], [sent[1]]);
}

#[tokio::test]
async fn a_prompt_that_does_not_fit_is_told_apart_from_every_other_refusal() {
    let too_long = [
        (
            400,
            json!({"error": {"code": 400, "message": "request (9000 tokens) exceeds the available context size (4096 tokens), try increasing it", "type": "exceed_context_size_error", "n_prompt_tokens": 9000, "n_ctx": 4096}}),
        ),
        (
            500,
            json!({"error": {"code": 500, "message": "Context size has been exceeded.", "type": "server_error"}}),
        ),
        (
            400,
            json!({"error": {"message": "the prompt is longer than the context length currently available to the model"}}),
        ),
        (
            400,
            json!({"error": {"message": "too many tokens", "code": "context_length_exceeded"}}),
        ),
        (
            400,
            json!({"error": {"message": "This model's maximum context length is 4096 tokens. However, your prompt contains 9000 input tokens."}}),
        ),
    ];
    for (status, body) in too_long {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_json(&body))
            .mount(&server)
            .await;
        let user = "x".repeat(30_000);
        let prompt = Prompt {
            user: &user,
            ..PROMPT
        };
        let own = client(vec![gateway(GatewayKind::OwnServer, &server)]);
        let error = own.complete::<Answer>(&prompt).await.unwrap_err();
        assert!(matches!(error, LlmError::TooLong { .. }), "{error} {body}");
        assert!(error.is_cut_off() && !error.is_transient());
        assert_eq!(error.problem(), CallProblem::TooLong);
        // Asking for the same again would be refused again.
        assert_eq!(asked(&server).await.len(), 1, "{body}");
    }

    let server = MockServer::start().await;
    let other = json!({"error": {"message": "the schema is not supported"}});
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400).set_body_json(other))
        .mount(&server)
        .await;
    let own = client(vec![gateway(GatewayKind::OwnServer, &server)]);
    let error = own.complete::<Answer>(&PROMPT).await.unwrap_err();
    assert!(matches!(error, LlmError::Rejected { .. }) && !error.is_cut_off());
}

#[tokio::test]
async fn nothing_is_sent_when_it_cannot_fit() {
    let server = MockServer::start().await;
    let mut own = gateway(GatewayKind::OwnServer, &server);
    own.context = Some(4096);
    let user = "x".repeat(12_000);
    let prompt = Prompt {
        user: &user,
        max_output_tokens: 32_000,
        ..PROMPT
    };
    let error = client(vec![own]).complete::<Answer>(&prompt).await;
    assert!(matches!(error, Err(LlmError::TooLong { .. })));
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// What the client believes after it has asked the server.
async fn measured(server: &MockServer) -> Option<u32> {
    let mut own = client(vec![gateway(GatewayKind::OwnServer, server)]);
    own.measure(&mut Windows::default()).await;
    own.window()
}

fn serves(at: &str, body: Value) -> Mock {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
}

#[tokio::test]
async fn every_kind_of_own_server_says_how_much_it_reads_at_once() {
    let vllm = json!({"data": [{"id": "other", "max_model_len": 1}, {"id": MODEL, "max_model_len": 16384}]});
    let llama = json!({"default_generation_settings": {"n_ctx": 8192}});
    let studio = json!({"data": [{"id": MODEL, "state": "loaded", "max_context_length": 131072, "loaded_context_length": 6000}]});
    for (at, body, expected) in [
        ("/models", vllm, 16384),
        ("/props", llama, 8192),
        ("/api/v0/models", studio, 6000),
    ] {
        let server = MockServer::start().await;
        serves(at, body).mount(&server).await;
        assert_eq!(measured(&server).await, Some(expected), "{at}");
    }
    let silent = MockServer::start().await;
    assert_eq!(measured(&silent).await, None);
}

#[tokio::test]
async fn ollama_says_it_only_for_a_model_that_is_loaded() {
    let server = MockServer::start().await;
    let running = |names: &[&str]| {
        let models = names.iter();
        let models = models.map(|name| json!({"name": name, "context_length": 4096}));
        json!({"models": models.collect::<Vec<_>>()})
    };
    serves("/api/ps", running(&["other:7b"]))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    serves("/api/ps", running(&["other:7b", "vendor/model:latest"]))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/generate"))
        .and(body_partial_json(json!({"model": MODEL})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"done": true})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(measured(&server).await, Some(4096));
}

#[tokio::test]
async fn only_own_servers_are_measured_and_each_model_once() {
    let server = MockServer::start().await;
    let mut hosted = client(vec![gateway(GatewayKind::OpenRouter, &server)]);
    let mut windows = Windows::default();
    hosted.measure(&mut windows).await;
    assert!(server.received_requests().await.unwrap().is_empty());

    for _ in 0..2 {
        let mut own = client(vec![gateway(GatewayKind::OwnServer, &server)]);
        own.measure(&mut windows).await;
    }
    let requests = server.received_requests().await.unwrap();
    let lists = requests.iter().filter(|own| own.url.path() == "/models");
    assert_eq!(lists.count(), 1);
}

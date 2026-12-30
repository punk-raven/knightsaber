//! What only servers of the operator have: a name, another header for the key, and models that no
//! list knows.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod support;

use knightsaber_llm::{
    CallProblem, Connection, GatewayConfig, HttpClient, KeyHeader, LlmError, OwnServer,
};
use serde_json::{Value, json};
use support::{Answer, OWN_SERVER, PROMPT, client, connection, gateway, good};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn answers_at(server: &MockServer, verb: &str, place: &str, answer: ResponseTemplate) {
    Mock::given(method(verb))
        .and(path(place))
        .respond_with(answer)
        .mount(server)
        .await;
}

fn named(server: &MockServer) -> Connection {
    Connection {
        name: Some("Team GPU".into()),
        ..connection(OWN_SERVER, server)
    }
}

#[tokio::test]
async fn every_request_has_the_key_only_in_the_chosen_header() {
    let server = MockServer::start().await;
    let models = json!({"data": [{"id": "vendor/model"}]});
    let list = ResponseTemplate::new(200).set_body_json(models);
    answers_at(&server, "GET", "/models", list).await;
    answers_at(&server, "POST", "/chat/completions", good()).await;
    let connection = Connection {
        key_header: Some(KeyHeader::parse("API-Key").unwrap()),
        ..connection(OWN_SERVER, &server)
    };

    let http = HttpClient::new().unwrap();
    http.check_key(&connection).await.unwrap();
    http.list_models(&connection).await.unwrap();
    http.try_model(&connection, "vendor/model").await.unwrap();
    let gateway = GatewayConfig {
        connection,
        ..gateway(OWN_SERVER, &server)
    };
    let answer = client(vec![gateway]).complete::<Answer>(&PROMPT).await;
    answer.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert!(requests.len() >= 4, "{}", requests.len());
    for request in requests {
        let place = request.url.path();
        assert_eq!(request.headers["api-key"], "test-key", "{place}");
        assert!(!request.headers.contains_key("authorization"), "{place}");
    }
}

#[tokio::test]
async fn a_model_is_tried_out_with_one_short_question() {
    let server = MockServer::start().await;
    let cut_off = json!({
        "choices": [{"message": {"content": r#"{"is_re"#}, "finish_reason": "length"}],
        "usage": {"prompt_tokens": 40, "completion_tokens": 16},
    });
    let answer = ResponseTemplate::new(200).set_body_json(cut_off);
    answers_at(&server, "POST", "/chat/completions", answer).await;
    let http = HttpClient::new().unwrap();
    http.try_model(&named(&server), "my-model").await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["model"], "my-model");
    assert_eq!(body["max_tokens"], 16);
}

#[tokio::test]
async fn a_model_that_cannot_be_used_fails_the_test() {
    for (status, problem) in [
        (401, CallProblem::KeyRefused),
        (404, CallProblem::ModelUnavailable),
    ] {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status)
            .set_body_json(json!({"error": {"message": "The model `my-model` does not exist"}}));
        answers_at(&server, "POST", "/chat/completions", answer).await;
        let http = HttpClient::new().unwrap();
        let error = http.try_model(&named(&server), "my-model").await;
        let error = error.unwrap_err();
        assert_eq!(error.problem(), problem, "{error}");
        assert!(error.to_string().contains("Team GPU"), "{error}");
    }
}

#[tokio::test]
async fn a_server_without_a_list_is_told_from_one_that_is_broken() {
    let page = ResponseTemplate::new(200).set_body_string("<html></html>");
    for (answer, is_missing) in [
        (ResponseTemplate::new(404), true),
        (ResponseTemplate::new(405), true),
        (page, true),
        (ResponseTemplate::new(401), false),
        (ResponseTemplate::new(500), false),
    ] {
        let server = MockServer::start().await;
        answers_at(&server, "GET", "/models", answer).await;
        let http = HttpClient::new().unwrap();
        for error in [
            http.check_key(&named(&server)).await.unwrap_err(),
            http.list_models(&named(&server)).await.unwrap_err(),
        ] {
            assert_eq!(error.is_missing_list(), is_missing, "{error}");
        }
    }
}

#[tokio::test]
async fn a_failure_names_the_server_as_its_operator_does() {
    let server = MockServer::start().await;
    answers_at(&server, "GET", "/models", ResponseTemplate::new(401)).await;
    let http = HttpClient::new().unwrap();
    let second = knightsaber_llm::GatewayKind::OwnServer(OwnServer::new(2).unwrap());
    let unnamed = Connection {
        name: None,
        kind: second,
        ..named(&server)
    };
    for (connection, name) in [(named(&server), "Team GPU"), (unnamed, "Your own server 2")] {
        let error = http.check_key(&connection).await.unwrap_err();
        assert!(matches!(error, LlmError::KeyRefused { .. }));
        assert!(error.to_string().contains(name), "{error}");
    }
}

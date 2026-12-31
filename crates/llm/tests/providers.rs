#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

//! Every provider with a fake server: its key check, its list, a good answer, and the ways in which
//! it says no. The shapes follow the documentation of each of them.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use flate2::Compression;
use flate2::write::GzEncoder;
use knightsaber_llm::{
    Budget, Connection, Cost, GatewayKind, HttpClient, ListedModel, LlmError, Pending, PlannedCall,
    Price, ReservationId, Usage,
};
use serde_json::{Value, json};
use support::{Answer, OWN_SERVER, PROMPT, answers, client, connection, gateway, gateway_for};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use GatewayKind::{
    Anthropic, Cerebras, DeepInfra, DeepSeek, Fireworks, Gemini, Groq, MeshApi, Mistral, OpenAi,
    OpenRouter, Together, Vercel, Xai,
};

/// What a provider says, in the words of its own documentation.
struct Script {
    /// Where it proves the key, when that is not the list.
    key_check: Option<(&'static str, Value)>,
    lists: Vec<(&'static str, Value)>,
    /// The only model of the lists that can review code.
    model: &'static str,
    /// The price for it, when the provider tells.
    price: Option<(f64, f64)>,
    wrong_key: (u16, Value),
    no_credit: Vec<(u16, Value)>,
    busy: (u16, Value),
}

fn error(code: &str, kind: &str) -> Value {
    json!({"error": {"message": "why", "type": kind, "param": null, "code": code}})
}

fn data(models: Value) -> Value {
    json!({"object": "list", "data": models})
}

fn script(kind: GatewayKind) -> Script {
    let usual = Script {
        key_check: None,
        lists: Vec::new(),
        model: "coder",
        price: None,
        wrong_key: (401, error("invalid_api_key", "invalid_request_error")),
        no_credit: vec![(402, error("insufficient_balance", "billing"))],
        busy: (429, error("rate_limit_exceeded", "requests")),
    };
    match kind {
        OpenAi => Script {
            lists: vec![(
                "/models",
                data(json!([{"id": "coder"}, {"id": "gpt-image-2"}, {"id": "whisper-1"}])),
            )],
            no_credit: vec![
                (429, error("credit_balance_exhausted", "insufficient_quota")),
                (
                    429,
                    error("project_spend_limit_exceeded", "insufficient_quota"),
                ),
                (429, error("organization_usage_limit_exceeded", "x")),
            ],
            ..usual
        },
        Anthropic => {
            let model = |id: &str, lifecycle: &str, schema: bool| {
                json!({"id": id, "display_name": "Coder", "max_input_tokens": 1000, "max_tokens": 50,
                       "lifecycle": lifecycle, "capabilities": {
                           "structured_outputs": {"supported": schema},
                           "thinking": {"supported": true}}})
            };
            let refusal = |kind: &str, text: &str| json!({"type": "error", "error": {"type": kind, "message": text}});
            let mut capped = refusal("rate_limit_error", "why");
            capped["error"]["details"] = json!({"error_code": "enforced_spend_limit_reached"});
            let own = "You have reached your specified API usage limits. Access resumes soon.";
            Script {
                lists: vec![(
                    "/models",
                    json!({"has_more": false, "data": [
                        model("coder", "active", true), model("old", "retired", true),
                        model("plain", "active", false),
                    ]}),
                )],
                wrong_key: (401, refusal("authentication_error", "Invalid bearer token")),
                no_credit: vec![
                    (402, refusal("billing_error", "why")),
                    (400, refusal("invalid_request_error", own)),
                    (429, capped),
                ],
                busy: (529, refusal("overloaded_error", "why")),
                ..usual
            }
        }
        Gemini => {
            let model = |name: &str, method: &str| {
                json!({"name": name, "displayName": "Coder", "inputTokenLimit": 1000,
                       "outputTokenLimit": 50, "supportedGenerationMethods": [method],
                       "thinking": true})
            };
            Script {
                lists: vec![(
                    "/models",
                    json!({"models": [
                        model("models/coder", "generateContent"),
                        model("models/numbers", "embedContent"),
                        model("models/lyria-4", "generateContent"),
                    ]}),
                )],
                wrong_key: (
                    400,
                    json!({"error": {"code": 400, "message": "why", "status": "INVALID_ARGUMENT",
                                     "details": [{"reason": "API_KEY_INVALID"}]}}),
                ),
                no_credit: vec![(
                    402,
                    json!({"error": {"code": "payment_required", "message": "why"}}),
                )],
                busy: (
                    429,
                    json!({"error": {"code": "rate_limit_exceeded", "message": "why"}}),
                ),
                ..usual
            }
        }
        Mistral => {
            let model = |id: &str, chat: bool| {
                json!({"id": id, "max_context_length": 1000,
                       "capabilities": {"completion_chat": chat, "reasoning": true}})
            };
            let refusal = |code: &str| {
                json!({"object": "error", "message": "why", "type": "x", "param": null, "code": code,
                       "raw_status_code": 402})
            };
            Script {
                lists: vec![(
                    "/models",
                    data(json!([model("coder", true), model("numbers", false)])),
                )],
                wrong_key: (401, json!({"detail": "Invalid API Key"})),
                no_credit: vec![(402, refusal("2300"))],
                busy: (429, refusal("1300")),
                ..usual
            }
        }
        Xai => Script {
            key_check: Some((
                "/api-key",
                json!({"api_key_blocked": false, "team_blocked": false}),
            )),
            lists: vec![(
                "/models",
                data(json!([{"id": "coder", "context_length": 1000,
                             "prompt_text_token_price": 20_000,
                             "completion_text_token_price": 100_000},
                            {"id": "grok-imagine-image"}])),
            )],
            price: Some((2.0, 10.0)),
            wrong_key: (
                400,
                json!({"code": "invalid-argument", "error": "Incorrect API key provided."}),
            ),
            busy: (429, json!({"code": "resource-exhausted", "error": "why"})),
            ..usual
        },
        DeepSeek => Script {
            key_check: Some(("/user/balance", json!({"is_available": true}))),
            lists: vec![(
                "/models",
                data(
                    json!([{"id": "coder", "context_window": 1000, "max_output_tokens": 50,
                             "effort": {"supported_levels": ["low"]}}]),
                ),
            )],
            wrong_key: (401, error("authentication_error", "authentication_error")),
            busy: (503, error("overloaded", "x")),
            ..usual
        },
        OpenRouter => {
            let model = |id: &str, output: &str, can: &str| {
                json!({"id": id, "name": "Coder", "context_length": 1000,
                       "architecture": {"output_modalities": [output]},
                       "supported_parameters": [can, "reasoning"],
                       "pricing": {"prompt": "0.000002", "completion": "0.00001"}})
            };
            Script {
                key_check: Some(("/key", json!({"data": {"usage": 1.0}}))),
                lists: vec![(
                    "/models/user",
                    json!({"data": [
                        model("coder", "text", "structured_outputs"),
                        model("painter", "image", "structured_outputs"),
                        model("plain", "text", "temperature"),
                    ]}),
                )],
                price: Some((2.0, 10.0)),
                wrong_key: (401, json!({"error": {"code": 401, "message": "why"}})),
                no_credit: vec![
                    (402, json!({"error": {"code": 402, "message": "why"}})),
                    (
                        403,
                        json!({"error": {"code": 403, "message": "why",
                                         "metadata": {"limit_source": "openrouter_key_limit"}}}),
                    ),
                ],
                busy: (429, json!({"error": {"code": 429, "message": "why"}})),
                ..usual
            }
        }
        MeshApi => {
            let model = |id: &str, kind: &str, schema: bool| {
                json!({"id": id, "name": "Coder", "context_length": 1000, "model_type": kind,
                       "supports_structured_output": schema, "supports_thinking": true,
                       "pricing": {"pricing_unit": "per_1m_tokens", "prompt_usd_per_1m": "2.0",
                                   "completion_usd_per_1m": "10.0"}})
            };
            Script {
                key_check: Some(("/balance", json!({"balance_usd": "1.0"}))),
                // The models come without anything around them.
                lists: vec![(
                    "/models",
                    json!([
                        model("coder", "text", true),
                        model("plain", "text", false),
                        model("painter", "image", true),
                    ]),
                )],
                price: Some((2.0, 10.0)),
                wrong_key: (
                    401,
                    json!({"error": {"code": "unauthorized", "message": "why"}}),
                ),
                no_credit: vec![(
                    402,
                    json!({"error": {"code": "spend_limit_exceeded", "message": "why"}}),
                )],
                ..usual
            }
        }
        Groq => Script {
            lists: vec![(
                "/models",
                data(json!([
                    {"id": "coder", "active": true, "context_window": 1000,
                     "max_completion_tokens": 50},
                    {"id": "gone", "active": false},
                    {"id": "whisper-large-v3", "active": true},
                ])),
            )],
            no_credit: vec![(400, error("blocked_api_access", "invalid_request_error"))],
            ..usual
        },
        Vercel => {
            let model = |id: &str, kind: &str, tag: &str| {
                json!({"id": id, "name": "Coder", "context_window": 1000, "max_tokens": 50,
                       "type": kind, "tags": [tag, "reasoning"],
                       "pricing": {"input": "0.000002", "output": "0.00001"}})
            };
            Script {
                key_check: Some(("/credits", json!({"balance": "1", "total_used": "0"}))),
                lists: vec![(
                    "/models",
                    data(json!([
                        model("coder", "language", "structured-output"),
                        model("plain", "language", "vision"),
                        model("painter", "image", "structured-output"),
                    ])),
                )],
                price: Some((2.0, 10.0)),
                wrong_key: (
                    401,
                    json!({"error": {"message": "why", "type": "authentication_error"}}),
                ),
                ..usual
            }
        }
        Together => Script {
            key_check: Some(("/v3/whoami", json!({"project_id": "x"}))),
            // Its list has nothing around it either.
            lists: vec![(
                "/models",
                json!([{"id": "coder", "type": "chat", "context_length": 1000},
                       {"id": "painter", "type": "image"}]),
            )],
            busy: (503, error("overloaded", "x")),
            ..usual
        },
        Fireworks => Script {
            lists: vec![(
                "/v1/accounts/fireworks/models",
                json!({"models": [
                    {"name": "coder", "displayName": "Coder", "contextLength": 1000,
                     "supportsServerless": true},
                    {"name": "rented", "supportsServerless": false},
                ], "nextPageToken": ""}),
            )],
            wrong_key: (401, error("UNAUTHORIZED", "error")),
            no_credit: vec![
                (402, error("x", "x")),
                (412, error("PRECONDITION_FAILED", "error")),
            ],
            ..usual
        },
        DeepInfra => Script {
            key_check: Some(("/v1/me", json!({"uid": "x"}))),
            lists: vec![
                (
                    "/models",
                    data(json!([
                        {"id": "coder", "metadata": {"context_length": 1000, "max_tokens": 50,
                         "pricing": {"input_tokens": 2.0, "output_tokens": 10.0}, "tags": ["reasoning"]}},
                        {"id": "retired", "metadata": {}}, {"id": "plain", "metadata": {}},
                    ])),
                ),
                (
                    "/models/list",
                    json!([
                        {"model_name": "coder", "type": "text-generation",
                         "tags": ["structured-output"], "deprecated": null},
                        {"model_name": "retired", "type": "text-generation",
                         "tags": ["structured-output"], "deprecated": 1_700_000_000},
                        {"model_name": "plain", "type": "text-generation", "tags": [],
                         "deprecated": null},
                    ]),
                ),
            ],
            price: Some((2.0, 10.0)),
            wrong_key: (
                401,
                json!({"detail": "User is not authorized to access this resource"}),
            ),
            no_credit: vec![(402, json!({"detail": {"error": "why"}}))],
            busy: (429, json!({"detail": {"error": "why"}})),
            ..usual
        },
        Cerebras => Script {
            lists: vec![
                ("/models", data(json!([{"id": "coder"}, {"id": "plain"}]))),
                (
                    "/public/v1/models",
                    data(json!([
                        {"id": "coder", "name": "Coder", "deprecated": false,
                         "pricing": {"prompt": "0.000002", "completion": "0.00001"},
                         "limits": {"max_context_length": 1000, "max_completion_tokens": 50},
                         "capabilities": {"structured_outputs": true, "reasoning": true}},
                        {"id": "plain", "capabilities": {"structured_outputs": false}},
                        {"id": "not-for-this-key", "capabilities": {"structured_outputs": true}},
                    ])),
                ),
            ],
            price: Some((2.0, 10.0)),
            wrong_key: (
                401,
                json!({"message": "Wrong API Key", "type": "invalid_request_error",
                       "param": "api_key", "code": "wrong_api_key"}),
            ),
            no_credit: vec![(402, json!({"message": "why", "type": "x", "code": "x"}))],
            busy: (
                429,
                json!({"message": "why", "type": "x", "code": "too_many"}),
            ),
            ..usual
        },
        GatewayKind::OwnServer(_) => Script {
            lists: vec![(
                "/models",
                data(json!([{"id": "coder", "max_model_len": 1000}])),
            )],
            // LiteLLM and Ollama.
            no_credit: vec![(422, error("422", "budget_exceeded"))],
            busy: (503, json!({"error": "server busy"})),
            ..usual
        },
    }
}

async fn serve(server: &MockServer, verb: &str, place: &str, status: u16, body: &Value) {
    Mock::given(method(verb))
        .and(path(place))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

fn http() -> HttpClient {
    HttpClient::new().unwrap()
}

/// A good answer in the format of the provider, with 7 tokens read and 30 written.
fn good(kind: GatewayKind) -> Value {
    let text = r#"{"word":"ok"}"#;
    match kind {
        Anthropic => json!({
            "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 7, "output_tokens": 30,
                      "output_tokens_details": {"thinking_tokens": 20}},
        }),
        Gemini => json!({
            "status": "completed",
            "steps": [{"type": "model_output", "content": [{"type": "text", "text": text}]}],
            "usage": {"total_input_tokens": 7, "total_output_tokens": 10,
                      "total_thought_tokens": 20},
        }),
        OpenAi | Mistral | Xai | DeepSeek => json!({
            "status": "completed", "model": "coder", "error": null, "incomplete_details": null,
            "output": [
                {"type": "reasoning", "summary": [], "content": null},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": text, "annotations": []}]},
            ],
            "usage": {"input_tokens": 7, "input_tokens_details": {"cached_tokens": 3},
                      "output_tokens": 30, "output_tokens_details": {"reasoning_tokens": 20},
                      "total_tokens": 37},
        }),
        _ => json!({
            "model": "coder",
            "choices": [{"message": {"content": text}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 7, "prompt_tokens_details": {"cached_tokens": 3},
                      "completion_tokens": 30, "total_tokens": 37,
                      "completion_tokens_details": {"reasoning_tokens": 20}},
        }),
    }
}

async fn ask(kind: GatewayKind, status: u16, body: &Value) -> (Result<Usage, LlmError>, usize) {
    let server = MockServer::start().await;
    answers(&server, ResponseTemplate::new(status).set_body_json(body)).await;
    let answer = client(vec![gateway_for("coder", kind, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .map(|completion| {
            assert_eq!(completion.output.word, "ok");
            completion.usage
        });
    (answer, server.received_requests().await.unwrap().len())
}

#[tokio::test]
async fn every_provider_proves_a_key_and_lists_what_can_review_code() {
    for kind in GatewayKind::ALL {
        let script = script(kind);
        let server = MockServer::start().await;
        if let Some((place, body)) = &script.key_check {
            serve(&server, "GET", place, 200, body).await;
        }
        for (place, body) in &script.lists {
            serve(&server, "GET", place, 200, body).await;
        }
        let connection = connection(kind, &server);
        http().check_key(&connection).await.unwrap();
        let models = http().list_models(&connection).await.unwrap();
        let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, [script.model], "{kind}");
        let price = script
            .price
            .map(|(input, output)| Price::flat(input, output));
        assert_eq!(models[0].price, price, "{kind}");
        if !matches!(kind, OpenAi) {
            assert_eq!(models[0].context, Some(1000), "{kind}");
        }
        let (name, value) = match kind {
            Gemini => ("x-goog-api-key", "test-key"),
            _ => ("authorization", "Bearer test-key"),
        };
        for request in server.received_requests().await.unwrap() {
            assert_eq!(request.headers[name], value, "{kind}");
        }
    }
}

#[tokio::test]
async fn a_wrong_key_is_known_as_one_and_a_public_list_proves_nothing() {
    for kind in GatewayKind::ALL {
        let script = script(kind);
        let (status, refusal) = &script.wrong_key;
        for status in [*status, 403] {
            let server = MockServer::start().await;
            match script.key_check {
                Some((place, _)) => {
                    serve(&server, "GET", place, status, refusal).await;
                    for (place, body) in &script.lists {
                        serve(&server, "GET", place, 200, body).await;
                    }
                }
                None => serve(&server, "GET", script.lists[0].0, status, refusal).await,
            }
            let error = http()
                .check_key(&connection(kind, &server))
                .await
                .unwrap_err();
            assert!(
                matches!(&error, LlmError::KeyRefused { gateway } if *gateway == kind.into()),
                "{kind}: {error}"
            );
        }
        let (answer, requests) = ask(kind, *status, refusal).await;
        let error = answer.unwrap_err();
        assert!(
            matches!(error, LlmError::KeyRefused { .. }),
            "{kind}: {error}"
        );
        assert_eq!(requests, 1, "{kind} was asked again");
    }
}

#[tokio::test]
async fn a_blocked_key_and_an_empty_balance_are_noticed_when_the_key_is_checked() {
    for (kind, place, body) in [
        (Xai, "/api-key", json!({"api_key_blocked": true})),
        (Xai, "/api-key", json!({"team_blocked": true})),
        (DeepSeek, "/user/balance", json!({"is_available": false})),
    ] {
        let server = MockServer::start().await;
        serve(&server, "GET", place, 200, &body).await;
        let error = http()
            .check_key(&connection(kind, &server))
            .await
            .unwrap_err();
        let expected = match kind {
            Xai => matches!(error, LlmError::KeyRefused { .. }),
            _ => matches!(error, LlmError::OutOfCredit { .. }),
        };
        assert!(expected, "{kind}: {error}");
    }
}

#[tokio::test]
async fn every_provider_answers_and_its_tokens_are_counted_right() {
    for kind in GatewayKind::ALL {
        let (answer, _) = ask(kind, 200, &good(kind)).await;
        let usage = answer.unwrap();
        let cached = if matches!(kind, Anthropic | Gemini) {
            0
        } else {
            3
        };
        assert_eq!(
            (
                usage.input_tokens,
                usage.cached_tokens,
                usage.output_tokens,
                usage.thinking_tokens
            ),
            (7, cached, 30, Some(20)),
            "{kind}"
        );
        assert_eq!(usage.unpriced_calls, 1, "{kind}");
    }
}

#[tokio::test]
async fn missing_credit_is_never_taken_for_a_rate_limit() {
    for kind in GatewayKind::ALL {
        for (status, body) in script(kind).no_credit {
            let (answer, requests) = ask(kind, status, &body).await;
            let error = answer.unwrap_err();
            assert!(
                matches!(error, LlmError::OutOfCredit { .. }),
                "{kind} {status}: {error}"
            );
            assert_eq!(requests, 1, "{kind} {status} was asked again");
        }
    }
    let busy = GatewayKind::ALL.map(|kind| (kind, script(kind).busy));
    // A spending limit of Anthropic comes with this status too.
    let limited = json!({"type": "error", "error": {"type": "rate_limit_error", "message": "why"}});
    let more = [
        (Anthropic, (429, limited)),
        (
            Gemini,
            (
                503,
                json!({"error": {"code": "unavailable", "message": "why"}}),
            ),
        ),
    ];
    for (kind, (status, body)) in busy.into_iter().chain(more) {
        let (answer, requests) = ask(kind, status, &body).await;
        let error = answer.unwrap_err();
        assert!(
            matches!(error, LlmError::Rejected { .. }),
            "{kind} {status}: {error}"
        );
        assert_eq!(requests, 3, "{kind} {status} was not asked again");
    }
}

#[tokio::test]
async fn broken_and_cut_off_answers_are_errors_everywhere() {
    for kind in GatewayKind::ALL {
        let (answer, requests) = ask(kind, 200, &json!("nonsense")).await;
        let error = answer.unwrap_err();
        assert!(
            matches!(error, LlmError::InvalidOutput(_)),
            "{kind}: {error}"
        );
        assert_eq!(requests, 3, "{kind}");

        let mut cut = good(kind);
        let half = r#"{"wo"#;
        let expected = match kind {
            Anthropic => {
                cut["content"][0]["text"] = half.into();
                cut["stop_reason"] = "max_tokens".into();
                "max_tokens"
            }
            Gemini => {
                cut["steps"][0]["content"][0]["text"] = half.into();
                cut["status"] = "incomplete".into();
                "incomplete"
            }
            OpenAi | Mistral | Xai | DeepSeek => {
                cut["output"][1]["content"][0]["text"] = half.into();
                cut["status"] = "incomplete".into();
                cut["incomplete_details"] = json!({"reason": "max_output_tokens"});
                "max_output_tokens"
            }
            _ => {
                cut["choices"][0]["message"]["content"] = half.into();
                cut["choices"][0]["finish_reason"] = "length".into();
                "length"
            }
        };
        let (answer, requests) = ask(kind, 200, &cut).await;
        let error = answer.unwrap_err();
        assert!(
            matches!(&error, LlmError::Incomplete { reason } if reason == expected),
            "{kind}: {error}"
        );
        assert_eq!(requests, 1, "{kind}");
    }
}

#[tokio::test]
async fn a_model_that_the_key_may_not_use_is_named_and_left_to_the_backup() {
    let message = "This model is no longer available to new users.";
    let gone = json!({"error": {"code": "not_found", "message": message}});
    let unknown = json!({"object": "error", "message": "Invalid model: x", "code": "1500"});
    for (kind, status, body) in [
        (Gemini, 404, &gone),
        (Mistral, 400, &unknown),
        (OpenAi, 404, &gone),
        (OpenRouter, 404, &gone),
    ] {
        let (first, second) = (MockServer::start().await, MockServer::start().await);
        // The first is asked alone, and then again before the backup.
        for (server, status, body, calls) in
            [(&first, status, body, 2), (&second, 200, &good(Groq), 1)]
        {
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .expect(calls)
                .mount(server)
                .await;
        }
        let alone = client(vec![gateway(kind, &first)]);
        let error = alone.complete::<Answer>(&PROMPT).await.unwrap_err();
        assert!(
            matches!(&error, LlmError::ModelUnavailable { gateway, model, .. }
                if *gateway == kind.into() && model == "vendor/model"),
            "{kind}: {error}"
        );
        let both = client(vec![gateway(kind, &first), gateway(Groq, &second)]);
        let answer = both.complete::<Answer>(&PROMPT).await.unwrap();
        assert_eq!(answer.gateway, Groq);
    }
}

#[tokio::test]
async fn open_ai_stores_nothing_and_is_not_paid_for_a_cache_that_nobody_reads() {
    for (model, options) in [
        ("gpt-6.2-sol", json!({"mode": "explicit"})),
        ("gpt-5.5", Value::Null),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_json(good(OpenAi)))
            .mount(&server)
            .await;
        let client = client(vec![gateway_for(model, OpenAi, &server)]);
        client.complete::<Answer>(&PROMPT).await.unwrap();
        let sent: Value = server.received_requests().await.unwrap()[0]
            .body_json()
            .unwrap();
        assert_eq!(sent["store"], false);
        assert_eq!(sent["prompt_cache_options"], options);
        assert_eq!(
            (&sent["instructions"], &sent["input"]),
            (&json!("system"), &json!("user"))
        );
        assert_eq!(sent["max_output_tokens"], 100);
        let format = &sent["text"]["format"];
        assert_eq!(
            (&format["type"], &format["strict"]),
            (&json!("json_schema"), &json!(true))
        );
    }
}

#[tokio::test]
async fn open_router_only_caches_the_instructions_for_models_that_bill_it() {
    let marked = json!([
        {"type": "text", "text": "system", "prompt_cache_breakpoint": {"mode": "explicit"}},
    ]);
    for (model, is_marked) in [
        ("openai/gpt-6.2-sol", true),
        ("openai/gpt-6-luna", true),
        ("openai/gpt-5.6", true),
        ("openai/gpt-5.5", false),
        ("openai/gpt-4o", false),
        ("openai/gpt-oss-120b", false),
        ("vendor/model", false),
        ("vendor/gpt-6.2-sol", false),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(good(OpenRouter)))
            .mount(&server)
            .await;
        let client = client(vec![gateway_for(model, OpenRouter, &server)]);
        client.complete::<Answer>(&PROMPT).await.unwrap();
        let mut sent: Value = server.received_requests().await.unwrap()[0]
            .body_json()
            .unwrap();
        let format = sent["response_format"].take();
        assert_eq!(format["json_schema"]["strict"], true, "{model}");

        let system = if is_marked {
            marked.clone()
        } else {
            json!("system")
        };
        let mut expected = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "user"},
            ],
            "max_tokens": 100,
            "response_format": null,
            "provider": {"data_collection": "deny", "require_parameters": true},
        });
        if is_marked {
            expected["prompt_cache_options"] = json!({"mode": "explicit"});
        }
        assert_eq!(sent, expected, "{model}");
    }
}

#[tokio::test]
async fn each_platform_gets_the_fields_that_it_needs() {
    for (kind, fields) in [
        (Groq, json!({"max_completion_tokens": 50})),
        (Cerebras, json!({"max_completion_tokens": 50})),
        (Vercel, json!({"max_tokens": 50})),
        (
            Fireworks,
            json!({"max_tokens": 50, "context_length_exceeded_behavior": "error"}),
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer test-key"))
            .and(body_partial_json(fields))
            .respond_with(ResponseTemplate::new(200).set_body_json(good(kind)))
            .expect(1)
            .mount(&server)
            .await;
        // The model can write less than the step asks for.
        let mut gateway = gateway(kind, &server);
        gateway.max_output_tokens = Some(50);
        client(vec![gateway])
            .complete::<Answer>(&PROMPT)
            .await
            .unwrap();
    }
    let server = MockServer::start().await;
    let answer = ResponseTemplate::new(200).set_body_json(good(Together));
    answers(&server, answer).await;
    client(vec![gateway(Together, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    let sent: Value = server.received_requests().await.unwrap()[0]
        .body_json()
        .unwrap();
    let system = sent["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.starts_with("system\n") && system.contains(r#""word""#),
        "{system}"
    );
}

#[tokio::test]
async fn an_own_server_works_without_a_key_and_metadata_addresses_do_not_work_at_all() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            assert!(!request.headers.contains_key("authorization"));
            ResponseTemplate::new(200).set_body_json(good(OWN_SERVER))
        })
        .expect(1)
        .mount(&server)
        .await;
    let mut own = gateway(OWN_SERVER, &server);
    own.connection.api_key = None;
    client(vec![own.clone()])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();

    own.connection.base_url = "http://169.254.169.254/latest".into();
    let error = client(vec![own.clone()])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap_err();
    assert!(matches!(error, LlmError::BadAddress), "{error}");
    let error = http().list_models(&own.connection).await.unwrap_err();
    assert!(matches!(error, LlmError::BadAddress), "{error}");
}

#[tokio::test]
async fn a_redirect_is_never_followed_because_it_could_take_the_key_along() {
    let (server, elsewhere) = (MockServer::start().await, MockServer::start().await);
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", elsewhere.uri()))
        .mount(&server)
        .await;
    assert!(
        http()
            .list_models(&connection(OWN_SERVER, &server))
            .await
            .is_err()
    );
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_server_that_cuts_the_prompt_is_noticed() {
    let long = "let total = price * count;\n".repeat(2_000);
    for (counted, is_cut) in [(4_096_u64, true), (18_000, false), (0, false)] {
        let server = MockServer::start().await;
        let mut answer = good(OWN_SERVER);
        answer["usage"] = json!({"prompt_tokens": counted, "completion_tokens": 5});
        answers(&server, ResponseTemplate::new(200).set_body_json(answer)).await;
        let prompt = knightsaber_llm::Prompt {
            user: &long,
            ..PROMPT
        };
        let answer = client(vec![gateway(OWN_SERVER, &server)])
            .complete::<Answer>(&prompt)
            .await;
        assert_eq!(answer.is_err(), is_cut, "{counted} tokens");
        if let Err(error) = answer {
            assert!(matches!(error, LlmError::TooLong { .. }), "{error}");
        }
    }
}

#[tokio::test]
async fn another_model_in_place_of_a_retired_one_is_an_error_and_has_to_be_paid() {
    let mut answer = good(DeepInfra);
    answer["model"] = "vendor/successor".into();
    let (result, requests) = ask(DeepInfra, 200, &answer).await;
    let error = result.unwrap_err();
    assert!(
        matches!(&error, LlmError::ModelReplaced { model } if model == "coder"),
        "{error}"
    );
    assert_eq!(requests, 1);
    // Others only write a longer name for the same model.
    assert!(ask(Groq, 200, &answer).await.0.is_ok());
}

#[tokio::test]
async fn errors_inside_a_successful_response_are_found() {
    let busy = json!({"code": 502, "message": "Provider disconnected"});
    let mut in_choice = good(OpenRouter);
    in_choice["choices"][0] = json!({"finish_reason": "error", "error": busy});
    let unpaid = json!({"error": {"code": 402, "message": "Insufficient credits"}});
    let failed = json!({"status": "failed", "output": [],
                        "error": {"code": "server_error", "message": "why"}});
    let empty = json!({"status": "failed", "output": [],
                       "error": {"code": "credit_balance_exhausted", "message": "why"},
                       "usage": null});
    for (kind, body, calls, is_credit) in [
        (OpenRouter, in_choice, 3, false),
        (OpenRouter, unpaid, 1, true),
        (OpenAi, failed, 3, false),
        (OpenAi, empty, 1, true),
    ] {
        let (answer, requests) = ask(kind, 200, &body).await;
        let error = answer.unwrap_err();
        assert_eq!(
            matches!(error, LlmError::OutOfCredit { .. }),
            is_credit,
            "{kind}: {error}"
        );
        assert_eq!(requests, calls, "{kind}: {error}");
    }
}

#[tokio::test]
async fn a_refusal_and_text_in_parts_are_understood() {
    let mut refusal = good(OpenAi);
    refusal["output"][1]["content"] = json!([{"type": "refusal", "refusal": "I cannot"}]);
    let error = ask(OpenAi, 200, &refusal).await.0.unwrap_err();
    assert!(matches!(error, LlmError::Refused { .. }), "{error}");
    let mut parts = good(Groq);
    parts["choices"][0]["message"]["content"] = json!([
        {"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]},
        {"type": "text", "text": "{\"word\":"}, {"type": "text", "text": "\"ok\"}"},
    ]);
    ask(Groq, 200, &parts).await.0.unwrap();
}

#[tokio::test]
async fn a_cost_that_the_provider_reports_is_used() {
    let with = |kind, change: &dyn Fn(&mut Value)| {
        let mut answer = good(kind);
        change(&mut answer);
        (kind, answer)
    };
    for (kind, answer) in [
        with(Xai, &|answer| {
            answer["usage"]["cost_in_usd_ticks"] = 2_500_000_000_u64.into()
        }),
        with(OpenRouter, &|answer| answer["usage"]["cost"] = 0.25.into()),
        with(Vercel, &|answer| answer["usage"]["cost"] = 0.25.into()),
        // The gateway takes a little more than the model costs.
        with(Vercel, &|answer| {
            answer["usage"]["cost"] = 0.2.into();
            answer["choices"][0]["message"]["provider_metadata"] =
                json!({"gateway": {"gatewayCost": "0.25"}});
        }),
    ] {
        let usage = ask(kind, 200, &answer).await.0.unwrap();
        assert_eq!((usage.cost_usd, usage.unpriced_calls), (0.25, 0), "{kind}");
    }
    let server = MockServer::start().await;
    let reply = ResponseTemplate::new(200)
        .set_body_json(good(OWN_SERVER))
        .insert_header("x-litellm-response-cost", "0.25");
    answers(&server, reply).await;
    let answer = client(vec![gateway(OWN_SERVER, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
    assert_eq!(answer.usage.cost_usd, 0.25);
}

#[tokio::test]
async fn thinking_beside_the_output_is_added_to_it() {
    // The example in the documentation of xAI: 32 + 9 + 110 = 151.
    let mut answer = good(Xai);
    answer["usage"] = json!({
        "input_tokens": 32, "output_tokens": 9, "total_tokens": 151,
        "output_tokens_details": {"reasoning_tokens": 110},
    });
    let usage = ask(Xai, 200, &answer).await.0.unwrap();
    assert_eq!(
        (usage.output_tokens, usage.thinking_tokens),
        (119, Some(110))
    );
}

#[tokio::test]
async fn long_lists_are_read_page_by_page() {
    let server = MockServer::start().await;
    let model = |id: &str| {
        json!({"id": id, "display_name": id, "max_input_tokens": 1, "max_tokens": 1,
               "capabilities": {"structured_outputs": {"supported": true}}})
    };
    Mock::given(path("/models"))
        .and(query_param("after_id", "a"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [model("b")], "has_more": false})),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/models"))
        .and(query_param("limit", "1000"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [model("a")], "has_more": true, "last_id": "a"})),
        )
        .mount(&server)
        .await;
    let ids =
        |models: Vec<ListedModel>| models.into_iter().map(|model| model.id).collect::<Vec<_>>();
    let found = http()
        .list_models(&connection(Anthropic, &server))
        .await
        .unwrap();
    assert_eq!(ids(found), ["a", "b"]);

    let server = MockServer::start().await;
    let page = |name: &str, next: Value| {
        ResponseTemplate::new(200)
            .set_body_json(json!({"models": [{"name": name}], "nextPageToken": next}))
    };
    Mock::given(query_param("pageToken", "second"))
        .respond_with(page("models/b", Value::Null))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(query_param("pageSize", "1000"))
        .respond_with(page("models/a", json!("second")))
        .mount(&server)
        .await;
    let found = http()
        .list_models(&connection(Gemini, &server))
        .await
        .unwrap();
    assert_eq!(ids(found), ["a", "b"]);
}

#[tokio::test]
async fn a_platform_lists_claude_and_gemini_models_too() {
    let server = MockServer::start().await;
    let model = |id: &str| json!({"id": id, "name": id, "model_type": "text", "supports_structured_output": true});
    let list = json!([model("anthropic/claude-x"), model("google/gemini-x")]);
    serve(&server, "GET", "/models", 200, &list).await;
    let models = http()
        .list_models(&connection(MeshApi, &server))
        .await
        .unwrap();
    let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["anthropic/claude-x", "google/gemini-x"]);
}

#[tokio::test]
async fn a_list_that_is_none_is_an_error() {
    for body in [json!({"message": "hello"}), json!("x"), Value::Null] {
        let server = MockServer::start().await;
        serve(&server, "GET", "/models", 200, &body).await;
        let error = http()
            .list_models(&connection(OWN_SERVER, &server))
            .await
            .unwrap_err();
        assert!(matches!(error, LlmError::NotAList), "{error}");
    }
}

#[tokio::test]
async fn the_catalog_is_only_replaced_by_a_real_one() {
    for (status, body, is_good) in [
        (200, json!({"groq": {"models": {}}}), true),
        (200, json!({"something": "else"}), false),
        (200, json!([]), false),
        (500, json!({"groq": {"models": {}}}), false),
    ] {
        let server = MockServer::start().await;
        serve(&server, "GET", "/api.json", status, &body).await;
        let found = http()
            .fetch_catalog(&format!("{}/api.json", server.uri()))
            .await;
        assert_eq!(found.is_ok(), is_good, "{status} {body}");
    }
}

async fn serve_compressed(server: &MockServer, body: &[u8]) {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(body).unwrap();
    let response = ResponseTemplate::new(200)
        .insert_header("content-encoding", "gzip")
        .set_body_raw(packed.finish().unwrap(), "application/json");
    Mock::given(method("GET"))
        .and(path("/api.json"))
        .and(header("accept-encoding", "gzip"))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test]
async fn the_catalog_is_downloaded_compressed() {
    let server = MockServer::start().await;
    serve_compressed(&server, br#"{"groq": {"models": {}}}"#).await;
    let url = format!("{}/api.json", server.uri());
    http().fetch_catalog(&url).await.unwrap();
}

#[tokio::test]
async fn a_small_download_that_unpacks_to_far_too_much_is_refused() {
    let server = MockServer::start().await;
    serve_compressed(&server, &vec![b' '; 32 * 1024 * 1024 + 1]).await;
    let url = format!("{}/api.json", server.uri());
    let error = http().fetch_catalog(&url).await.unwrap_err();
    assert!(matches!(error, LlmError::Incomplete { .. }), "{error}");
}

#[tokio::test]
async fn an_answer_that_is_paid_for_is_not_compressed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("accept-encoding", "identity"))
        .respond_with(ResponseTemplate::new(200).set_body_json(good(OpenAi)))
        .expect(1)
        .mount(&server)
        .await;
    client(vec![gateway_for("coder", OpenAi, &server)])
        .complete::<Answer>(&PROMPT)
        .await
        .unwrap();
}

/// Refuses one provider the way the server does when its limit is reached.
#[derive(Debug)]
struct Closed {
    provider: GatewayKind,
    may_use_backup: bool,
    asked: Mutex<Vec<GatewayKind>>,
}

impl Budget for Closed {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(call.gateway);
            if call.gateway != self.provider {
                return Ok(ReservationId(0));
            }
            Err(LlmError::ProviderLimit {
                gateway: call.gateway.into(),
                limit_usd: 1.0,
                period: knightsaber_llm::LimitPeriod::Day,
                may_use_backup: self.may_use_backup,
            })
        })
    }

    fn settle(&self, _: ReservationId, _: Cost) -> Pending<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn a_reached_limit_of_one_provider_leads_to_the_backup_or_to_waiting() {
    let server = MockServer::start().await;
    let answered = ResponseTemplate::new(200).set_body_json(good(Groq));
    answers(&server, answered).await;
    for may_use_backup in [true, false] {
        let budget = Arc::new(Closed {
            provider: OpenRouter,
            may_use_backup,
            asked: Mutex::default(),
        });
        let gateways = vec![gateway(OpenRouter, &server), gateway(Groq, &server)];
        let answer = client(gateways)
            .with_budget(budget.clone())
            .complete::<Answer>(&PROMPT)
            .await;
        if may_use_backup {
            assert_eq!(answer.unwrap().gateway, Groq);
            assert_eq!(*budget.asked.lock().unwrap(), [OpenRouter, Groq]);
        } else {
            let error = answer.unwrap_err();
            assert!(matches!(error, LlmError::ProviderLimit { .. }), "{error}");
            assert!(error.can_recover());
            assert_eq!(*budget.asked.lock().unwrap(), [OpenRouter]);
        }
    }
}

#[test]
fn keys_do_not_show_up_when_a_connection_is_printed() {
    let connection = Connection::new(OpenAi, "https://a.test".into(), Some("very-secret".into()));
    assert!(!format!("{connection:?}").contains("very-secret"));
}

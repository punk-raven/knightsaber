#![allow(dead_code, reason = "each test uses a part of it")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use knightsaber_core::diff::parse;
use knightsaber_engine::knowledge::Repository;
use knightsaber_engine::{ChangedFile, SourceFile};
use knightsaber_llm::{
    Budget, CallId, CallLog, CallRecord, Connection, Cost, GatewayConfig, GatewayKind, HttpClient,
    LlmError, ModelClient, Pending, PlannedCall, ReservationId, Retention,
};
use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

pub fn client(server: &MockServer, model: &str, context: Option<u32>) -> ModelClient {
    let gateway = GatewayConfig {
        connection: Connection {
            kind: GatewayKind::OpenRouter,
            base_url: server.uri(),
            api_key: Some("key".into()),
        },
        model: model.into(),
        price: None,
        max_output_tokens: None,
        context,
        retention: Retention::Any,
    };
    ModelClient::new(HttpClient::new().unwrap(), vec![gateway])
        .with_retry_delay(Duration::from_millis(1))
}

/// A complete answer of a model.
pub fn reply(content: &Value, cost: f64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "cost": cost},
    }))
}

/// Keeps the calls, numbered from 1.
#[derive(Debug, Default)]
pub struct Log(pub Mutex<Vec<CallRecord>>);

impl CallLog for Log {
    fn record(&self, call: CallRecord) -> Pending<'_, Option<CallId>> {
        Box::pin(async move {
            let mut calls = self.0.lock().unwrap();
            calls.push(call);
            Some(CallId(calls.len() as i64))
        })
    }
}

#[derive(Debug)]
struct Allowance(AtomicUsize);

impl Budget for Allowance {
    fn reserve<'a>(&'a self, _: PlannedCall<'a>) -> Pending<'a, Result<ReservationId, LlmError>> {
        let left = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            });
        let result = left.map(|_| ReservationId(0));
        Box::pin(async move { result.map_err(|_| LlmError::ReviewLimit { limit_usd: 2.0 }) })
    }

    fn settle(&self, _: ReservationId, _: Cost) -> Pending<'_, ()> {
        Box::pin(async {})
    }
}

/// A limit for one review that allows this many calls.
pub fn pays_for(calls: usize) -> Arc<dyn Budget> {
    Arc::new(Allowance(AtomicUsize::new(calls)))
}

pub fn source(path: &str, content: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        content: content.into(),
    }
}

pub fn repository<T: AsRef<str>>(files: &[(T, T)]) -> Repository {
    let files = files.iter();
    let files = files.map(|(path, content)| source(path.as_ref(), content.as_ref()));
    Repository::new(files.collect())
}

/// A file whose diff is this one.
pub fn changed_file(diff: &str, content: &str) -> ChangedFile {
    ChangedFile {
        diff: parse(diff).unwrap().remove(0),
        content: Some(content.into()),
        already_reviewed: false,
    }
}

/// A new file with these lines.
pub fn added(path: &str, content: &str) -> ChangedFile {
    let count = content.lines().count();
    let lines: String = content.lines().map(|line| format!("+{line}\n")).collect();
    let diff = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{count} @@\n{lines}"
    );
    changed_file(&diff, content)
}

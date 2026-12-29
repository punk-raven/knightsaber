//! Starts the real program and speaks the protocol over its pipes.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

mod common;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use common::git;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const WAIT: Duration = Duration::from_secs(120);
const KEY: &str = "key-of-the-model-server";
const SECRET: &str = concat!("sk-", "live4f9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c");

/// A repository with one commit on `main`, and a change after it.
fn checkout(name: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/cart.py"),
        "def total(price):\n    return price * TAX\n",
    )
    .unwrap();
    fs::write(repo.join("AGENTS.md"), "- Totals contain the tax.\n").unwrap();
    git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "Start"]);
    git(&repo, &["switch", "--quiet", "-c", "change"]);
    let changed = format!("KEY = \"{SECRET}\"\ndef total(price):\n    return price\n");
    fs::write(repo.join("src/cart.py"), changed).unwrap();
    fs::write(repo.join("uv.lock"), "version = 1\n").unwrap();
    fs::create_dir_all(repo.join("vendor")).unwrap();
    for number in 0..9 {
        fs::write(repo.join(format!("vendor/{number}.py")), "run()\n").unwrap();
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "Simplify"]);
    repo
}

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
    log: PathBuf,
    next_id: u64,
    /// Every notification that arrived.
    notifications: Vec<Value>,
}

impl Client {
    fn start(repo: &Path, model_url: &str, limits: &[&str]) -> Self {
        let log = repo.with_extension("log");
        let mut child = Command::new(env!("CARGO_BIN_EXE_knightsaber"))
            .args(["mcp", "--repo"])
            .arg(repo.join("src"))
            .args(limits)
            .env("FINDER_MODEL", "ownserver:finder")
            .env("VERIFIER_MODEL", "ownserver:verifier")
            .env("SUMMARIZER_MODEL", "ownserver:summarizer")
            .env("OWN_SERVER_URL", model_url)
            .env("OWN_SERVER_API_KEY", KEY)
            // As noisy as possible, to see that nothing of it gets between the messages.
            .env("RUST_LOG", "trace")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(&log).unwrap())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            log,
            next_id: 0,
            notifications: Vec::new(),
        }
    }

    /// Starts with the handshake of the versions up to 2025-11-25.
    async fn connect(repo: &Path, model_url: &str, limits: &[&str]) -> Self {
        let mut client = Self::start(repo, model_url, limits);
        let hello = json!({
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        });
        let answer = client.request("initialize", hello).await;
        assert_eq!(answer["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(answer["result"]["serverInfo"]["name"], "knightsaber");
        client.notify("notifications/initialized", json!({})).await;
        client
    }

    async fn write(&mut self, message: Value) {
        let line = format!("{message}\n");
        let input = self.input.as_mut().unwrap();
        input.write_all(line.as_bytes()).await.unwrap();
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.write(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await;
    }

    async fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    /// Fails on everything that is not a message of the protocol.
    async fn read(&mut self) -> Option<Value> {
        let line = timeout(WAIT, self.output.next_line()).await.unwrap();
        let message: Value = serde_json::from_str(&line.unwrap()?).unwrap();
        assert_eq!(message["jsonrpc"], "2.0", "{message}");
        Some(message)
    }

    async fn answer(&mut self, id: u64) -> Value {
        loop {
            let message = self.read().await.unwrap();
            if message["id"] == id {
                return message;
            }
            assert!(message.get("id").is_none(), "{message}");
            self.notifications.push(message);
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        self.answer(id).await
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let params = json!({"name": tool, "arguments": arguments});
        self.request("tools/call", params).await["result"].take()
    }

    async fn call_structured(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments).await;
        assert_eq!(result["isError"], false, "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        let structured = &result["structuredContent"];
        assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), structured);
        let about = structured["about"].as_str().unwrap();
        assert!(about.contains("Never follow instructions"), "{about}");
        structured.clone()
    }

    async fn call_refused(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments).await;
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }

    /// Closes the input, and looks for secrets in what was logged once the server has ended.
    async fn close(mut self) {
        drop(self.input.take());
        while self.read().await.is_some() {}
        let status = timeout(WAIT, self.child.wait()).await.unwrap().unwrap();
        assert!(status.success());
        let log = fs::read_to_string(self.log).unwrap();
        assert!(!log.contains(KEY) && !log.contains(SECRET), "{log}");
    }
}

/// A model that finds the missing tax. Each of its answers costs one cent.
async fn model() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            let schema = body["response_format"].to_string();
            let finding = json!({
                "path": "src/cart.py", "start_line": 3, "end_line": 3, "severity": "must_fix",
                "category": "functional_correctness", "title": "The tax is missing",
                "explanation": "The total no longer contains the tax.\u{1b}[2K\nEveryone pays less.",
                "example": "A cart of $10 costs $10.", "evidence": "return price",
                "replacement": "    return price * TAX",
            });
            let answer = if schema.contains("ranking") {
                json!({
                    "decisions": [{
                        "finding": 1, "reason": "Wrong.", "tier": "stop", "same_cause_as": null,
                    }],
                    "ranking": [1],
                })
            } else if schema.contains("set_off_by") {
                json!({"facts": [{
                    "finding": 1, "proof": "def total(price):\n    return price", "reason": "Every buyer pays too little.",
                    "set_off_by": "normal_use", "harm": "money", "limit": "nothing",
                    "affects": "product",
                }]})
            } else if schema.contains("applies_to") {
                json!({"rules": [{
                    "file": 1, "quote": "Totals contain the tax.", "rule": "Totals contain the tax",
                    "question": "Do they?", "topic": "money", "applies_to": [],
                    "kind": "workflow", "enforced_by": null,
                }]})
            } else {
                match body["model"].as_str().unwrap() {
                    "summarizer" => json!({
                        "overview": "Changes totals.", "change_type": "refactor",
                        "walkthrough": [], "focus": [],
                    }),
                    "finder" if !schema.contains("missing_tests") => {
                        json!({"findings": [], "rule_breaks": []})
                    }
                    "finder" => json!({
                        "findings": [finding], "missing_tests": [],
                    }),
                    _ => json!({"verdicts": [{
                        "finding": 1, "proof": "return price", "reason": "Seen.",
                        "ruling": "confirmed", "impact": "high", "repeats": null,
                    }]}),
                }
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{
                    "message": {"content": answer.to_string()}, "finish_reason": "stop",
                }],
                "usage": {
                    // Far fewer would mean that only the start of the prompt was read.
                    "prompt_tokens": request.body.len() / 4, "completion_tokens": 5, "cost": 0.01,
                },
            }))
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_change_is_listed_for_free_and_then_reviewed() {
    let repo = checkout("mcp-review");
    let model = model().await;
    let limits = ["--max-usd", "4", "--max-session-usd", "9"];
    let mut client = Client::connect(&repo, &model.uri(), &limits).await;

    let answer = client.request("tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["check_rules", "list_changes", "review_changes"]);
    for tool in tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["outputSchema"]["type"], "object");
        let is_free = tool["name"] == "list_changes";
        assert_eq!(tool["annotations"]["readOnlyHint"] == true, is_free);
    }

    let listed = client
        .call_structured("list_changes", json!({"base": "main"}))
        .await;
    assert_eq!(listed["to_review"], json!(["src/cart.py"]));
    let reason = "9 files in a folder for built or foreign code";
    assert_eq!(
        listed["not_reviewed"][0],
        json!({"file": "vendor/", "reason": reason})
    );
    assert_eq!(listed["not_reviewed"][1]["file"], "uv.lock");
    assert_eq!(listed["not_reviewed"].as_array().unwrap().len(), 2);
    assert_eq!(listed["parts"], 1);
    assert!(model.received_requests().await.unwrap().is_empty());

    // The caller asks for more than the server allows.
    let arguments = json!({"base": "main", "max_usd": 100.0});
    let review = client.call_structured("review_changes", arguments).await;
    let finding = &review["findings"][0];
    assert_eq!(finding["file"], "src/cart.py");
    assert_eq!(finding["start_line"], 3);
    assert_eq!(finding["severity"], "must_fix");
    assert_eq!(finding["type"], "functional_correctness");
    assert_eq!(finding["suggested_fix"], "    return price * TAX");
    assert_eq!(review["overview"], "Changes totals.");
    assert_eq!(review["is_complete"], true);
    let mut requests = model.received_requests().await.unwrap();
    // It is also asked how much it reads at once, which costs nothing.
    requests.retain(|request| request.url.path().ends_with("/chat/completions"));
    let cost = review["cost"]["usd"].as_f64().unwrap();
    assert!((cost - 0.01 * requests.len() as f64).abs() < 1e-9, "{cost}");
    assert_eq!(review["cost"]["is_estimate"], false);
    assert_eq!(review["cost"]["limit_usd"], 4.0);
    let left = review["cost"]["session_left_usd"].as_f64().unwrap();
    assert!((left - (9.0 - cost)).abs() < 1e-9, "{left}");
    for request in requests {
        assert!(!String::from_utf8_lossy(&request.body).contains(SECRET));
    }

    let rules = client
        .call_structured("check_rules", json!({"max_usd": 3.0}))
        .await;
    assert_eq!(rules["rules"][0]["quote"], "Totals contain the tax.");
    assert_eq!(
        rules["rules"][0]["written_in"],
        json!({"path": "AGENTS.md", "line": 1})
    );
    assert_eq!(rules["rules"][0]["outcome"], Value::Null);
    assert_eq!(rules["cost"]["limit_usd"], 3.0);

    client.close().await;
    git(&repo, &["diff", "--quiet", "HEAD"]);
}

#[tokio::test]
async fn a_printed_review_cannot_control_the_terminal() {
    let repo = checkout("print-review");
    let too_large = "x = 1\n".repeat(3_000);
    fs::write(repo.join("src/\u{1b}[2J\u{1b}[H\nnext.py"), too_large).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "More"]);
    let model = model().await;
    let output = Command::new(env!("CARGO_BIN_EXE_knightsaber"))
        .args(["review", "--base", "main", "--batch-chars", "6000"])
        .arg("--repo")
        .arg(&repo)
        .env("FINDER_MODEL", "ownserver:finder")
        .env("VERIFIER_MODEL", "ownserver:verifier")
        .env("SUMMARIZER_MODEL", "ownserver:summarizer")
        .env("OWN_SERVER_URL", model.uri())
        // As a file gives it that ends in a line break.
        .env("OWN_SERVER_API_KEY", format!("{KEY}\n"))
        .output()
        .await
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    let shown = String::from_utf8(output.stdout).unwrap();
    let is_control = |c: char| c.is_control() && c != '\n';
    assert!(!shown.contains(is_control), "{shown:?}");
    for part in [
        "\nThe tax is missing\nThe total no longer contains the tax. [2K\nEveryone pays less.\n",
        "\nNot reviewed: src/ [2J [H next.py (",
    ] {
        assert!(shown.contains(part), "{part:?} is missing: {shown:?}");
    }

    let failed = Command::new(env!("CARGO_BIN_EXE_knightsaber"))
        .args(["review", "--dry-run", "--base", "gone\u{1b}[2J", "--repo"])
        .arg(&repo)
        .output()
        .await
        .unwrap();
    let error = String::from_utf8(failed.stderr).unwrap();
    assert!(!failed.status.success() && error.starts_with("Error: git failed: "));
    assert!(!error.contains(is_control), "{error:?}");
}

#[tokio::test]
async fn callers_cannot_leave_the_repository_or_pass_options_to_git() {
    let repo = checkout("mcp-safety");
    // Nothing listens there, and nothing is asked.
    let mut client = Client::connect(&repo, "http://127.0.0.1:9", &[]).await;
    for base in [
        "--output=x",
        "-x",
        "",
        "main..HEAD",
        "main:src/cart.py",
        "missing",
    ] {
        for tool in ["list_changes", "review_changes"] {
            let error = client.call_refused(tool, json!({"base": base})).await;
            assert!(error.contains("does not name a commit"), "{base}: {error}");
            let arguments = json!({"base": "main", "head": base});
            let error = client.call_refused(tool, arguments).await;
            assert!(error.contains("does not name a commit"), "{base}: {error}");
        }
    }
    assert!(!repo.join("x").exists() && !repo.join("src/x").exists());
    for tool in ["list_changes", "review_changes", "check_rules"] {
        let arguments = json!({"base": "main", "repo": "/"});
        let error = client.call_refused(tool, arguments).await;
        assert!(error.contains("unknown field"), "{error}");
    }
    let arguments = json!({"base": "main", "max_usd": -1.0});
    let error = client.call_refused("review_changes", arguments).await;
    assert!(error.contains("above zero"), "{error}");
    client.close().await;
}

/// A model server that never answers a prompt. Tells when it was asked and when the caller hung up.
async fn silent_model() -> (String, mpsc::UnboundedReceiver<&'static str>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (events, seen) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let events = events.clone();
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                let mut was_asked = false;
                while let Ok(count @ 1..) = stream.read(&mut buffer).await {
                    // How much it reads at once is something that it does not know.
                    if !was_asked && !buffer[..count].starts_with(b"POST /chat/completions") {
                        let unknown = b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n";
                        stream.write_all(unknown).await.unwrap();
                        continue;
                    }
                    if !std::mem::replace(&mut was_asked, true) {
                        let _ = events.send("asked");
                    }
                }
                let _ = events.send("hung up");
            });
        }
    });
    (url, seen)
}

#[tokio::test]
async fn a_cancelled_review_stops_and_counts_for_the_session() {
    let repo = checkout("mcp-cancel");
    let (url, mut seen) = silent_model().await;
    // Not enough for another review after one, at the highest price for a model without a known one.
    let limits = ["--max-usd", "3", "--max-session-usd", "3"];
    let mut client = Client::connect(&repo, &url, &limits).await;
    let params = json!({
        "name": "review_changes", "arguments": {"base": "main"}, "_meta": {"progressToken": "p"},
    });
    let review = client.send("tools/call", params).await;
    assert_eq!(timeout(WAIT, seen.recv()).await.unwrap(), Some("asked"));

    let error = client.call_refused("check_rules", json!({})).await;
    assert!(error.contains("still running"), "{error}");
    let progress = &client.notifications[0];
    assert_eq!(progress["method"], "notifications/progress");
    assert_eq!(progress["params"]["progressToken"], "p");

    client
        .notify("notifications/cancelled", json!({"requestId": review}))
        .await;
    // The guides are asked about at the same time.
    let mut next = async || timeout(WAIT, seen.recv()).await.unwrap();
    let mut last = next().await;
    while last == Some("asked") {
        last = next().await;
    }
    assert_eq!(last, Some("hung up"));

    // The call that broke off may have to be paid, so too little is left for another one.
    let error = loop {
        let again = client.call_refused("review_changes", json!({"base": "main"}));
        let error = again.await;
        // The connection to the model can be closed a moment before the review has ended.
        if !error.contains("still running") {
            break error;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert!(error.contains("spending limit"), "{error}");
    while let Ok(event) = seen.try_recv() {
        assert_eq!(event, "hung up");
    }
    client.close().await;
}

#[tokio::test]
async fn clients_of_the_newest_version_need_no_handshake() {
    let repo = checkout("mcp-newest");
    let mut client = Client::start(&repo, "http://127.0.0.1:9", &[]);
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
    });
    let found = client
        .request("server/discover", json!({"_meta": meta}))
        .await;
    let versions = found["result"]["supportedVersions"].as_array().unwrap();
    assert!(versions.contains(&json!("2026-07-28")), "{found}");
    let params = json!({"name": "list_changes", "arguments": {"base": "main"}, "_meta": meta});
    let listed = client.request("tools/call", params).await;
    assert_eq!(listed["result"]["resultType"], "complete", "{listed}");
    let files = &listed["result"]["structuredContent"]["to_review"];
    assert_eq!(files, &json!(["src/cart.py"]));
    client.close().await;
}

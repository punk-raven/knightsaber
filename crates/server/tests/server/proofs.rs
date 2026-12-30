//! Proofs from the comment that asks for one to the comment that shows the result, against a
//! stand-in for GitHub, its workflow runs and the models.

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{LOCATION, RANGE};
use axum::http::{Request as HttpRequest, StatusCode};
use axum::response::{IntoResponse, Response};
use knightsaber_server::{MIGRATIONS, Mode, PublicUrl};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::DropGuard;
use tower::ServiceExt;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::admin::{form, page_at as get, sign_in, text};
use crate::knowledge::number;
use crate::support::{
    PASSWORD, PATIENCE, WEBHOOK_SECRET, found, opened, serve_with, signed, summary, webhook,
};

mod automatic;
mod own;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const DEFAULT: &str = "dddddddddddddddddddddddddddddddddddddddd";
const ORIGIN: &str = "https://reviews.example.com";
/// How many own proofs run together.
const MAX_OWN: usize = 5;
const GUIDE: &str = include_str!("../../../../examples/proof-shop/.knightsaber/PROOF.md");
const TOTAL: &str = "Unpaid total: $450.00";

static PICTURE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, 1280, 720);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&vec![90; 1280 * 720 * 3]).unwrap();
    writer.finish().unwrap();
    file
});
const VIDEO: &[u8] = b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm\x18\x53\x80\x67 and the rest of it";

/// What a run hands over: its archive, or nothing.
type Runner = Arc<dyn Fn(&Value, i64) -> Option<Vec<u8>> + Send + Sync>;

#[derive(Clone)]
struct Run {
    title: String,
    inputs: Value,
    status: &'static str,
    conclusion: Option<&'static str>,
    head_sha: &'static str,
}

struct Hub {
    head: String,
    is_fork: bool,
    is_draft: bool,
    author: Value,
    /// The changed file and what changed in it.
    change: (&'static str, &'static str),
    /// Whether reviews get through, which most tests here do not care about.
    reviews: bool,
    permission: &'static str,
    /// Whether the installation lets the App start workflows.
    may_start: bool,
    /// The next start is carried out, but its answer gets lost.
    loses_answer: bool,
    /// The next start is refused for a moment.
    is_busy: bool,
    files: HashMap<&'static str, String>,
    default_commit: &'static str,
    /// What a new run is like, and whether it ends at once.
    new_run: (&'static str, &'static str),
    runner: Runner,
    runs: Vec<Run>,
    comments: Vec<(i64, String)>,
    plan: Value,
    repaired: Value,
    /// Whether the model finds steps for the own proofs of the team.
    plans_own: bool,
    /// Whether the second look agrees.
    agrees: bool,
    prompts: Vec<String>,
    /// Every request that changes something on GitHub.
    writes: Vec<String>,
    /// Whether GitHub lists the repository as one that the App is installed on.
    is_listed: bool,
    /// Whether the installation lets the App write code, and what it wrote.
    may_write: bool,
    pushed: Option<Value>,
}

impl Hub {
    fn new(runner: Runner) -> Self {
        Self {
            head: HEAD.into(),
            is_fork: false,
            is_draft: false,
            author: json!({"login": "dev", "type": "User"}),
            change: ("server.mjs", "+total()"),
            reviews: false,
            permission: "write",
            may_start: true,
            loses_answer: false,
            is_busy: false,
            files: HashMap::from([
                (".knightsaber/PROOF.md", GUIDE.to_owned()),
                (
                    ".github/workflows/knightsaber-proof.yml",
                    "on: x".to_owned(),
                ),
            ]),
            default_commit: DEFAULT,
            new_run: ("completed", DEFAULT),
            runner,
            runs: Vec::new(),
            comments: Vec::new(),
            plan: plan(),
            repaired: json!([]),
            plans_own: true,
            agrees: true,
            prompts: Vec::new(),
            writes: Vec::new(),
            is_listed: false,
            may_write: false,
            pushed: None,
        }
    }

    fn run(&self, id: usize) -> Value {
        let run = &self.runs[id - 1];
        json!({
            "id": id, "event": "workflow_dispatch", "path": ".github/workflows/knightsaber-proof.yml",
            "head_branch": "main", "head_sha": run.head_sha, "display_title": run.title,
            "status": run.status, "conclusion": run.conclusion,
            "html_url": format!("https://github.com/acme/web/actions/runs/{id}"),
        })
    }

    fn model(&mut self, request: &Value) -> Value {
        let prompt = request["messages"].to_string();
        let schema = request["response_format"].to_string();
        self.prompts.push(prompt);
        let content = if schema.contains("missing_tests") {
            found(json!([]))
        } else if schema.contains("walkthrough") {
            summary()
        } else if schema.contains("cannot_test") {
            self.plan.clone()
        } else if schema.contains("proofs") {
            let count = if self.plans_own { MAX_OWN } else { 0 };
            let own = (1..=count).map(|number| {
                json!({"number": number, "steps": search("north"), "checks": [check("Northwind")]})
            });
            json!({"proofs": own.collect::<Value>()})
        } else if schema.contains("is_right") {
            json!({"seen": "The page shows the total.", "reason": "Another number.",
                   "is_right": self.agrees})
        } else {
            json!({"steps": self.repaired})
        };
        json!({
            "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1000, "completion_tokens": 100, "cost": 0.01},
        })
    }

    fn answer(&mut self, verb: &str, path: &str, query: &str, body: &Value) -> Response {
        let ok = |value: Value| axum::Json(value).into_response();
        let refuse = |status: u16| {
            let status = StatusCode::from_u16(status).unwrap();
            (status, axum::Json(json!({"message": "no"}))).into_response()
        };
        if path == "/chat/completions" {
            return ok(self.model(body));
        }
        if path.ends_with("/access_tokens") {
            let is_for_workflows = body["permissions"]["actions"] == "write";
            if is_for_workflows {
                // The token that starts code can do nothing else.
                assert_eq!(
                    body["permissions"],
                    json!({"actions": "write", "metadata": "read"})
                );
                assert_eq!(body["repositories"], json!(["web"]));
            }
            if is_for_workflows && !self.may_start {
                return refuse(422);
            }
            if body["permissions"]["contents"] == "write" {
                assert_eq!(body["repositories"], json!(["web"]));
                if !self.may_write {
                    return refuse(422);
                }
            }
            return ok(json!({"token": "t"}));
        }
        if (verb, path) == ("DELETE", "/installation/token") {
            self.writes.push("access ended".into());
            return StatusCode::NO_CONTENT.into_response();
        }
        if path == "/app/installations" {
            let created_at = "2026-01-01T00:00:00Z";
            return ok(json!([{"id": 5, "account": {"login": "acme"}, "created_at": created_at}]));
        }
        if path == "/installation/repositories" {
            let web = json!({
                "id": 9, "full_name": "acme/web", "archived": false,
                "pushed_at": "2026-01-01T00:00:00Z",
            });
            let listed = self.is_listed.then_some(web);
            return ok(json!({"repositories": listed.into_iter().collect::<Value>()}));
        }
        if path == "/app" {
            return ok(json!({
                "client_id": "Iv1.proofs", "slug": "knightsaber", "name": "knightsaber",
                "events": ["pull_request", "issue_comment"],
            }));
        }
        // The provider says nothing about its models here.
        if ["/models", "/key", "/balance"]
            .iter()
            .any(|start| path.starts_with(start))
        {
            return refuse(404);
        }
        if verb != "GET" {
            self.writes.push(format!("{verb} {path}"));
        }
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').skip(3).collect();
        match (verb, parts.as_slice()) {
            ("GET", ["collaborators", _, "permission"]) => {
                ok(json!({"permission": self.permission}))
            }
            ("GET", ["pulls", "7"]) => {
                let head_repo = if self.is_fork { 10 } else { 9 };
                ok(json!({
                    "title": "Show the unpaid total", "body": "The list shows the total.",
                    "state": "open", "draft": self.is_draft, "changed_files": 1,
                    "user": self.author,
                    "head": {"sha": self.head, "ref": "total",
                             "repo": {"id": head_repo, "default_branch": "main"}},
                    "base": {"sha": BASE, "ref": "main",
                             "repo": {"id": 9, "default_branch": "main"}},
                }))
            }
            ("GET", ["pulls", "7", "files"]) => ok(json!([{
                "filename": self.change.0, "status": "modified", "changes": 1, "sha": "f1",
                "patch": format!("@@ -1 +1,2 @@\n line\n{}", self.change.1),
            }])),
            ("GET", ["commits"]) => ok(json!([{"sha": self.default_commit}])),
            ("GET", ["commits", _, "check-runs"]) => ok(json!({"check_runs": [
                {"id": 1, "name": "knightsaber", "status": "completed", "conclusion": "neutral"},
                {"id": 2, "name": "ci", "status": "completed", "conclusion": "success"},
            ]})),
            // Only the default branch counts for the files of a proof.
            ("GET", ["contents", ".github", "workflows"]) => {
                let files = self.files.keys().filter(|path| path.starts_with(".github"));
                ok(files
                    .map(|path| json!({"path": path, "sha": "s"}))
                    .collect())
            }
            ("GET", ["contents", file @ ..]) => {
                // A review reads the files with instructions from the branch by its name.
                let is_review = self.reviews && query == "ref=main";
                assert!(is_review || query == format!("ref={DEFAULT}"), "{query}");
                match self.files.get(file.join("/").as_str()) {
                    Some(text) => text.clone().into_response(),
                    None => refuse(404),
                }
            }
            ("GET", ["compare", ends]) => {
                let (base, _) = ends.split_once("...").unwrap();
                let known = [BASE, self.default_commit].contains(&base);
                ok(json!({"merge_base_commit": {"sha": if known { base } else { DEFAULT }}}))
            }
            ("GET", ["issues", "7", "comments"]) => ok(self
                .comments
                .iter()
                .map(|(id, body)| json!({"id": id, "body": body, "user": {"type": "Bot"}}))
                .collect()),
            ("POST", ["issues", "7", "comments"]) => {
                let id = self.comments.len() as i64 + 1;
                self.comments
                    .push((id, body["body"].as_str().unwrap().to_owned()));
                ok(json!({"id": id}))
            }
            ("PATCH", ["issues", "comments", id]) => {
                let id: i64 = id.parse().unwrap();
                let comment = self.comments.iter_mut().find(|comment| comment.0 == id);
                comment.unwrap().1 = body["body"].as_str().unwrap().to_owned();
                ok(json!({"id": id}))
            }
            (
                "POST",
                [
                    "actions",
                    "workflows",
                    "knightsaber-proof.yml",
                    "dispatches",
                ],
            ) => {
                assert_eq!(body["ref"], "main");
                if std::mem::take(&mut self.is_busy) {
                    return refuse(502);
                }
                let (status, head_sha) = self.new_run;
                let inputs = body["inputs"].clone();
                self.runs.push(Run {
                    title: format!("Proof {}", inputs["proof"].as_str().unwrap()),
                    conclusion: (status == "completed").then_some("success"),
                    inputs,
                    status,
                    head_sha,
                });
                if std::mem::take(&mut self.loses_answer) {
                    return refuse(502);
                }
                ok(json!({"workflow_run_id": self.runs.len()}))
            }
            ("GET", ["actions", "workflows", "knightsaber-proof.yml", "runs"]) => {
                let runs = (1..=self.runs.len()).map(|id| self.run(id));
                ok(json!({"workflow_runs": runs.collect::<Vec<_>>()}))
            }
            ("GET", ["actions", "runs", id]) => ok(self.run(id.parse().unwrap())),
            ("POST", ["actions", "runs", id, "cancel"]) => {
                let run = &mut self.runs[id.parse::<usize>().unwrap() - 1];
                (run.status, run.conclusion) = ("completed", Some("cancelled"));
                StatusCode::ACCEPTED.into_response()
            }
            ("GET", ["actions", "runs", id, "artifacts"]) => ok(json!({"artifacts": [{
                "id": id.parse::<i64>().unwrap(), "name": "knightsaber-proof",
                "size_in_bytes": 1000, "expired": false,
            }]})),
            ("GET", ["actions", "artifacts", id, "zip"]) => {
                let id: i64 = id.parse().unwrap();
                let run = &self.runs[id as usize - 1];
                (self.runner)(&run.inputs, id).unwrap().into_response()
            }
            ("POST" | "PATCH", ["check-runs", ..]) if self.reviews => ok(json!({"id": 1})),
            ("GET", ["git", "blobs", _]) => "line\ntotal()\n".into_response(),
            ("GET", ["pulls", "7", "comments" | "reviews"]) => ok(json!([])),
            ("POST", ["pulls", "7", "reviews"]) => ok(json!({"id": 1})),
            ("GET", ["tarball", _]) => refuse(404),
            ("GET", []) => ok(json!({"default_branch": "main", "owner": {"login": "acme"}})),
            ("GET", ["git", "matching-refs", "heads", "knightsaber", "proofs"]) => {
                let refs = self
                    .pushed
                    .iter()
                    .map(|pushed| json!({"ref": pushed["ref"]}));
                ok(refs.collect())
            }
            ("GET", ["pulls"]) if self.pushed.is_none() => ok(json!([])),
            ("GET", ["pulls"]) => {
                assert_eq!(query, "state=open&head=acme%3Aknightsaber%2Fproofs");
                ok(json!([{"number": 12, "html_url": "https://elsewhere.test/"}]))
            }
            ("GET", ["git", "commits", _]) => ok(json!({"tree": {"sha": "old-tree"}})),
            ("POST", ["git", "trees"]) if std::mem::take(&mut self.is_busy) => refuse(502),
            ("POST", ["git", "trees" | "commits"]) => ok(json!({"sha": "new"})),
            ("POST", ["git", "refs"]) => {
                self.pushed = Some(body.clone());
                ok(body.clone())
            }
            ("POST", ["pulls"]) => {
                assert_eq!(body["base"], "main");
                ok(json!({"number": 12, "html_url": "https://elsewhere.test/"}))
            }
            // A push starts a review too, which has its own tests.
            ("POST", ["check-runs"]) | ("PATCH", ["check-runs", _]) => refuse(403),
            other => panic!("nobody expected {other:?}"),
        }
    }
}

struct Site {
    hub: Arc<Mutex<Hub>>,
    pool: PgPool,
    router: Router,
    _stop: DropGuard,
}

impl Site {
    async fn start(pool: PgPool, mode: Mode, hub: Hub) -> Self {
        let hub = Arc::new(Mutex::new(hub));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let outside = Router::new().fallback(handle).with_state(hub.clone());
        tokio::spawn(async { axum::serve(listener, outside).await.unwrap() });
        let (router, stop) = serve_with(pool.clone(), mode, &url, |app| {
            app.public_url = PublicUrl::parse(ORIGIN).unwrap();
        })
        .await;
        Self {
            hub,
            pool,
            router,
            _stop: stop,
        }
    }

    fn hub(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap()
    }

    async fn send(&self, request: HttpRequest<Body>) -> Response {
        self.router.clone().oneshot(request).await.unwrap()
    }

    /// The text of a page in the panel.
    async fn page(&self, url: &str, cookie: &str) -> String {
        text(self.send(get(url, cookie)).await).await
    }

    /// Tells the server about a commit of the pull request, and returns what it answers.
    async fn push(&self, head: &str, action: &str) -> StatusCode {
        let mut event = opened(head);
        event["action"] = json!(action);
        self.send(webhook(&event, &WEBHOOK_SECRET)).await.status()
    }

    async fn ask(&self, comment: i64) {
        let event = json!({
            "action": "created", "installation": {"id": 5},
            "repository": {"id": 9, "full_name": "acme/web"},
            "issue": {"number": 7, "pull_request": {}},
            "comment": {"id": comment, "body": "/prove", "user": {"login": "dev"}},
        });
        let body = event.to_string().into_bytes();
        let answer = self
            .send(signed("issue_comment", body, &WEBHOOK_SECRET))
            .await;
        assert_eq!(answer.status(), StatusCode::ACCEPTED);
    }

    async fn until(&self, what: &str, is_done: impl AsyncFn() -> bool) {
        let began = Instant::now();
        while began.elapsed() < PATIENCE {
            if is_done().await {
                return;
            }
            // Nobody has to sit through the pauses between two looks at a run.
            sqlx::query("UPDATE proofs SET available_at = now() WHERE available_at > now()")
                .execute(&self.pool)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let rows: Vec<(i64, String, i32)> =
            sqlx::query_as("SELECT id, status::text, attempts FROM proofs ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .unwrap();
        let reviews: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT status::text, error FROM reviews ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .unwrap();
        panic!("gave up waiting until {what}: {rows:?}, {reviews:?}");
    }

    async fn wait_for(&self, status: &str, count: i64) {
        let what = format!("{count} proofs are {status}");
        self.until(&what, async || self.count(status).await == count)
            .await;
    }

    async fn count(&self, status: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM proofs WHERE status::text = $1")
            .bind(status)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Waits for the end of one proof and returns its result.
    async fn result(&self) -> Value {
        self.wait_for("done", 1).await;
        sqlx::query_scalar("SELECT result FROM proofs WHERE status = 'done'")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    fn last_comment(&self) -> String {
        self.hub().comments.last().unwrap().1.clone()
    }

    async fn show_previews(&self) {
        let cookie = sign_in(&self.router).await;
        let body = "previews=true";
        let saved = self
            .send(form("/settings/previews", &cookie, "same-origin", body))
            .await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    }
}

async fn handle(State(hub): State<Arc<Mutex<Hub>>>, request: Request) -> Response {
    let (head, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let query = head.uri.query().unwrap_or_default().to_owned();
    // The real runner takes minutes, which must not hold up the server under test.
    tokio::task::spawn_blocking(move || {
        let mut hub = hub.lock().unwrap();
        hub.answer(head.method.as_str(), head.uri.path(), &query, &body)
    })
    .await
    .unwrap()
}

fn step(action: &str, role: Option<&str>, target: &str, value: &str) -> Value {
    json!({"action": action, "role": role, "target": target, "value": value})
}

fn check(target: &str) -> Value {
    json!({"kind": "text", "role": null, "target": target, "value": ""})
}

fn search(customer: &str) -> Value {
    json!([
        step("open", None, "/invoices", ""),
        step("fill", None, "Customer", customer),
        step("click", Some("button"), "Search", ""),
    ])
}

fn plan() -> Value {
    json!({
        "claims": [{
            "title": "The invoice list shows the unpaid total",
            "steps": [step("open", None, "/invoices", "")], "checks": [check(TOTAL)],
        }],
        "flows": [{
            "title": "The search finds a customer", "steps": search("north"),
            "checks": [check("Northwind")],
        }],
        "cannot_test": [],
    })
}

/// What a page showed after the last step, or the step that could not be done.
#[derive(Clone, Copy)]
enum Page {
    Shows(&'static str),
    StuckAt(usize),
}

fn attempt(item: &Value, page: Page) -> Value {
    let steps = item["steps"].as_array().unwrap().len();
    let (stopped, done, checks, text) = match page {
        Page::Shows(text) => {
            let checks = item["checks"].as_array().unwrap().iter();
            let checks: Vec<bool> = checks
                .map(|check| match check["path"].as_str() {
                    // The runner compares it with the address of the page, without a part after "#".
                    Some(path) => path == "/invoices",
                    None => text.contains(check["text"].as_str().unwrap()),
                })
                .collect();
            (Value::Null, steps, checks, text)
        }
        Page::StuckAt(step) => (
            json!({"step": step, "why": "not_found"}),
            step,
            vec![],
            "Page",
        ),
    };
    json!({
        "stopped": stopped, "steps_ms": vec![200; done], "checks": checks, "checked_ms": 4200,
        "address": "/invoices", "text": text, "outline": "- heading \"Invoices\"",
        "page_errors": [], "server_errors": [], "target": [138, 242], "length_ms": 6000,
    })
}

/// A result as the runner program writes it, for the pages that each item saw.
fn report(inputs: &Value, run: i64, pages: impl Fn(&str) -> (Page, Page)) -> Value {
    let order: Value = serde_json::from_str(inputs["order"].as_str().unwrap()).unwrap();
    let side = json!({"problem": null, "seconds": 2, "log": "listening"});
    let mut items = json!({});
    for item in order["items"].as_array().unwrap() {
        let id = item["id"].as_str().unwrap();
        let (old, new) = pages(id);
        items[id] = json!({
            "old": vec![attempt(item, old); 2], "new": vec![attempt(item, new); 3],
        });
    }
    json!({
        "format": 1, "proof": order["proof"], "run": run.to_string(), "attempt": "1",
        "base": inputs["base"], "head": inputs["head"], "out_of_time": false,
        "old": side, "new": side, "items": items,
    })
}

fn pack(report: &Value, more: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut add = |name: &str, bytes: &[u8]| {
        archive.start_file(name, options).unwrap();
        archive.write_all(bytes).unwrap();
    };
    add("result.json", report.to_string().as_bytes());
    for id in report["items"].as_object().unwrap().keys() {
        for side in ["old", "new"] {
            add(&format!("{id}-{side}-start.png"), &PICTURE);
            add(&format!("{id}-{side}-end.png"), &PICTURE);
            add(&format!("{id}-{side}.webm"), VIDEO);
        }
    }
    for (name, bytes) in more {
        add(name, bytes);
    }
    archive.finish().unwrap().into_inner()
}

fn runner(pages: impl Fn(&str) -> (Page, Page) + Send + Sync + 'static) -> Runner {
    Arc::new(move |inputs, run| Some(pack(&report(inputs, run, &pages), &[])))
}

fn good(id: &str) -> (Page, Page) {
    match id {
        "c1" => (Page::Shows("Invoices"), Page::Shows(TOTAL)),
        _ => (Page::Shows("Northwind"), Page::Shows("Northwind")),
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_good_change_is_proven_and_shown(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.show_previews().await;
    site.ask(1).await;
    // The same comment can arrive twice.
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
    assert_eq!(result["items"][1]["verdict"], "same", "{result}");

    let comment = site.last_comment();
    for part in [
        "proof-matches.svg",
        "**Proven** 1 · **Failed** 0 · **Got worse** 0 · **Not checked** 0",
        "### The invoice list shows the unpaid total",
        "**Before**",
        "**After**",
        "/before.gif",
        "/after.gif",
        "?item=c1&side=new&t=4#c1",
        "**No regressions found**",
        "| All passed |",
        "Proof on `aaaaaaa`",
        "never blocks a merge",
    ] {
        assert!(comment.contains(part), "{part} is missing in {comment}");
    }
    assert!(comment.ends_with("<!-- ai-review-proof -->"), "{comment}");
    {
        let hub = site.hub();
        assert_eq!(hub.comments.len(), 1);
        assert_eq!(hub.runs.len(), 1);
        assert_eq!(hub.runs[0].inputs["runner"], "ubuntu-24.04-arm");
        assert_eq!(hub.runs[0].inputs["base"], BASE);
        // It reports in a comment, and never approves, merges or marks a commit.
        let is_harmless =
            |write: &String| write.contains("/comments") || write.ends_with("/dispatches");
        assert!(hub.writes.iter().all(is_harmless), "{:?}", hub.writes);
    }

    // GitHub shows the previews without signing in, and nothing else can be had that way.
    let start = comment.find("/proof-preview/").unwrap();
    let address = comment[start..].split('"').next().unwrap();
    let preview = site.send(get(address, "")).await;
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(preview.headers()["content-type"], "image/gif");
    let wrong = address.replace(|c: char| c.is_ascii_digit(), "f");
    for hidden in [
        wrong.as_str(),
        &address.replace("before.gif", "c1-new.webm"),
        &address.replace("before.gif", "result.json"),
    ] {
        let answer = site.send(get(hidden, "")).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{hidden}");
    }
    for private in [
        "/proofs/1/files/c1-new.webm",
        "/agent-setup/proofs",
        "/agent-setup/proofs/results",
    ] {
        let answer = site.send(get(private, "")).await;
        assert_eq!(answer.headers()[LOCATION], "/sign-in");
    }

    // A link in the comment leads through the sign-in to the right moment.
    let link = "/proofs/1?item=c1&side=new&t=4";
    let answer = site.send(get(link, "")).await;
    let next = "/sign-in?next=/proofs/1%3Fitem%3Dc1%26side%3Dnew%26t%3D4%23c1";
    assert_eq!(answer.headers()[LOCATION], next);
    let mut from_github = get(link, "");
    let headers = from_github.headers_mut();
    headers.insert("sec-fetch-site", "cross-site".parse().unwrap());
    let answer = text(site.send(from_github).await).await;
    assert!(answer.contains(&format!("url={next}\"")), "{answer}");
    let password = PASSWORD.replace(' ', "+");
    let body = format!("password={password}&next=%2Fproofs%2F1");
    let answer = site.send(form("/sign-in", "", "same-origin", &body)).await;
    assert_eq!(answer.headers()[LOCATION], "/proofs/1");
    let body = format!("password={password}&next=https%3A%2F%2Fevil.test%2Fproofs%2F1");
    let answer = site.send(form("/sign-in", "", "same-origin", &body)).await;
    assert_eq!(answer.headers()[LOCATION], "/");

    let cookie = sign_in(&site.router).await;
    let signed_in = site.send(get(next, &cookie)).await;
    assert_eq!(signed_in.headers()[LOCATION], format!("{link}#c1").as_str());
    let evil = "/sign-in?next=https%3A%2F%2Fevil.test%2Fproofs%2F1";
    let signed_in = site.send(get(evil, &cookie)).await;
    assert_eq!(signed_in.headers()[LOCATION], "/");
    let moved = site.send(get(link, &cookie)).await;
    let full = "/agent-setup/proofs/results/1/full?item=c1&side=new&t=4";
    assert_eq!(moved.headers()[LOCATION], full);
    let page = site.page(full, &cookie).await;
    assert!(page.contains("c1-new.webm#t=4"), "{page}");
    let mut part = get("/proofs/1/files/c1-new.webm", &cookie);
    part.headers_mut()
        .insert(RANGE, "bytes=0-3".parse().unwrap());
    let part = site.send(part).await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers()["content-type"], "video/webm");
    let part = to_bytes(part.into_body(), 100).await.unwrap();
    assert_eq!(&part[..], &VIDEO[..4]);
    let page = site.page("/agent-setup/proofs/results", &cookie).await;
    assert!(page.contains("Matches"), "{page}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_broken_change_never_passes(pool: PgPool) {
    let broken = runner(|id| match id {
        "c1" => (
            Page::Shows("Invoices"),
            Page::Shows("Unpaid total: $650.00"),
        ),
        other => good(other),
    });
    let site = Site::start(pool, Mode::Live, Hub::new(broken)).await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "failed", "{result}");
    let comment = site.last_comment();
    assert!(comment.contains("proof-failed.svg"), "{comment}");
    // Nothing is public until the owner says so.
    assert!(!comment.contains("proof-preview"), "{comment}");
    let token: String = sqlx::query_scalar("SELECT preview_token FROM proofs")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let address = format!("/proof-preview/{token}/after.gif");
    let answer = site.send(get(&address, "")).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

/// The page is right, but the runner cannot see the part after "#".
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_address_that_cannot_be_compared_is_no_failure(pool: PgPool) {
    let pages = runner(|id| good(if id == "c2" { "c1" } else { id }));
    let mut hub = Hub::new(pages);
    let address = json!({"kind": "address", "role": null, "target": "/invoices#open", "value": ""});
    let mut claim = hub.plan["claims"][0].clone();
    claim["title"] = json!("The list opens at the open invoices");
    claim["checks"] = json!([check(TOTAL), address]);
    hub.plan["claims"].as_array_mut().unwrap().push(claim);
    let site = Site::start(pool, Mode::Live, hub).await;
    site.ask(1).await;
    let result = site.result().await;
    let comment = site.last_comment();
    let counts = "**Proven** 1 · **Failed** 0 · **Got worse** 0 · **Not checked** 1";
    assert!(comment.contains(counts), "{comment}");
    let title = "The list opens at the open invoices";
    assert_eq!(result["gaps"][0]["title"], title, "{result}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_regression_is_shown_first_and_silent_mode_posts_nothing(pool: PgPool) {
    let regression = runner(|id| match id {
        "f1" => (Page::Shows("Northwind"), Page::Shows("Nothing found")),
        other => good(other),
    });
    let site = Site::start(pool, Mode::Silent, Hub::new(regression)).await;
    site.show_previews().await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven");
    assert_eq!(result["items"][1]["verdict"], "regression");
    {
        let hub = site.hub();
        assert!(hub.comments.is_empty());
        assert!(
            hub.writes
                .iter()
                .all(|write| write.ends_with("/dispatches"))
        );
    }
    let token: String = sqlx::query_scalar("SELECT preview_token FROM proofs")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let answer = site
        .send(get(&format!("/proof-preview/{token}/after.gif"), ""))
        .await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let cookie = sign_in(&site.router).await;
    let full = "/agent-setup/proofs/results/1/full";
    let page = site.page(full, &cookie).await;
    assert!(page.contains("Got worse"), "{page}");
    let gif = site.send(get("/proofs/1/files/after.gif", &cookie)).await;
    assert_eq!(gif.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_second_look_can_take_a_proof_away(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().agrees = false;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "not_checked");
    assert!(site.last_comment().contains("proof-not-checked.svg"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn results_that_do_not_belong_to_the_run_are_refused(pool: PgPool) {
    type Change = fn(&mut Value);
    let changes: [Change; 4] = [
        |report| report["proof"] = json!("guessed"),
        |report| report["run"] = json!("99"),
        |report| report["head"] = json!(BASE),
        |report| report["format"] = json!(9),
    ];
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    for (number, change) in (1..).zip(changes) {
        site.hub().runner = Arc::new(move |inputs, run| {
            let mut report = report(inputs, run, good);
            change(&mut report);
            Some(pack(&report, &[]))
        });
        site.ask(number).await;
        site.wait_for("done", number).await;
        let comment = site.last_comment();
        assert!(comment.contains("proof-not-checked.svg"), "{comment}");
        assert!(comment.contains("was not accepted"), "{comment}");
    }
    let files = number(&site.pool, "SELECT count(*) FROM proof_files").await;
    assert_eq!(files, 0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn hostile_archives_are_refused(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    let hostile: [(&str, &[u8]); 3] = [
        ("../../etc/cron.d/x", b"* * * * * root id"),
        ("c1-new-end.svg", b"<svg onload=alert(1)>"),
        ("index.html", b"<script>alert(1)</script>"),
    ];
    for (number, file) in (1..).zip(hostile) {
        site.hub().runner =
            Arc::new(move |inputs, run| Some(pack(&report(inputs, run, good), &[file])));
        site.ask(number).await;
        site.wait_for("done", number).await;
        assert!(site.last_comment().contains("was not accepted"));
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_people_with_write_access_and_no_forks(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().permission = "read";
    site.ask(1).await;
    site.wait_for("queued", 0).await;
    let left = number(&site.pool, "SELECT count(*) FROM proofs").await;
    assert_eq!(left, 0);
    assert!(site.hub().writes.is_empty());

    site.hub().permission = "write";
    site.hub().is_fork = true;
    site.ask(2).await;
    let result = site.result().await;
    assert!(result["problem"].as_str().unwrap().contains("fork"));
    let hub = site.hub();
    assert!(hub.runs.is_empty() && hub.prompts.is_empty());
    assert!(hub.comments[0].1.contains("comes from a fork"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_new_push_replaces_the_running_proof(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().new_run = ("in_progress", DEFAULT);
    site.ask(1).await;
    site.wait_for("running", 1).await;

    let newer = "cccccccccccccccccccccccccccccccccccccccc";
    site.hub().head = newer.into();
    site.hub().new_run = ("completed", DEFAULT);
    assert!(site.push(newer, "synchronize").await.is_success());
    site.result().await;
    assert_eq!(site.count("replaced").await, 1);
    assert!(site.last_comment().contains("Proof on `ccccccc`"));
    site.until("the old run is stopped", async || {
        site.hub().runs[0].conclusion == Some("cancelled")
    })
    .await;
    let cookie = sign_in(&site.router).await;
    for page in ["1", "1/full"] {
        let page = format!("/agent-setup/proofs/results/{page}");
        let page = site.page(&page, &cookie).await;
        assert!(page.contains("took its place"), "{page}");
        assert!(!page.contains("as soon as there is one"), "{page}");
    }
    let hub = site.hub();
    assert_eq!(hub.runs[1].inputs["head"], newer);
    assert_ne!(hub.runs[0].inputs["order"], hub.runs[1].inputs["order"]);
    assert_eq!(hub.comments.len(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_job_that_blacksmith_leaves_waiting_moves_to_github(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().new_run = ("queued", DEFAULT);
    let ci = "runs-on: blacksmith-2vcpu-ubuntu-2404-arm".to_owned();
    site.hub().files.insert(".github/workflows/ci.yml", ci);
    site.ask(1).await;
    site.wait_for("running", 1).await;
    site.hub().new_run = ("completed", DEFAULT);
    age(&site, 4).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven");
    let hub = site.hub();
    let labels: Vec<_> = hub.runs.iter().map(|run| &run.inputs["runner"]).collect();
    assert_eq!(
        labels,
        ["blacksmith-4vcpu-ubuntu-2404-arm", "ubuntu-24.04-arm"]
    );
    assert_eq!(hub.runs[0].conclusion, Some("cancelled"));
}

/// Moves the start of a running proof into the past, as if minutes had gone by. It waits until no
/// worker holds the proof, which would write the old times back.
async fn age(site: &Site, minutes: i32) {
    site.until("no worker holds the proof", async || {
        let aged = sqlx::query(
            "UPDATE proofs SET dispatched_at = dispatched_at - make_interval(mins => $1),
                               deadline = deadline - make_interval(mins => $1)
             WHERE (status = 'running' OR dispatching) AND leased_until IS NULL",
        )
        .bind(minutes)
        .execute(&site.pool)
        .await
        .unwrap();
        aged.rows_affected() == 1
    })
    .await;
}

async fn store_settings(pool: &PgPool, settings: Value) {
    sqlx::query(
        "INSERT INTO proof_settings (data) VALUES ($1)
         ON CONFLICT (id) DO UPDATE SET data = excluded.data",
    )
    .bind(settings)
    .execute(pool)
    .await
    .unwrap();
}

/// Waits until the server has looked at the run several times.
async fn look_several_times(site: &Site) {
    let claims = async || -> i32 {
        sqlx::query_scalar("SELECT claim FROM proofs")
            .fetch_one(&site.pool)
            .await
            .unwrap()
    };
    let before = claims().await;
    site.until("it is looked at", async || claims().await > before + 3)
        .await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_silent_run_is_given_up_at_the_time_limit(pool: PgPool) {
    // Settings from before there was a time limit to choose mean 30 minutes.
    for (settings, minutes) in [
        (json!({"limit_usd": 2.0}), 30),
        (json!({"limit_minutes": 10}), 10),
        (json!({"limit_minutes": 120}), 120),
    ] {
        sqlx::raw_sql("DELETE FROM proofs; DELETE FROM proof_comments")
            .execute(&pool)
            .await
            .unwrap();
        store_settings(&pool, settings).await;
        let site = Site::start(pool.clone(), Mode::Live, Hub::new(runner(good))).await;
        site.hub().new_run = ("in_progress", DEFAULT);
        site.ask(1).await;
        site.wait_for("running", 1).await;
        assert_eq!(
            site.hub().runs[0].inputs["minutes"],
            minutes.to_string().as_str()
        );
        // The runner has 3 more minutes to upload what it saw.
        age(&site, minutes + 2).await;
        look_several_times(&site).await;
        assert_eq!(site.count("running").await, 1, "{minutes}");
        age(&site, 2).await;
        let result = site.result().await;
        let problem = result["problem"].as_str().unwrap();
        assert!(problem.contains("stopped at its time limit"), "{problem}");
        assert_eq!(site.hub().runs[0].conclusion, Some("cancelled"));
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_started_proof_keeps_its_time_limit(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().new_run = ("queued", DEFAULT);
    let ci = "runs-on: blacksmith-2vcpu-ubuntu-2404-arm".to_owned();
    site.hub().files.insert(".github/workflows/ci.yml", ci);
    site.ask(1).await;
    site.wait_for("running", 1).await;
    store_settings(&site.pool, json!({"limit_minutes": 120})).await;
    // It moves to GitHub, where its second job gets the limit of the first.
    site.hub().new_run = ("in_progress", DEFAULT);
    age(&site, 4).await;
    site.until("it moves", async || site.hub().runs.len() == 2)
        .await;
    site.wait_for("running", 1).await;
    let minutes = site.hub().runs[1].inputs["minutes"].clone();
    // A moment has passed since the first start.
    assert!(minutes == "30" || minutes == "29", "{minutes}");
    age(&site, 34).await;
    let result = site.result().await;
    let problem = result["problem"].as_str().unwrap();
    assert!(problem.contains("stopped at its time limit"), "{problem}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn waiting_for_a_runner_takes_nothing_from_the_time_limit(pool: PgPool) {
    store_settings(&pool, json!({"limit_minutes": 10})).await;
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().new_run = ("queued", DEFAULT);
    site.ask(1).await;
    site.wait_for("running", 1).await;
    let deadline = async || -> time::OffsetDateTime {
        sqlx::query_scalar("SELECT deadline FROM proofs")
            .fetch_one(&site.pool)
            .await
            .unwrap()
    };
    let before = deadline().await;
    look_several_times(&site).await;
    assert!(deadline().await >= before + Duration::from_secs(20));
    // Longer than the time limit, and still not too long for a runner to come.
    age(&site, 14).await;
    look_several_times(&site).await;
    assert_eq!(site.count("running").await, 1);
    age(&site, 2).await;
    let result = site.result().await;
    let problem = result["problem"].as_str().unwrap();
    assert!(problem.contains("No runner was free"), "{problem}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_late_start_takes_nothing_from_the_time_limit(pool: PgPool) {
    store_settings(&pool, json!({"limit_minutes": 10})).await;
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().is_busy = true;
    site.ask(1).await;
    site.until("it could not start", async || !site.hub().is_busy)
        .await;
    age(&site, 40).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
    assert_eq!(site.hub().runs[0].inputs["minutes"], "10");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_lost_answer_does_not_start_a_second_run(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().loses_answer = true;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven");
    assert_eq!(site.hub().runs.len(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_run_from_another_branch_proves_nothing(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    // Not a commit of the default branch, for example because a tag has the same name.
    site.hub().new_run = ("completed", HEAD);
    site.ask(1).await;
    let result = site.result().await;
    let problem = result["problem"].as_str().unwrap();
    assert!(
        problem.contains("did not come from the default branch"),
        "{problem}"
    );
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_test_that_got_stuck_is_tried_once_more(pool: PgPool) {
    let stuck = Arc::new(|inputs: &Value, run: i64| {
        let pages = move |id: &str| match id {
            "f1" if run == 1 => (Page::StuckAt(2), Page::StuckAt(2)),
            other => good(other),
        };
        Some(pack(&report(inputs, run, pages), &[]))
    });
    let mut hub = Hub::new(stuck);
    let mut steps = search("north");
    steps[2] = step("press", None, "Enter", "");
    hub.repaired = steps;
    let site = Site::start(pool, Mode::Live, hub).await;
    site.ask(1).await;
    let result = site.result().await;
    assert_eq!(result["items"][0]["verdict"], "proven", "{result}");
    assert_eq!(result["items"][1]["verdict"], "same", "{result}");
    let hub = site.hub();
    assert_eq!(hub.runs.len(), 2);
    // Only the test that got stuck runs again, and it still checks the same.
    let order: Value = serde_json::from_str(hub.runs[1].inputs["order"].as_str().unwrap()).unwrap();
    assert_eq!(order["items"].as_array().unwrap().len(), 1);
    assert_eq!(order["items"][0]["checks"][0]["text"], "Northwind");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn says_what_is_missing(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    let ask = async |number: i64| {
        site.ask(number).await;
        site.wait_for("done", number).await;
        site.last_comment()
    };
    site.hub().may_start = false;
    assert!(ask(1).await.contains("Actions: Read and write"));
    site.hub().may_start = true;
    let guide = site
        .hub()
        .files
        .insert(".knightsaber/PROOF.md", "nothing".into());
    assert!(ask(2).await.contains("cannot be used"));
    site.hub().files.remove(".knightsaber/PROOF.md");
    assert!(ask(3).await.contains("has no .knightsaber/PROOF.md yet"));
    site.hub()
        .files
        .insert(".knightsaber/PROOF.md", guide.unwrap());
    site.hub()
        .files
        .remove(".github/workflows/knightsaber-proof.yml");
    assert!(
        ask(4)
            .await
            .contains("has no .github/workflows/knightsaber-proof.yml yet")
    );
    assert!(site.hub().runs.is_empty());
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_spending_limit_ends_a_proof(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    store_settings(&site.pool, json!({"limit_usd": 0.0001})).await;
    site.ask(1).await;
    let result = site.result().await;
    assert!(
        result["problem"]
            .as_str()
            .unwrap()
            .contains("spending limit"),
        "{result}"
    );
    assert!(site.hub().prompts.is_empty());
}

/// On the last day of a month, the proof waits for the new one instead.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_monthly_limit_of_a_provider_ends_a_proof(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    sqlx::query("UPDATE providers SET month_usd = 0.0001")
        .execute(&site.pool)
        .await
        .unwrap();
    let is_last_day: bool = sqlx::query_scalar(
        "SELECT extract(month FROM utc_today()) <> extract(month FROM utc_today() + 1)",
    )
    .fetch_one(&site.pool)
    .await
    .unwrap();
    site.ask(1).await;
    if is_last_day {
        let waits = "SELECT count(*) FROM proofs WHERE status = 'queued' AND result IS NULL
                        AND available_at > now() AND leased_until IS NULL AND attempts > 0";
        site.until("the proof waits", async || {
            number(&site.pool, waits).await == 1
        })
        .await;
        assert!(site.hub().prompts.is_empty());
        return;
    }
    let result = site.result().await;
    let expected = "The spending limit for MeshAPI was reached.";
    assert_eq!(result["problem"], expected, "{result}");
    assert!(site.hub().prompts.is_empty());
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn text_from_the_pull_request_stays_text(pool: PgPool) {
    let mut hub = Hub::new(runner(good));
    let nasty = "x](https://evil.test) <img src=x onerror=alert(1)> | @everyone ![a](b)";
    hub.plan["claims"][0]["title"] = json!(nasty);
    hub.plan["cannot_test"] = json!([{"title": nasty, "reason": nasty}]);
    let site = Site::start(pool, Mode::Live, hub).await;
    site.ask(1).await;
    site.result().await;
    let comment = site.last_comment();
    crate_reads_as_text(&comment);
    let cookie = sign_in(&site.router).await;
    let full = "/agent-setup/proofs/results/1/full";
    let page = site.page(full, &cookie).await;
    assert!(!page.contains("<img src=x"), "{page}");
}

fn crate_reads_as_text(comment: &str) {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    for event in Parser::new_ext(comment, Options::ENABLE_TABLES) {
        match event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                assert!(dest_url.starts_with(ORIGIN), "{dest_url}");
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                assert!(!html.contains("onerror"), "{html}");
            }
            _ => {}
        }
    }
    assert!(!comment.contains("@everyone"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn settings_are_checked_and_kept(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent, Hub::new(runner(good))).await;
    let cookie = sign_in(&site.router).await;
    let post =
        |body: &'static str| form("/settings/proofs-and-rules", &cookie, "same-origin", body);
    for body in [
        "runner=auto&proof_usd=1000&proof_minutes=30&reading_usd=1",
        "runner=my-laptop&proof_usd=1&proof_minutes=30&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=9&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=121&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=30.5&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=-30&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=&reading_usd=1",
    ] {
        let refused = site.send(post(body)).await;
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let stored = number(&site.pool, "SELECT count(*) FROM proof_settings").await;
    assert_eq!(stored, 0);
    for body in [
        "runner=auto&proof_usd=1&proof_minutes=10&reading_usd=1",
        "runner=auto&proof_usd=1&proof_minutes=120&reading_usd=1",
        "runner=blacksmith&proof_usd=3.5&proof_minutes=45&reading_usd=1",
    ] {
        let saved = site.send(post(body)).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER, "{body}");
    }
    let stored: Value = sqlx::query_scalar("SELECT data FROM proof_settings")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    let expected = json!({"runner": "blacksmith", "public_previews": false, "limit_usd": 3.5,
                          "limit_minutes": 45,
                          "automatic": {"is_on": false, "repos": [], "a_day": 10, "since": 0}});
    assert_eq!(stored, expected);
}

/// The button needs more than reviews do, so nothing may go wrong where it is not allowed.
#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_button_opens_the_pull_request_that_sets_proofs_up(pool: PgPool) {
    let mut hub = Hub::new(runner(good));
    hub.files.clear();
    hub.is_listed = true;
    let site = Site::start(pool, Mode::Silent, hub).await;
    let cookie = sign_in(&site.router).await;
    let setup = "/agent-setup/proofs/setup";
    let one = format!("{setup}/9");
    let is_known = async || site.page(setup, &cookie).await.contains("acme/web");
    site.until("the repository is listed", is_known).await;
    let page = site.page(setup, &cookie).await;
    for part in [
        "acme/web",
        "Open the pull request",
        "knightsaber setup-proofs acme/web",
    ] {
        assert!(page.contains(part), "{part} is missing in {page}");
    }

    let press = async || site.send(form(&one, &cookie, "same-origin", "")).await;
    let refused = press().await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text(refused).await.contains("may only read code"));
    assert!(site.hub().pushed.is_none());

    // What went wrong while a file was written is said too, and the access ends all the same.
    site.hub().may_write = true;
    site.hub().is_busy = true;
    let failed = press().await;
    assert_eq!(failed.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = text(failed).await;
    assert!(
        page.contains("The pull request was not opened: GitHub answered 502"),
        "{page}"
    );
    assert_eq!(site.hub().writes.last().unwrap(), "access ended");

    let opened = press().await;
    let to = opened.headers()[LOCATION].to_str().unwrap().to_owned();
    assert_eq!(to, format!("{one}?news=opened&pull=12#detail"));
    assert_eq!(site.hub().writes.last().unwrap(), "access ended");
    let page = site.page(to.trim_end_matches("#detail"), &cookie).await;
    // The address is made here and never taken from an answer.
    assert!(
        page.contains("/acme/web/pull/12") && !page.contains("elsewhere.test"),
        "{page}"
    );

    let writes = site.hub().writes.len();
    let again = press().await;
    assert!(
        again.headers()[LOCATION]
            .to_str()
            .unwrap()
            .contains("news=still_open&pull=12")
    );
    assert_eq!(site.hub().writes.len(), writes + 1);
    let unknown = form(&format!("{setup}/10"), &cookie, "same-origin", "");
    assert_eq!(site.send(unknown).await.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn old_proofs_are_deleted(pool: PgPool) {
    sqlx::raw_sql(
        "INSERT INTO proofs
             (comment_id, installation_id, repo_id, repo, number, commenter, preview_token,
              status, created_at, finished_at)
         SELECT id, 5, 9, 'acme/web', id, 'dev', id::text, 'done', now() - age, now() - age
         FROM (VALUES (91, interval '2 days'), (92, interval '31 days')) AS seed (id, age)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let site = Site::start(pool, Mode::Silent, Hub::new(runner(good))).await;
    site.until("the clean-up is done", async || {
        let left: Vec<i64> = sqlx::query_scalar("SELECT number FROM proofs ORDER BY number")
            .fetch_all(&site.pool)
            .await
            .unwrap();
        left == [91]
    })
    .await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn no_model_plans_a_proof_that_the_app_may_not_start(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.hub().may_start = false;
    site.ask(1).await;
    let result = site.result().await;
    let problem = result["problem"].as_str().unwrap();
    assert!(problem.contains("Actions: Read and write"), "{problem}");
    assert!(site.hub().prompts.is_empty(), "a plan was paid for");
}

/// Goes on with what the first release left behind while a review and a reading were running.
#[sqlx::test(migrations = false)]
async fn a_database_from_the_first_release_keeps_its_calls_and_held_money(pool: PgPool) {
    let run = async |sql: &'static str| sqlx::raw_sql(sql).execute(&pool).await.map(drop);
    MIGRATIONS.run_to(20, &pool).await.unwrap();
    run(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status)
         VALUES (5, 9, 'acme/web', 7, 'a', 'main', 'running');
         INSERT INTO reservations (review_id, gateway, model, usd) VALUES (1, 'mesh_api', 'x', 1);
         INSERT INTO reservations (reading_id, gateway, model, usd)
         VALUES (2, 'open_router', 'x', 2);
         INSERT INTO model_calls (review_id, claim, step, gateway, model, input_tokens,
                                  output_tokens, turns, offset_ms, duration_ms, cost_usd,
                                  estimated_usd)
         VALUES (1, 1, 'find', 'open_router', 'x', 1, 1, 1, 0, 1, 1, 0)",
    )
    .await
    .unwrap();
    MIGRATIONS.run(&pool).await.unwrap();
    run("INSERT INTO reservations (proof_id, gateway, model, usd) VALUES (3, 'gemini', 'x', 3)")
        .await
        .unwrap();
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', 'review ' || review_id, 'reading ' || reading_id,
                          'proof ' || proof_id, gateway)
         FROM reservations ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        held,
        [
            "review 1 mesh_api",
            "reading 2 open_router",
            "proof 3 gemini"
        ]
    );
    let calls: Vec<i64> = sqlx::query_scalar("SELECT review_id FROM model_calls")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(calls, [1]);
    let of_the_server = "INSERT INTO reservations (gateway, model, usd) VALUES ('gemini', 'x', 3)";
    assert!(run(of_the_server).await.is_ok());
    let of_two = "INSERT INTO reservations (review_id, proof_id, gateway, model, usd)
                  VALUES (1, 3, 'gemini', 'x', 3)";
    assert!(run(of_two).await.is_err());
}

/// Runs the real runner program in Docker against the sample app. Takes several minutes:
/// `cargo test -p knightsaber-server real_recordings -- --ignored --nocapture`
///
/// `PROOF_SHOTS` names a folder that keeps the comments, previews and recordings.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
#[ignore = "needs Docker and several minutes"]
async fn real_recordings_go_all_the_way(pool: PgPool) {
    let site = Site::start(pool, Mode::Live, Hub::new(runner(good))).await;
    site.show_previews().await;
    let shots = std::env::var_os("PROOF_SHOTS").map(PathBuf::from);
    site.hub().new_run = ("in_progress", DEFAULT);
    let archives: Arc<Mutex<HashMap<i64, Vec<u8>>>> = Arc::default();
    let finished = archives.clone();
    site.hub().runner = Arc::new(move |_, run| finished.lock().unwrap().remove(&run));
    for (number, (version, outcome)) in (1..).zip([
        ("good", "proof-matches.svg"),
        ("broken", "proof-failed.svg"),
        ("regression", "proof-regression.svg"),
    ]) {
        site.ask(number).await;
        while site.count("done").await < number {
            let waiting = {
                let hub = site.hub();
                let mut runs = (1..).zip(&hub.runs);
                let run = runs.find(|(_, run)| run.status == "in_progress");
                run.map(|(id, run)| (id, run.inputs.clone()))
            };
            if let Some((id, inputs)) = waiting {
                let run = tokio::task::spawn_blocking(move || docker(version, &inputs, id));
                let archive = run.await.unwrap();
                archives.lock().unwrap().insert(id, archive);
                let mut hub = site.hub();
                let run = &mut hub.runs[id as usize - 1];
                (run.status, run.conclusion) = ("completed", Some("success"));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let comment = site.last_comment();
        println!("{version}\n{comment}\n");
        assert!(comment.contains(outcome), "{version}: {comment}");
        if let Some(shots) = &shots {
            keep(&site.pool, number, version, &comment, shots).await;
        }
    }
}

/// The app of a pull request: `good`, or `good` with one line that is wrong.
fn app(version: &str) -> String {
    let good = include_str!("../../../../examples/proof-shop/good/server.mjs");
    let (line, wrong) = match version {
        "broken" => (".filter((one) => !one.isPaid)", ""),
        "regression" => (
            "one.customer.toLowerCase().includes(search.toLowerCase())",
            "one.customer.startsWith(search)",
        ),
        _ => return good.to_owned(),
    };
    assert_eq!(good.matches(line).count(), 1, "{version}");
    good.replace(line, wrong)
}

fn docker(version: &str, inputs: &Value, run: i64) -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let work = std::env::temp_dir().join(format!("knightsaber-{version}-{}", std::process::id()));
    let (out, head) = (work.join("out"), work.join("head"));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(&head).unwrap();
    std::fs::write(head.join("server.mjs"), app(version)).unwrap();
    let event = work.join("event.json");
    std::fs::write(&event, json!({"inputs": inputs}).to_string()).unwrap();
    let base = root.join("examples/proof-shop/base");
    let status = std::process::Command::new(root.join("proof-runner/test/run.sh"))
        .args([&base, &head, &event, &out])
        .env("GITHUB_RUN_ID", run.to_string())
        .status()
        .unwrap();
    assert!(status.success());
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for file in std::fs::read_dir(&out).unwrap() {
        let file = file.unwrap();
        let name = file.file_name().into_string().unwrap();
        let options = SimpleFileOptions::default();
        archive.start_file(name, options).unwrap();
        archive
            .write_all(&std::fs::read(file.path()).unwrap())
            .unwrap();
    }
    std::fs::remove_dir_all(&work).unwrap();
    archive.finish().unwrap().into_inner()
}

async fn keep(pool: &PgPool, proof: i64, version: &str, comment: &str, shots: &Path) {
    let folder = shots.join(version);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("comment.md"), comment).unwrap();
    let row: Value = sqlx::query_scalar("SELECT to_jsonb(proofs) FROM proofs WHERE id = $1")
        .bind(proof)
        .fetch_one(pool)
        .await
        .unwrap();
    std::fs::write(folder.join("proof.json"), row.to_string()).unwrap();
    let files: Vec<(String, Vec<u8>)> =
        sqlx::query_as("SELECT name, bytes FROM proof_files WHERE proof_id = $1")
            .bind(proof)
            .fetch_all(pool)
            .await
            .unwrap();
    for (name, bytes) in files {
        std::fs::write(folder.join(name), bytes).unwrap();
    }
}

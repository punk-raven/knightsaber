//! Starts the real program as a workflow does, against a stand-in for GitHub and the models that
//! remembers what was posted.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use std::collections::HashMap;
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const TOKEN: &str = "token-of-the-workflow";
const KEY: &str = "key-of-the-model-provider";
/// The account of every workflow.
const LOGIN: &str = "github-actions[bot]";
const PULL: &str = "/repos/acme/web/pulls/7";
const CHECKS: &str = "/repos/acme/web/check-runs";
const SUMMARIES: &str = "/repos/acme/web/issues/7/comments";
/// An App of somebody's own.
const APP: &str = "acme-reviews[bot]";
const LINE: &str = "total = price";

/// What GitHub knows, and how the model behaves.
struct World {
    /// The only one that the pull request changes.
    file: &'static str,
    head: &'static str,
    /// Whom the token belongs to.
    login: &'static str,
    is_draft: bool,
    author: &'static str,
    /// People by the permission that GitHub reports for them.
    people: HashMap<&'static str, &'static str>,
    summaries: Vec<Value>,
    reviews: Vec<Value>,
    on_lines: Vec<Value>,
    /// The evidence of what the finder reports.
    findings: Vec<&'static str>,
    model_fails: bool,
    /// Whether the model never answers.
    model_hangs: bool,
    /// Whether the token may write checks.
    takes_checks: bool,
    checks: Vec<Value>,
    /// Whether GitHub takes comments on lines.
    takes_lines: bool,
    /// Method, path and body of every request.
    asked: Vec<(String, String, Value)>,
}

#[derive(Clone)]
struct Outside(Arc<Mutex<World>>);

/// How the program ended.
struct Ended {
    is_success: bool,
    /// The exit code, or the signal that ended it.
    status: std::process::ExitStatus,
    /// What a person sees in the log of the workflow.
    log: String,
}

impl From<std::io::Result<Output>> for Ended {
    fn from(output: std::io::Result<Output>) -> Self {
        let output = output.unwrap();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        let log = text(&output.stdout) + &text(&output.stderr);
        assert!(!log.contains(TOKEN) && !log.contains(KEY), "{log}");
        Self {
            is_success: output.status.success(),
            log,
            status: output.status,
        }
    }
}

fn user(login: &str) -> Value {
    let kind = if login.ends_with("[bot]") {
        "Bot"
    } else {
        "User"
    };
    json!({"login": login, "type": kind})
}

fn completion(request: &Value, content: &Value) -> ResponseTemplate {
    // Far fewer would mean that only the start of the prompt was read.
    let read = request.to_string().len() / 4;
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": read, "completion_tokens": 5},
    }))
}

impl World {
    fn model(&self, body: &Value) -> ResponseTemplate {
        if self.model_fails {
            let refusal = json!({"error": {"message": "This model is broken."}});
            return ResponseTemplate::new(400).set_body_json(refusal);
        }
        if self.model_hangs {
            return ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
        }
        let schema = body["response_format"].to_string();
        let answer = if schema.contains("walkthrough") {
            json!({"overview": "Adds totals.", "change_type": "feature", "focus": [],
                   "walkthrough": [{"label": "Totals", "files": ["a.py"], "summary": "New."}]})
        } else if schema.contains("ranking") {
            let numbers: Vec<usize> = (1..=self.findings.len()).collect();
            let decisions = numbers.iter().map(|number| {
                json!({"finding": number, "reason": "", "same_cause_as": null, "tier": "comment"})
            });
            json!({"decisions": decisions.collect::<Value>(), "ranking": numbers})
        } else if schema.contains("set_off_by") {
            json!({"facts": []})
        } else if schema.contains("verdicts") {
            json!({"verdicts": []})
        } else if !schema.contains("missing_tests") {
            json!({"findings": [], "rule_breaks": []})
        } else {
            let findings = self.findings.iter().map(|evidence| {
                // The second line is part of the file but not of the change.
                let line = if *evidence == LINE { 1 } else { 9 };
                json!({
                    "path": "a.py", "start_line": line, "end_line": line, "severity": "must_fix",
                    "category": "functional_correctness", "title": format!("Wrong {evidence}"),
                    "explanation": "Drops tax.", "example": "A cart of $10 costs $10.",
                    "evidence": evidence, "replacement": null,
                })
            });
            json!({
                "findings": findings.collect::<Value>(), "missing_tests": [],
            })
        };
        completion(body, &answer)
    }

    fn github(&mut self, verb: &str, path: &str, body: &Value) -> ResponseTemplate {
        let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        let missing = || ResponseTemplate::new(404).set_body_json(json!({"message": "Not Found"}));
        if let Some(login) = path.strip_prefix("/repos/acme/web/collaborators/") {
            let login = login.trim_end_matches("/permission");
            let permission = self.people.get(login);
            return permission.map_or_else(missing, |own| ok(json!({"permission": own})));
        }
        if let Some(id) = path.strip_prefix("/repos/acme/web/issues/comments/") {
            let id: u64 = id.parse().unwrap();
            let mut comments = self.summaries.iter_mut();
            let Some(comment) = comments.find(|comment| comment["id"] == id) else {
                return missing();
            };
            if comment["user"]["login"] != self.login {
                let refusal = json!({"message": "Resource not accessible by integration"});
                return ResponseTemplate::new(403).set_body_json(refusal);
            }
            comment["body"] = body["body"].clone();
            return ok(json!({"id": 1}));
        }
        match (verb, path) {
            ("POST", "/graphql") => ok(json!({"data": {"viewer": {"login": self.login}}})),
            ("GET", PULL) => ok(json!({
                "title": "Add totals", "body": null, "state": "open", "draft": self.is_draft,
                "changed_files": 1, "head": {"sha": self.head, "ref": "totals"},
                "base": {"ref": "main"}, "user": user(self.author),
                // A member of the organization need not have write access.
                "author_association": "MEMBER",
            })),
            ("GET", "/repos/acme/web/pulls/7/files") => ok(json!([{
                "filename": self.file, "status": "added", "sha": "blob", "changes": 1,
                "patch": format!("@@ -0,0 +1 @@\n+{LINE}"),
            }])),
            ("GET", "/repos/acme/web/git/blobs/blob") => ResponseTemplate::new(200)
                .set_body_string(format!("{LINE}\n\n\n\n\n\n\n\nrounded = floor(total)\n")),
            ("GET", SUMMARIES) => ok(json!(self.summaries)),
            ("GET", "/repos/acme/web/pulls/7/reviews") => ok(json!(self.reviews)),
            ("GET", "/repos/acme/web/pulls/7/comments") => ok(json!(self.on_lines)),
            ("POST", SUMMARIES) => {
                let id = 100 + self.summaries.len();
                self.summaries
                    .push(json!({"id": id, "body": body["body"], "user": user(self.login)}));
                ok(json!({"id": id}))
            }
            ("POST", "/repos/acme/web/pulls/7/reviews") => {
                let comments = body["comments"].as_array().unwrap();
                if !self.takes_lines && !comments.is_empty() {
                    let refusal = json!({"message": "Unprocessable Entity"});
                    return ResponseTemplate::new(422).set_body_json(refusal);
                }
                for comment in comments {
                    let id = 200 + self.on_lines.len();
                    self.on_lines.push(json!({
                        "id": id, "body": comment["body"], "line": comment["line"],
                        "user": user(self.login),
                        "html_url": format!("https://github.com/acme/web/pull/7#discussion_r{id}"),
                    }));
                }
                self.reviews
                    .push(json!({"id": 1, "body": body["body"], "user": user(self.login)}));
                ok(json!({"id": 1}))
            }
            ("POST" | "PATCH", _) if path.starts_with(CHECKS) && !self.takes_checks => {
                let refusal = json!({"message": "Resource not accessible by integration"});
                ResponseTemplate::new(403).set_body_json(refusal)
            }
            ("POST", CHECKS) => {
                self.checks.push(body.clone());
                ok(json!({"id": self.checks.len()}))
            }
            ("PATCH", "/repos/acme/web/check-runs/1") => {
                let changes = body.as_object().unwrap().clone();
                self.checks[0].as_object_mut().unwrap().extend(changes);
                ok(json!({"id": 1}))
            }
            _ => missing(),
        }
    }
}

impl Respond for Outside {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let (verb, path) = (request.method.as_str(), request.url.path());
        let body: Value = request.body_json().unwrap_or_default();
        let of_model = ["/models", "/chat", "/props", "/api/"];
        let is_for_model = of_model.iter().any(|own| path.starts_with(own));
        let secret = if is_for_model { KEY } else { TOKEN };
        let mut world = self.0.lock().unwrap();
        world
            .asked
            .push((verb.to_owned(), path.to_owned(), body.clone()));
        if path == "/prices" {
            return ResponseTemplate::new(200).set_body_json(json!({"groq": {"models": {
                "large": {"structured_output": true, "cost": {"input": 1, "output": 5}},
                "small": {"structured_output": true, "cost": {"input": 0.2, "output": 1}},
            }}}));
        }
        let sent = request.headers.get("authorization").unwrap();
        assert_eq!(sent.to_str().unwrap(), format!("Bearer {secret}"));
        match path {
            "/models" => ResponseTemplate::new(200).set_body_json(json!({
                "object": "list", "data": [{"id": "large"}, {"id": "small"}],
            })),
            "/chat/completions" => world.model(&body),
            _ => world.github(verb, path, &body),
        }
    }
}

/// A repository on GitHub with an open pull request.
struct Site {
    server: MockServer,
    outside: Outside,
    folder: TempDir,
}

impl Site {
    async fn new() -> Self {
        let outside = Outside(Arc::new(Mutex::new(World {
            head: "abc1234def",
            file: "a.py",
            login: LOGIN,
            is_draft: false,
            author: "dev",
            people: HashMap::from([("dev", "write"), ("boss", "admin"), ("reader", "read")]),
            summaries: Vec::new(),
            reviews: Vec::new(),
            on_lines: Vec::new(),
            findings: vec![LINE],
            model_fails: false,
            model_hangs: false,
            takes_checks: true,
            checks: Vec::new(),
            takes_lines: true,
            asked: Vec::new(),
        })));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(outside.clone())
            .mount(&server)
            .await;
        Self {
            server,
            outside,
            folder: TempDir::new().unwrap(),
        }
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.outside.0.lock().unwrap()
    }

    /// Runs with one provider key and nothing else that a person would have to set.
    async fn run(&self, name: &str, event: &Value) -> Ended {
        self.run_with(name, event, &[("GROQ_API_KEY", KEY)]).await
    }

    async fn run_with(&self, name: &str, event: &Value, settings: &[(&str, &str)]) -> Ended {
        Ended::from(self.start(name, event, settings).wait_with_output().await)
    }

    fn start(&self, name: &str, event: &Value, settings: &[(&str, &str)]) -> Child {
        let path = self.folder.path().join("event.json");
        std::fs::write(&path, event.to_string()).unwrap();
        Command::new(env!("CARGO_BIN_EXE_knightsaber-action"))
            .env_clear()
            .env("GITHUB_EVENT_NAME", name)
            .env("GITHUB_EVENT_PATH", path)
            .env("GITHUB_REPOSITORY", "acme/web")
            .env("GITHUB_API_URL", self.server.uri())
            .env("GITHUB_RUN_ID", "42")
            .env("GITHUB_TOKEN", TOKEN)
            .env("MAX_USD", "3")
            .env("GROQ_URL", self.server.uri())
            .env("PRICE_CATALOG_URL", format!("{}/prices", self.server.uri()))
            // A secret that does not exist arrives like this.
            .env("OPENAI_API_KEY", "")
            .env("RUST_LOG", "trace")
            .envs(settings.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    /// Checks that the run was green, said why it did nothing, and neither posted nor paid.
    fn assert_did_nothing(&self, ended: &Ended, why: &str) {
        let Ended {
            is_success, log, ..
        } = ended;
        assert!(*is_success && log.contains(why), "{log}");
        assert_eq!(log.lines().count(), 1, "{log}");
        self.assert_untouched();
    }

    fn assert_untouched(&self) {
        let world = self.world();
        for (verb, path, _) in &world.asked {
            let is_harmless = verb == "GET" || path == "/graphql";
            assert!(is_harmless && path != "/models", "{verb} {path}");
        }
    }
}

fn pull_request(action: &str, head: &str) -> Value {
    json!({"action": action, "number": 7, "pull_request": {
        "title": "::error::Add totals", "head": {"sha": head, "repo": {"id": 9}},
        "base": {"repo": {"id": 9}},
    }})
}

fn from_fork() -> Value {
    let mut event = pull_request("opened", "abc1234def");
    event["pull_request"]["head"]["repo"]["id"] = json!(10);
    event
}

fn comment(login: &str, body: &str) -> Value {
    json!({"action": "created", "issue": {"number": 7, "pull_request": {}},
           "comment": {"body": body, "user": user(login)}})
}

fn text(posted: &Value) -> &str {
    posted["body"].as_str().unwrap()
}

#[tokio::test]
async fn the_first_review_posts_a_summary_and_a_comment_on_the_line() {
    let site = Site::new().await;
    let event = pull_request("opened", "abc1234def");
    let Ended {
        is_success, log, ..
    } = site.run("pull_request", &event).await;
    assert!(is_success, "{log}");
    assert!(log.contains("Using large to find problems and small for the rest"));
    assert!(log.contains("Findings: 1, new comments: 1"), "{log}");

    let world = site.world();
    let ([summary], [on_line], [review]) = (
        &world.summaries[..],
        &world.on_lines[..],
        &world.reviews[..],
    ) else {
        panic!("{:?}", world.asked);
    };
    let summary = text(summary);
    assert!(summary.contains("Adds totals.") && summary.contains("`abc1234`"));
    assert!(summary.contains("https://github.com/acme/web/pull/7#discussion_r200"));
    assert!(text(on_line).contains("**Wrong total = price**"));
    assert!(text(review).starts_with("1 finding."));
    let used = |model: &str| {
        let mut asked = world.asked.iter();
        asked.any(|(_, _, body)| body["model"] == model)
    };
    assert!(used("large") && used("small"));
    let mut asked = world.asked.iter();
    assert!(asked.any(|(_, path, _)| path.contains("/tarball/")));
}

#[tokio::test]
async fn a_second_push_updates_the_summary_and_repeats_nothing() {
    let site = Site::new().await;
    // The second one lies outside the diff, where GitHub takes no comment.
    site.world().findings = vec![LINE, "rounded = floor(total)"];
    let event = pull_request("opened", "abc1234def");
    let first = site.run("pull_request", &event).await;
    assert!(first.is_success, "{}", first.log);
    assert!(text(&site.world().reviews[0]).contains("Wrong rounded"));

    site.world().head = "fed9876abc";
    let event = pull_request("synchronize", "fed9876abc");
    let second = site.run("pull_request", &event).await;
    assert!(
        second.log.contains("Findings: 2, new comments: 0"),
        "{}",
        second.log
    );
    let world = site.world();
    assert_eq!((world.on_lines.len(), world.reviews.len()), (1, 1));
    let [summary] = &world.summaries[..] else {
        panic!("{:?}", world.summaries);
    };
    let summary = text(summary);
    assert!(summary.contains("`fed9876`"), "{summary}");
    assert!(summary.contains("Wrong total") && summary.contains("Wrong rounded"));
    assert!(summary.contains("#discussion_r200"));
}

#[tokio::test]
async fn what_github_refuses_on_a_line_is_told_once_in_the_review() {
    let site = Site::new().await;
    site.world().takes_lines = false;
    let event = pull_request("opened", "abc1234def");
    for _ in 0..2 {
        let ended = site.run("pull_request", &event).await;
        assert!(ended.is_success, "{}", ended.log);
    }
    let world = site.world();
    assert!(world.on_lines.is_empty());
    let [review] = &world.reviews[..] else {
        panic!("{:?}", world.reviews);
    };
    assert!(text(review).contains("Wrong total"));
}

#[tokio::test]
async fn markers_of_somebody_else_are_not_believed() {
    let site = Site::new().await;
    let event = pull_request("opened", "abc1234def");
    site.run("pull_request", &event).await;
    {
        let mut world = site.world();
        let world = &mut *world;
        // The same texts, but written by a person and by another bot.
        for (list, login) in [
            (&mut world.summaries, "mallory"),
            (&mut world.on_lines, "other-app[bot]"),
            (&mut world.reviews, "mallory"),
        ] {
            list[0]["user"] = user(login);
        }
    }
    let forged = text(&site.world().summaries[0]).to_owned();
    let ended = site.run("pull_request", &event).await;
    assert!(ended.log.contains("new comments: 1"), "{}", ended.log);
    let world = site.world();
    assert_eq!((world.summaries.len(), world.on_lines.len()), (2, 2));
    assert_eq!(text(&world.summaries[0]), forged);
}

#[tokio::test]
async fn a_fork_and_a_draft_and_a_bot_end_well_without_a_review() {
    let site = Site::new().await;
    let ended = site.run_with("pull_request", &from_fork(), &[]).await;
    site.assert_did_nothing(
        &ended,
        "comes from a fork, and GitHub gives such a run no secrets",
    );
    assert!(site.world().asked.is_empty());

    let event = pull_request("opened", "abc1234def");
    site.world().is_draft = true;
    let ended = site.run("pull_request", &event).await;
    site.assert_did_nothing(&ended, "is a draft");
    let ended = site.run("issue_comment", &comment("dev", "/review")).await;
    site.assert_did_nothing(&ended, "is a draft");

    site.world().is_draft = false;
    site.world().author = "dependabot[bot]";
    let ended = site.run_with("pull_request", &event, &[]).await;
    site.assert_did_nothing(&ended, "a bot opened the pull request");
    let older = pull_request("synchronize", "0000000000");
    site.world().author = "dev";
    let ended = site.run("pull_request", &older).await;
    site.assert_did_nothing(&ended, "there is a newer commit");
}

#[tokio::test]
async fn only_someone_with_write_access_can_let_a_stranger_spend_money() {
    let site = Site::new().await;
    for author in ["stranger", "reader"] {
        site.world().author = author;
        let ended = site.run("pull_request_target", &from_fork()).await;
        site.assert_did_nothing(&ended, "the author has no write access");
        let ended = site.run("issue_comment", &comment(author, "/review")).await;
        site.assert_did_nothing(&ended, "only people with write access");
    }

    let asked = comment("boss", "Looks safe.\r\n/review");
    let ended = site.run("issue_comment", &asked).await;
    assert!(ended.is_success, "{}", ended.log);
    assert_eq!(site.world().on_lines.len(), 1);
}

#[tokio::test]
async fn a_trusted_author_can_use_a_fork_when_the_event_has_secrets() {
    let site = Site::new().await;
    let ended = site.run("pull_request_target", &from_fork()).await;
    assert!(ended.is_success, "{}", ended.log);
    assert_eq!(site.world().summaries.len(), 1);
}

#[tokio::test]
async fn it_never_guesses_which_provider_to_pay() {
    let site = Site::new().await;
    let event = pull_request("opened", "abc1234def");
    let key = ("GROQ_API_KEY", KEY);
    let cases: [(&[(&str, &str)], &str); 4] = [
        (&[], "there is no key of a model provider"),
        (
            &[key, ("MISTRAL_API_KEY", KEY)],
            "there are keys for Mistral and Groq",
        ),
        (
            &[key, ("FINDER_MODEL", "groq:large")],
            "set all of FINDER_MODEL",
        ),
        (
            &[
                key,
                ("FINDER_MODEL", "groq:large"),
                ("VERIFIER_MODEL", "mistral:other"),
                ("SUMMARIZER_MODEL", "groq:small"),
            ],
            "VERIFIER_MODEL: set MISTRAL_API_KEY",
        ),
    ];
    for (settings, why) in cases {
        let Ended {
            is_success, log, ..
        } = site.run_with("pull_request", &event, settings).await;
        assert!(!is_success, "{log}");
        assert!(log.starts_with("::error title=knightsaber::"), "{log}");
        assert!(log.contains(why), "{log}");
        site.assert_untouched();
    }
}

#[tokio::test]
async fn named_models_are_used_as_they_are() {
    let site = Site::new().await;
    let url = site.server.uri();
    let settings = [
        ("OWN_SERVER_URL", url.as_str()),
        ("OWN_SERVER_API_KEY", KEY),
        ("FINDER_MODEL", "ownserver:one"),
        ("VERIFIER_MODEL", "ownserver:two"),
        ("SUMMARIZER_MODEL", "ownserver:three"),
    ];
    let event = pull_request("opened", "abc1234def");
    let ended = site.run_with("pull_request", &event, &settings).await;
    assert!(ended.is_success, "{}", ended.log);
    let world = site.world();
    let mut models: Vec<&str> = world
        .asked
        .iter()
        .filter_map(|(_, _, body)| body["model"].as_str())
        .collect();
    models.sort_unstable();
    models.dedup();
    assert_eq!(models, ["one", "three", "two"]);
}

#[tokio::test]
async fn a_failing_model_fails_the_run_and_posts_nothing() {
    let site = Site::new().await;
    site.world().model_fails = true;
    let event = pull_request("opened", "abc1234def");
    let Ended {
        is_success, log, ..
    } = site.run("pull_request", &event).await;
    assert!(!is_success);
    assert!(
        log.contains("::error title=knightsaber::") && log.contains("This model is broken."),
        "{log}"
    );
    let world = site.world();
    assert!(world.summaries.is_empty() && world.reviews.is_empty());
}

#[tokio::test]
async fn the_limit_holds_before_the_first_call() {
    let site = Site::new().await;
    let event = pull_request("opened", "abc1234def");
    let settings = [("GROQ_API_KEY", KEY), ("MAX_USD", "0.0001")];
    let ended = site.run_with("pull_request", &event, &settings).await;
    assert!(!ended.is_success);
    assert!(ended.log.contains("the spending limit"), "{}", ended.log);
    let world = site.world();
    let mut asked = world.asked.iter();
    assert!(asked.all(|(_, path, _)| path != "/chat/completions"));
}

/// Checks how the only check ended.
fn assert_ended(world: &World, conclusion: &str, title: &str) {
    let [check] = &world.checks[..] else {
        panic!("{:?}", world.checks);
    };
    assert_eq!(check["name"], "knightsaber");
    assert_eq!(check["head_sha"], "abc1234def");
    assert_eq!(check["status"], "completed", "{check}");
    assert_eq!(check["conclusion"], conclusion, "{check}");
    assert_eq!(check["output"]["title"], title, "{check}");
}

#[tokio::test]
async fn foreign_code_alone_is_named_in_the_log_and_costs_nothing() {
    let site = Site::new().await;
    site.world().file = "vendor/a.py";
    site.world().login = APP;
    let event = pull_request("opened", "abc1234def");
    let Ended {
        is_success, log, ..
    } = site.run("pull_request", &event).await;
    assert!(is_success, "{log}");
    assert!(log.contains("vendor/a.py (it is in a folder"), "{log}");
    assert!(log.contains("only changes files that are not reviewed"));
    let world = site.world();
    assert_ended(&world, "success", "Nothing to review");
    assert!(world.summaries.is_empty() && world.reviews.is_empty());
    let paid = |(_, path, _): &&(String, String, Value)| path == "/chat/completions";
    assert!(!world.asked.iter().any(|asked| paid(&asked)));
    let reads_code = |path: &str| path.contains("/tarball/") || path.contains("/contents/");
    let mut asked = world.asked.iter();
    assert!(!asked.any(|(_, path, _)| reads_code(path)));
}

#[tokio::test]
async fn an_app_gets_a_check_of_its_own_and_the_workflow_does_not() {
    let site = Site::new().await;
    let event = pull_request("opened", "abc1234def");
    site.run("pull_request", &event).await;
    assert!(site.world().checks.is_empty(), "GitHub has one already");

    site.world().login = APP;
    let ended = site.run("pull_request", &event).await;
    assert!(ended.is_success, "{}", ended.log);
    assert_ended(&site.world(), "success", "Reviewed");
}

#[tokio::test]
async fn a_check_ends_with_a_review_that_fails() {
    let site = Site::new().await;
    site.world().login = APP;
    site.world().model_fails = true;
    let event = pull_request("opened", "abc1234def");
    let ended = site.run("pull_request", &event).await;
    assert!(!ended.is_success, "{}", ended.log);
    assert_ended(&site.world(), "neutral", "Not reviewed");
}

#[tokio::test]
async fn a_token_that_may_not_write_checks_still_gets_a_review() {
    let site = Site::new().await;
    site.world().login = APP;
    site.world().takes_checks = false;
    let event = pull_request("opened", "abc1234def");
    let ended = site.run("pull_request", &event).await;
    assert!(ended.is_success, "{}", ended.log);
    assert!(ended.log.contains("no check of its own"), "{}", ended.log);
    assert_eq!(site.world().summaries.len(), 1);
}

#[tokio::test]
async fn a_cancelled_run_leaves_no_check_open() {
    for signal in ["-INT", "-TERM"] {
        let site = Site::new().await;
        site.world().login = APP;
        site.world().model_hangs = true;
        let event = pull_request("opened", "abc1234def");
        let program = site.start("pull_request", &event, &[("GROQ_API_KEY", KEY)]);
        let is_asked = |(_, path, _): &(String, String, Value)| path == "/chat/completions";
        for _ in 0..2_400 {
            if site.world().asked.iter().any(is_asked) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let id = program.id().unwrap().to_string();
        Command::new("kill")
            .args([signal, &id])
            .status()
            .await
            .unwrap();
        let ended = Ended::from(program.wait_with_output().await);
        assert!(!ended.is_success, "{}", ended.log);
        let Ended { status, log, .. } = &ended;
        assert!(log.contains("the run was cancelled"), "{status}\n{log}");
        assert_ended(&site.world(), "cancelled", "Cancelled");
        assert!(site.world().summaries.is_empty());
    }
}

#[tokio::test]
async fn a_coverage_report_adds_a_line_and_a_missing_one_only_warns() {
    let event = pull_request("opened", "abc1234def");
    for (report, is_told) in [("SF:a.py\nDA:1,0\n", true), ("", false)] {
        let site = Site::new().await;
        let path = site.folder.path().join("lcov.info");
        if is_told {
            std::fs::write(&path, report).unwrap();
        }
        let path = path.to_str().unwrap();
        let settings = [("GROQ_API_KEY", KEY), ("COVERAGE_REPORT", path)];
        let ended = site.run_with("pull_request", &event, &settings).await;
        assert!(ended.is_success, "{}", ended.log);
        assert_eq!(ended.log.contains("::warning"), !is_told, "{}", ended.log);
        let summary = site.world().summaries[0]["body"].to_string();
        let line = "**Not run by any test:** 1 of 1 new lines: ";
        assert_eq!(summary.contains(line), is_told, "{summary}");
    }
}

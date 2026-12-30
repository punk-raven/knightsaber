//! A stand-in for GitHub and the model gateway that remembers what was posted and can misbehave.

use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;
use futures_util::stream;
use knightsaber_core::diff::{FileDiff, FileStatus};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

use crate::support::{finding, summary, triage};

/// Who writes what the App posts.
pub const APP_LOGIN: &str = "knightsaber-acme[bot]";
const MAX_BODY_CHARS: usize = 65_536;

#[derive(Clone)]
pub enum Trouble {
    /// The request changes nothing and gets this answer.
    Refuse(u16, Vec<(&'static str, &'static str)>, &'static str),
    /// The request is carried out, but the connection breaks before the answer arrives.
    LoseReply,
    /// The request is carried out, and the answer takes this long.
    Slow(Duration),
}

struct Fault {
    verb: Method,
    path: &'static str,
    /// Only calls of this model, if one is named.
    model: Option<&'static str>,
    times: usize,
    trouble: Trouble,
}

pub struct Pull {
    pub title: String,
    /// What it says besides the common description.
    pub body: Option<String>,
    pub head: String,
    pub base: String,
    pub created_at: String,
    pub updated_at: String,
    pub is_open: bool,
    pub is_merged: bool,
    pub is_draft: bool,
    pub changed_files: usize,
    pub files: Vec<Value>,
    pub author: String,
    /// What GitHub says about the author, which can be too little.
    pub association: String,
}

/// A single commit of a pull request.
#[derive(Debug, Clone)]
pub struct Commit {
    pub sha: String,
    /// What it changed, as in the list of a pull request.
    pub files: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub head_sha: String,
    pub status: String,
    pub title: String,
    pub text: String,
    external_id: Value,
}

/// An account besides [`World::account`], with its own installation.
pub struct OtherAccount {
    pub installation: i64,
    pub name: &'static str,
    pub repos: Vec<(i64, &'static str)>,
}

/// A repository that is not among those that the server reviews.
pub struct Elsewhere {
    pub id: i64,
    pub name: &'static str,
    /// `public`, `private` or `internal`.
    pub visibility: &'static str,
    /// Whether the App is installed on it, which a private one needs.
    pub is_installed: bool,
    /// The commits of branches and tags, such as `heads/main`.
    pub refs: HashMap<&'static str, String>,
    /// By commit and path.
    pub files: HashMap<(String, &'static str), String>,
}

#[derive(Default)]
pub struct World {
    pub pulls: HashMap<i64, Pull>,
    /// By pull request, the oldest first. GitHub cannot compare one that is not here.
    pub commits: HashMap<i64, Vec<Commit>>,
    pub checks: Vec<Check>,
    /// Pull request number and body.
    pub summaries: Vec<(i64, String)>,
    /// Pull request number and the request that created the review.
    pub reviews: Vec<(i64, Value)>,
    pub inline: Vec<Value>,
    /// Replies below the inline comments, of people and of the App.
    pub replies: Vec<Value>,
    /// How many there ever were, because GitHub never uses a number again.
    replied: i64,
    /// What the model says to a reply, and what its second look says.
    pub answer: Value,
    pub doubt: Value,
    /// Everything that the model was sent to answer a reply.
    pub answer_prompts: Vec<String>,
    /// What it learns from the comments of a merged pull request, and what it was sent.
    pub lessons: Value,
    pub learn_prompts: Vec<String>,
    pub findings: Value,
    pub missing_tests: Value,
    /// Which findings break which rule. Only reported when the finder was given rules.
    pub rule_breaks: Value,
    /// What the check of the guides reports, with the rules, and what it was asked.
    pub guide_findings: Value,
    pub guide_breaks: Value,
    pub guide_prompts: Vec<String>,
    /// What the verifier says about the findings.
    pub verdicts: Value,
    /// What it wants to look up first, when it may, and what it says once it has seen that.
    pub lookups: Value,
    pub later_verdicts: Value,
    pub verifier_prompts: Vec<String>,
    /// Where the comparison of all findings puts each of them.
    pub triage: Value,
    /// How it compares them with those of earlier reviews. Only answered when there were any.
    pub compared: Value,
    /// What the last look names about the findings that would stop the merge, and what it was sent.
    pub facts: Value,
    pub fact_prompts: Vec<String>,
    /// What the look at the change says. Without any, it agrees with the triage.
    pub weights: Option<Value>,
    pub weigh_prompts: Vec<String>,
    pub summary: Value,
    /// The rules that the model takes from rule files, and how it judges the places in the code.
    pub rules: Value,
    pub searches: Value,
    pub judgement: Value,
    /// What the texts of a change are said to get wrong about their code.
    pub mismatches: Value,
    /// The unwritten rules that the model proposes. Its second look finds `require_access` in each
    /// place that keeps to them.
    pub unwritten: Value,
    /// What the model was sent when it read rules, or looked for them.
    pub rule_prompts: Vec<String>,
    /// The repositories of the installation, and those among them that are archived.
    pub repos: Vec<(i64, &'static str)>,
    pub archived: Vec<i64>,
    /// Whether everybody can read these repositories.
    pub are_public: bool,
    pub elsewhere: Vec<Elsewhere>,
    /// Files by branch or commit and path, for the archive and for reading one file. The default
    /// branch of `acme/web` is `main`, and that of another repository has the name of the latter.
    pub tree: HashMap<(String, String), String>,
    /// Sent as the archive of every commit in place of the files in `tree`.
    pub archive: Option<Vec<u8>>,
    /// When the App was installed on repository 9. Without it there is no installation.
    pub installed_at: Option<String>,
    /// The number of the installation, which is another one for every App.
    pub installation_id: i64,
    /// Whether the account has suspended the App.
    pub is_suspended: bool,
    /// Other accounts that installed the App.
    pub more_accounts: Vec<OtherAccount>,
    /// Accounts in which someone asked an owner for the App.
    pub app_requests: Vec<&'static str>,
    /// What GitHub tells about the App that calls.
    pub app: Value,
    /// Where GitHub sends the events of the App.
    pub hook_url: String,
    /// New Apps by the code that hands out their keys once.
    pub new_apps: HashMap<String, Value>,
    /// The description of every pull request.
    pub description: Option<String>,
    /// The issues that GitHub links to every pull request, as numbers and repositories.
    pub linked: Vec<(i64, &'static str)>,
    /// Issues of `acme/web` by their number, as GitHub shows them.
    pub issues: HashMap<i64, Value>,
    /// What the model says about the requirements of issues, and what it was sent.
    pub requirements: Value,
    pub ticket_prompts: Vec<String>,
    /// A model that is in no list of this key.
    pub missing_model: Option<&'static str>,
    /// What the quota headers say is left of 5,000 requests.
    pub quota_left: Option<u64>,
    /// Models that OpenRouter can call without anything being kept.
    pub zero_routes: Vec<&'static str>,
    /// Whether it lists a model, which a provider has to do before it can be added.
    pub has_models: bool,
    /// Everything that a model was asked, as it was sent.
    pub model_calls: Vec<Value>,
    pub prompts: Vec<String>,
    pub sort_prompts: Vec<String>,
    /// What a custom prompt with the model `custom` finds, and everything that it was sent.
    pub custom_findings: Value,
    pub custom_prompts: Vec<String>,
    /// People by the permission that GitHub reports for them. Those with `none` are strangers.
    pub people: HashMap<String, String>,
    /// Comments of people, as GitHub lists them.
    pub comments: Vec<Value>,
    /// The account that installed the App. Repository 9 is always called `acme/web`.
    pub account: String,
    pub reported_cost: Option<f64>,
    pub requests: usize,
    /// The path of every request.
    pub asked: Vec<String>,
    /// Makes about one request in twelve go wrong, in turns.
    pub is_flaky: bool,
    revoked: BTreeSet<String>,
    tokens: usize,
    /// The installation of every token, as it stands in a header, and the token that asks now.
    installations: HashMap<String, i64>,
    /// The repositories that a token was asked for.
    scopes: HashMap<String, Value>,
    caller: String,
    faults: Vec<Fault>,
}

/// What GitHub tells about an App that has everything a review needs.
pub fn app(client_id: &str, name: &str) -> Value {
    json!({
        "id": 1, "client_id": client_id, "name": name,
        "slug": name.to_lowercase().replace(' ', "-"),
        "owner": {"login": "Acme", "type": "Organization"},
        "permissions": {
            "checks": "write", "contents": "read", "issues": "write", "metadata": "read",
            "pull_requests": "write",
        },
        "events": ["issue_comment", "pull_request", "pull_request_review_comment"],
    })
}

impl World {
    pub fn open(&mut self, number: i64, head: &str, files: Vec<Value>) {
        let pull = Pull {
            title: "Add totals".into(),
            body: None,
            head: head.into(),
            base: "main".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            is_open: true,
            is_merged: false,
            is_draft: false,
            changed_files: files.len(),
            files,
            author: "dev".into(),
            association: "MEMBER".into(),
        };
        self.pulls.insert(number, pull);
    }

    pub fn go_wrong(&mut self, verb: Method, path: &'static str, times: usize, trouble: Trouble) {
        self.faults.push(Fault {
            verb,
            path,
            model: None,
            times,
            trouble,
        });
    }

    /// Like [`Self::go_wrong`] for the next call of one model. Several are asked at the same time, so
    /// nobody knows whose call comes first.
    pub fn next_call_goes_wrong(&mut self, model: &'static str, trouble: Trouble) {
        self.faults.push(Fault {
            verb: Method::POST,
            path: "/chat/completions",
            model: Some(model),
            times: 1,
            trouble,
        });
    }

    /// Adds a comment that somebody writes on the code and returns its number.
    pub fn remark(&mut self, number: i64, login: &str, body: &str) -> i64 {
        let id = self.reply(number, 0, login, body);
        let comment = self.replies.last_mut().unwrap();
        comment["in_reply_to_id"] = Value::Null;
        comment["path"] = json!("src/price.py");
        id
    }

    /// Adds a reply to an inline comment and returns its number.
    pub fn reply(&mut self, number: i64, first: i64, login: &str, body: &str) -> i64 {
        let id = 1_000 + self.replied;
        self.replied += 1;
        let time = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
        self.replies.push(json!({
            "id": id, "in_reply_to_id": first, "body": body, "created_at": time,
            "user": {
                "login": login, "type": if login.ends_with("[bot]") { "Bot" } else { "User" },
            },
            "pull_request_url": pull_url(number),
        }));
        id
    }

    /// Changes the code below the inline comments, so that GitHub no longer shows them on a line.
    pub fn outdate_comments(&mut self) {
        for comment in self.line_comments() {
            comment["line"] = Value::Null;
        }
    }

    fn line_comments(&mut self) -> impl Iterator<Item = &mut Value> {
        let reviews = self.reviews.iter_mut();
        reviews.flat_map(|(_, review)| review["comments"].as_array_mut().unwrap())
    }

    /// Ends everything that [`Self::go_wrong`] started.
    pub fn recover(&mut self) {
        self.faults.clear();
    }

    pub fn revoke_tokens(&mut self) {
        self.revoked = (0..=self.tokens)
            .map(|index| format!("Bearer t{index}"))
            .collect();
    }

    fn trouble(&mut self, verb: &Method, path: &str, body: &Value) -> Option<Trouble> {
        if self.is_flaky {
            let limited = vec![("retry-after", "1")];
            return match self.requests % 47 {
                5 => Some(Trouble::Refuse(502, vec![], "Bad Gateway")),
                16 => Some(Trouble::LoseReply),
                // Only GitHub reports a rate limit as 403.
                27 if path == "/chat/completions" => {
                    Some(Trouble::Refuse(429, limited, "rate limit"))
                }
                27 => Some(Trouble::Refuse(403, limited, "secondary rate limit")),
                38 => Some(Trouble::Refuse(500, vec![], "Server Error")),
                _ => Some(Trouble::Slow(Duration::from_millis(20))),
            };
        }
        let fault = self.faults.iter_mut().find(|fault| {
            fault.times > 0
                && fault.verb == verb
                && path.contains(fault.path)
                && fault.model.is_none_or(|model| body["model"] == model)
        })?;
        fault.times -= 1;
        Some(fault.trouble.clone())
    }

    fn files_at<'a>(
        &'a self,
        commit: &str,
    ) -> impl Iterator<Item = (&'a String, &'a String)> + use<'a> {
        let commit = commit.to_owned();
        let files = self.tree.iter().filter(move |((at, _), _)| *at == commit);
        files.map(|((_, path), text)| (path, text))
    }

    fn accepts_comment(&self, number: i64, comment: &Value) -> bool {
        let line = comment["line"].as_u64();
        let start = comment["start_line"].as_u64().or(line);
        self.pulls[&number]
            .files
            .iter()
            .filter(|file| file["filename"] == comment["path"])
            .filter_map(|file| {
                let patch = file["patch"].as_str()?;
                FileDiff::from_hunks(String::new(), String::new(), FileStatus::Modified, patch).ok()
            })
            .flat_map(|file| file.hunks)
            .any(|hunk| {
                let has = |wanted: Option<u64>| {
                    wanted.is_some()
                        && hunk
                            .lines
                            .iter()
                            .any(|l| l.new_line.map(u64::from) == wanted)
                };
                has(line) && has(start)
            })
    }

    fn model(&mut self, request: &Value) -> Value {
        let prompt = request["messages"][1]["content"].as_str().unwrap();
        let schema = request["response_format"].to_string();
        let content = if request["model"] == "custom" {
            self.custom_prompts.push(request["messages"].to_string());
            let mut found = json!({"findings": self.custom_findings});
            // Only the search for bugs asks for these too.
            if schema.contains("missing_tests") {
                found["missing_tests"] = json!([]);
            }
            if schema.contains("rule_breaks") {
                found["rule_breaks"] = json!([]);
            }
            found
        } else if schema.contains("is_ban") {
            self.rule_prompts.push(prompt.to_owned());
            // A second try numbers the rules anew, and finds nothing better here.
            let is_first = !prompt.contains("Tried before");
            json!({"rules": if is_first { self.searches.clone() } else { json!([]) }})
        } else if schema.contains("\"lessons\"") {
            self.learn_prompts.push(prompt.to_owned());
            json!({"lessons": self.lessons})
        } else if schema.contains("same_lesson_as") {
            self.answer_prompts.push(request["messages"].to_string());
            self.answer.clone()
        } else if schema.contains("\"holds\"") {
            self.answer_prompts.push(request["messages"].to_string());
            self.doubt.clone()
        } else if schema.contains("\"keeps\"") {
            self.rule_prompts.push(prompt.to_owned());
            json!({"rules": self.unwritten})
        } else if schema.contains("\"objection\"") {
            self.rule_prompts.push(prompt.to_owned());
            let rules = (1..).zip(prompt.split("\nRule ").skip(1));
            let rules = rules.map(|(rule, text)| {
                let places = (1..).zip(text.split("\nPlace ").skip(1));
                let places = places.map(|(place, text)| {
                    let is_kept = text.contains("require_access");
                    let verdict = if is_kept { "follows" } else { "breaks" };
                    json!({"place": place, "reason": "", "line": 0, "verdict": verdict})
                });
                json!({"rule": rule, "places": places.collect::<Value>(), "objection": "none"})
            });
            json!({"rules": rules.collect::<Value>()})
        } else if schema.contains("\"asked\"") {
            self.ticket_prompts.push(prompt.to_owned());
            json!({"requirements": self.requirements})
        } else if schema.contains("\"mismatches\"") {
            json!({"mismatches": self.mismatches})
        } else if schema.contains("\"misleads\"") {
            let claims = 1..=prompt.matches("\nClaim ").count();
            let claims = claims.map(|claim| {
                json!({
                    "claim": claim, "proof": "wait(6)", "reason": "", "verdict": "misleads",
                    "harm": "other", "same_as": null,
                })
            });
            json!({"claims": claims.collect::<Value>()})
        } else if schema.contains("\"same_meaning\"") {
            let rules = 1..=prompt.matches("\nRule ").count();
            let rules = rules.map(|rule| {
                json!({
                    "rule": rule, "reason": "", "verdict": "report", "same_as": null,
                    "harm": "other", "example": "A new handler copies the old way.",
                })
            });
            json!({"rules": rules.collect::<Value>()})
        } else if schema.contains("\"claims\"") {
            self.rule_prompts.push(prompt.to_owned());
            let claims = 1..=prompt.matches("\nClaim ").count();
            let claims = claims
                .map(|claim| json!({"claim": claim, "reason": "", "line": 0, "verdict": "breaks"}));
            json!({"claims": claims.collect::<Value>()})
        } else if schema.contains("\"outdated\"") {
            self.rule_prompts.push(prompt.to_owned());
            json!({"rules": self.judgement})
        } else if schema.contains("enforced_by") {
            self.rule_prompts.push(prompt.to_owned());
            json!({"rules": self.rules})
        } else if request["model"] == "summarizer" {
            self.summary.clone()
        } else if schema.contains("set_off_by") {
            self.fact_prompts.push(prompt.to_owned());
            json!({"facts": self.facts})
        } else if schema.contains("\"chance\"") {
            self.weigh_prompts.push(prompt.to_owned());
            json!({"findings": self.weights.clone().unwrap_or_else(|| self.agreeing_weights())})
        } else if schema.contains("rule_breaks") && !schema.contains("missing_tests") {
            self.guide_prompts.push(prompt.to_owned());
            json!({"findings": self.guide_findings, "rule_breaks": self.guide_breaks})
        } else if request["model"] == "verifier" {
            self.verifier_prompts.push(prompt.to_owned());
            let has_seen = prompt.contains("\nLooked up:\n");
            let verdicts = [&self.verdicts, &self.later_verdicts][usize::from(has_seen)];
            let mut answer = json!({"verdicts": verdicts});
            if schema.contains("lookups") {
                let lookups = (!has_seen).then(|| self.lookups.clone());
                answer["lookups"] = lookups.unwrap_or_else(|| json!([]));
            }
            answer
        } else if schema.contains("ranking") {
            self.sort_prompts.push(prompt.to_owned());
            let mut triage = self.triage.clone();
            if schema.contains("because_of_change") {
                triage["compared"] = self.compared.clone();
            }
            triage
        } else {
            self.prompts.push(prompt.to_owned());
            let mut found = json!({"findings": self.findings, "missing_tests": self.missing_tests});
            if schema.contains("rule_breaks") {
                found["rule_breaks"] = self.rule_breaks.clone();
            }
            found
        };
        json!({
            "choices": [{"message": {"content": content.to_string()}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5, "cost": self.reported_cost},
        })
    }

    fn agreeing_weights(&self) -> Value {
        let decisions = self.triage["decisions"].as_array();
        let weights = decisions.into_iter().flatten().map(|decision| {
            let is_told = decision["tier"] == "comment" || decision["tier"] == "stop";
            json!({
                "finding": decision["finding"], "same_as": null, "reason": decision["reason"],
                "chance": if is_told { 90 } else { 10 },
            })
        });
        weights.collect()
    }

    /// Answers for a repository of [`Self::elsewhere`].
    fn answer_elsewhere(&self, path: &str, query: &str) -> Option<Response> {
        let path = path.strip_prefix("/repos/")?;
        let mut all = self.elsewhere.iter();
        let repo = all.find(|repo| {
            let rest = path.strip_prefix(repo.name);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })?;
        let (_, name) = repo.name.split_once('/').unwrap();
        let is_let_in = repo.is_installed && self.scopes[&self.caller] == json!([name]);
        if repo.visibility != "public" && !is_let_in {
            return Some(refusal(404, "Not Found"));
        }
        let rest = &path[repo.name.len()..];
        let found = if rest.is_empty() {
            axum::Json(about(repo.id, repo.name, repo.visibility, "main")).into_response()
        } else if let Some(name) = rest.strip_prefix("/commits/") {
            match repo.refs.get(name) {
                Some(commit) => commit.clone().into_response(),
                None => refusal(422, "No commit found for SHA"),
            }
        } else if let Some(commit) = rest.strip_prefix("/compare/main...") {
            if !repo.files.keys().any(|(known, _)| known == commit) {
                return Some(refusal(404, "Not Found"));
            }
            axum::Json(json!({"status": "behind"})).into_response()
        } else if let Some(path) = rest.strip_prefix("/contents/") {
            let commit = query.strip_prefix("ref=").unwrap();
            let mut files = repo.files.iter();
            match files.find(|((at, own), _)| at == commit && *own == path) {
                Some((_, text)) => text.clone().into_response(),
                None => refusal(404, "Not Found"),
            }
        } else {
            panic!("GitHub has no {path}");
        };
        Some(found)
    }

    fn answer(&mut self, verb: &Method, path: &str, query: &str, body: &Value) -> Response {
        let page: usize = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("page=")?.parse().ok())
            .unwrap_or(1);
        if path == "/chat/completions" {
            self.model_calls.push(body.clone());
            return axum::Json(self.model(body)).into_response();
        }
        if path == "/embeddings" {
            let vector = |(index, text): (usize, &Value)| json!({"index": index, "embedding": meaning(text.as_str().unwrap())});
            let texts = body["input"].as_array().unwrap().iter().enumerate();
            return axum::Json(json!({
                "data": texts.map(vector).collect::<Value>(),
                "usage": {"prompt_tokens": 10, "total_tokens": 10},
            }))
            .into_response();
        }
        if path.ends_with("/access_tokens") {
            self.tokens += 1;
            // Whatever the App may do, a review can only read code. Proofs get a token of their own,
            // which cannot even do that.
            let access = &body["permissions"];
            assert!(access["contents"].is_null() || access["contents"] == "read");
            assert!(access["contents"].is_null() || access["actions"].is_null());
            assert!(access["workflows"].is_null());
            let installation = path.split('/').nth(3).unwrap().parse().unwrap();
            let caller = format!("Bearer t{}", self.tokens);
            self.scopes
                .insert(caller.clone(), body["repositories"].clone());
            self.installations.insert(caller, installation);
            return axum::Json(json!({"token": format!("t{}", self.tokens)})).into_response();
        }
        if path == "/app/installations" {
            let installed = self.installed_at.iter();
            let account = json!({"login": self.account});
            let id = self.installation_id;
            let installed = installed.map(|time| {
                json!({
                    "id": id, "account": account, "created_at": time,
                    "suspended_at": self.is_suspended.then_some(time),
                    "html_url": format!("https://github.com/settings/installations/{id}"),
                })
            });
            let more = self.more_accounts.iter().map(|other| {
                let id = other.installation;
                json!({
                    "id": id, "account": {"login": other.name}, "created_at": "2026-01-01T00:00:00Z",
                    "html_url": format!("https://github.com/settings/installations/{id}"),
                })
            });
            return axum::Json(installed.chain(more).collect::<Value>()).into_response();
        }
        if path == "/app/installation-requests" {
            let accounts = self.app_requests.iter();
            let requests = accounts.map(|name| json!({"id": 1, "account": {"login": name}}));
            return axum::Json(requests.collect::<Value>()).into_response();
        }
        if path == "/app" {
            return axum::Json(self.app.clone()).into_response();
        }
        if path == "/app/hook/config" {
            return axum::Json(json!({"url": self.hook_url})).into_response();
        }
        if let Some(code) = path.strip_prefix("/app-manifests/") {
            let code = code.trim_end_matches("/conversions");
            return match self.new_apps.remove(code) {
                Some(app) => (StatusCode::CREATED, axum::Json(app)).into_response(),
                None => refusal(404, "Not Found"),
            };
        }
        if path == "/installation/repositories" {
            let installation = self.installations.get(&self.caller);
            let mut more = self.more_accounts.iter();
            let more = more.find(|other| Some(&other.installation) == installation);
            let repos = more.map_or(&self.repos, |other| &other.repos);
            let repos = repos.iter().map(|(id, name)| {
                json!({"id": id, "full_name": name, "archived": self.archived.contains(id)})
            });
            let repos: Vec<Value> = repos.skip((page - 1) * 100).take(100).collect();
            return axum::Json(json!({"repositories": repos})).into_response();
        }
        if path == "/graphql" {
            let nodes = self.linked.iter().map(
                |(number, repo)| json!({"number": number, "repository": {"nameWithOwner": repo}}),
            );
            return axum::Json(json!({"data": {"repository": {
                "nameWithOwner": "acme/web",
                "pullRequest": {"closingIssuesReferences": {"nodes": nodes.collect::<Value>()}},
            }}}))
            .into_response();
        }
        if let Some(answer) = self.answer_elsewhere(path, query) {
            return answer;
        }
        let default_branch = match path.split('/').nth(3) {
            Some("web") | None => "main",
            Some(name) => name,
        };
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').skip(3).collect();
        let id = |text: &str| text.parse::<i64>().unwrap();
        let not_found = || refusal(404, "Not Found");
        let page = |items: Vec<Value>| {
            let items: Vec<Value> = items.into_iter().skip((page - 1) * 100).take(100).collect();
            axum::Json(json!(items)).into_response()
        };
        let created = |id: usize| axum::Json(json!({"id": id})).into_response();
        let bot = json!({"type": "Bot", "login": APP_LOGIN});
        match (verb.as_str(), parts.as_slice()) {
            ("GET", []) => {
                let name = path.trim_start_matches("/repos/");
                let mut repos = self.repos.iter();
                match repos.find(|(_, repo)| *repo == name) {
                    Some((id, name)) => {
                        let visibility = if self.are_public { "public" } else { "private" };
                        axum::Json(about(*id, name, visibility, default_branch)).into_response()
                    }
                    None => not_found(),
                }
            }
            ("GET", ["pulls"]) => {
                let wants_open = !query.contains("state=closed");
                let is_wanted = |(_, pull): &(&i64, &Pull)| pull.is_open == wants_open;
                let mut pulls: Vec<_> = self.pulls.iter().filter(is_wanted).collect();
                pulls.sort_by(|(_, one), (_, other)| other.updated_at.cmp(&one.updated_at));
                let pulls = pulls.into_iter().map(|(number, pull)| {
                    json!({
                        "number": number, "draft": pull.is_draft, "head": {"sha": pull.head},
                        "base": {"ref": pull.base}, "created_at": pull.created_at,
                        "updated_at": pull.updated_at, "body": pull.body,
                        "merged_at": pull.is_merged.then_some(&pull.updated_at),
                    })
                });
                page(pulls.collect())
            }
            ("GET", ["tarball", commit]) => {
                let packed = self.archive.clone();
                let packed = packed.unwrap_or_else(|| archive(self.files_at(commit)));
                packed.into_response()
            }
            ("GET", ["commits"]) if self.files_at(default_branch).next().is_none() => {
                refusal(409, "Git Repository is empty.")
            }
            ("GET", ["commits"]) if query.contains("sha=") => {
                let branch = query.split('&').find_map(|pair| pair.strip_prefix("sha="));
                page(vec![json!({"sha": branch})])
            }
            ("GET", ["git", "trees", commit]) => {
                let files = self.files_at(commit);
                let files = files.map(|(path, text)| json!({"path": path, "sha": blob_sha(text)}));
                axum::Json(json!({"tree": files.collect::<Value>(), "truncated": false}))
                    .into_response()
            }
            ("GET", ["commits"]) => page(vec![json!({"sha": default_branch})]),
            ("GET", ["contents", folder @ ..]) if !query.contains("ref=") => {
                let folder = folder.join("/");
                let entries = self.files_at(default_branch).filter(|(path, _)| {
                    path.rsplit_once('/').map_or("", |(parent, _)| parent) == folder
                });
                let entries: Vec<Value> = entries
                    .map(|(path, text)| json!({"path": path, "sha": blob_sha(text)}))
                    .collect();
                if entries.is_empty() {
                    return not_found();
                }
                axum::Json(entries).into_response()
            }
            ("GET", ["contents", path @ ..]) => {
                let branch = query.split('&').find_map(|pair| pair.strip_prefix("ref="));
                let file = (branch.unwrap().to_owned(), path.join("/"));
                self.tree
                    .get(&file)
                    .map_or_else(not_found, |text| text.clone().into_response())
            }
            ("GET", ["pulls", "comments"]) => {
                page(self.replies.iter().rev().cloned().collect())
            }
            ("GET", ["pulls", number]) => match self.pulls.get(&id(number)) {
                Some(pull) => axum::Json(json!({
                    "title": pull.title, "body": pull.body.as_ref().or(self.description.as_ref()),
                    "draft": pull.is_draft,
                    "merged_at": pull.is_merged.then_some(&pull.updated_at),
                    "merge_commit_sha": pull.base,
                    "state": if pull.is_open { "open" } else { "closed" }, "merged": pull.is_merged,
                    "head": {"sha": pull.head, "ref": "totals"}, "base": {"ref": pull.base, "sha": "base"},
                    "changed_files": pull.changed_files,
                    "user": {
                        "login": pull.author,
                        "type": if pull.author.ends_with("[bot]") { "Bot" } else { "User" },
                    },
                    "author_association": pull.association,
                }))
                .into_response(),
                None => not_found(),
            },
            // What an older commit changed is not kept here.
            ("GET", ["compare", range]) => {
                let is_asked = |number: &&i64| range.ends_with(&format!("...{}", self.pulls[number].head));
                let Some(number) = self.commits.keys().find(is_asked) else {
                    return not_found();
                };
                let commits = &self.commits[number];
                let listed: Vec<Value> = commits
                    .iter()
                    .map(|commit| json!({"sha": commit.sha, "parents": [{"sha": "parent"}]}))
                    .collect();
                axum::Json(json!({
                    "merge_base_commit": {"sha": "base"}, "total_commits": commits.len(),
                    "commits": listed,
                }))
                .into_response()
            }
            ("GET", ["commits", sha]) => {
                let mut commits = self.commits.values().flatten();
                match commits.find(|commit| commit.sha == *sha) {
                    Some(commit) => axum::Json(json!({"files": commit.files})).into_response(),
                    None => not_found(),
                }
            }
            ("GET", ["pulls", number, "files"]) => page(self.pulls[&id(number)].files.clone()),
            ("GET", ["git", "blobs", sha]) => {
                let mut texts = self.tree.values().map(String::as_str);
                let mut files = self.pulls.values().flat_map(|pull| &pull.files);
                let text = texts.find(|text| blob_sha(text) == *sha).or_else(|| {
                    let file = files.find(|file| file["sha"] == *sha);
                    file.and_then(|file| file["blob"].as_str())
                });
                text.map_or_else(not_found, |text| text.to_owned().into_response())
            }
            ("POST", ["check-runs"]) => {
                self.checks.push(Check {
                    head_sha: body["head_sha"].as_str().unwrap().into(),
                    status: "in_progress".into(),
                    title: String::new(),
                    text: String::new(),
                    external_id: body["external_id"].clone(),
                });
                created(self.checks.len())
            }
            ("PATCH", ["check-runs", number]) => {
                let check = &mut self.checks[id(number) as usize - 1];
                check.status = body["status"].as_str().unwrap().into();
                check.title = body["output"]["title"].as_str().unwrap().into();
                check.text = body["output"]["summary"].as_str().unwrap().into();
                created(1)
            }
            ("GET", ["commits", sha, "check-runs"]) => {
                let runs: Vec<Value> = self
                    .checks
                    .iter()
                    .enumerate()
                    .filter(|(_, check)| check.head_sha == *sha)
                    .map(|(index, check)| {
                        json!({"id": index + 1, "status": check.status,
                               "external_id": check.external_id})
                    })
                    .collect();
                axum::Json(json!({"total_count": runs.len(), "check_runs": runs})).into_response()
            }
            ("POST", ["issues", number, "comments"]) => {
                let text = body["body"].as_str().unwrap();
                if text.chars().count() > MAX_BODY_CHARS {
                    return refusal(422, "Validation Failed");
                }
                self.summaries.push((id(number), text.into()));
                created(self.summaries.len())
            }
            ("GET", ["issues", "comments"]) => page(self.comments.clone()),
            ("GET", ["collaborators", login, "permission"]) => match self.people.get(*login) {
                Some(permission) => axum::Json(json!({"permission": permission})).into_response(),
                None => not_found(),
            },
            ("GET", ["issues", number, "comments"]) => page(
                self.summaries
                    .iter()
                    .enumerate()
                    .filter(|(_, (on, _))| *on == id(number))
                    .map(|(index, (_, body))| json!({"id": index + 1, "body": body, "user": bot}))
                    .collect(),
            ),
            ("GET", ["issues", number]) => match self.issues.get(&id(number)) {
                Some(issue) => axum::Json(issue.clone()).into_response(),
                None => not_found(),
            },
            ("PATCH", ["issues", "comments", number]) => {
                match self.summaries.get_mut(id(number) as usize - 1) {
                    Some(stored) => {
                        stored.1 = body["body"].as_str().unwrap().into();
                        created(1)
                    }
                    None => not_found(),
                }
            }
            ("POST", ["pulls", number, "reviews"]) => {
                let number = id(number);
                let comments = body["comments"].as_array().unwrap();
                let text = body["body"].as_str().unwrap();
                let is_valid = self.pulls[&number].head == body["commit_id"]
                    && text.chars().count() <= MAX_BODY_CHARS
                    && !body.to_string().contains("\\u0000")
                    && comments.iter().all(|c| self.accepts_comment(number, c));
                if !is_valid {
                    return refusal(422, "Unprocessable Entity");
                }
                self.inline.extend(comments.iter().cloned());
                self.reviews.push((number, body.clone()));
                created(self.reviews.len())
            }
            ("GET", ["pulls", number, "reviews"]) => page(
                self.reviews
                    .iter()
                    .enumerate()
                    .filter(|(_, (on, _))| *on == id(number))
                    .map(|(index, (_, review))| {
                        json!({"id": index + 1, "body": review["body"], "user": bot})
                    })
                    .collect(),
            ),
            ("GET", ["pulls", number, "comments"]) => {
                let reviews = self.reviews.iter().filter(|(on, _)| *on == id(number));
                let posted = reviews.flat_map(|(_, review)| review["comments"].as_array().unwrap());
                let posted = (1..).zip(posted).map(|(index, comment)| {
                    json!({
                        "id": index, "body": comment["body"], "line": comment["line"], "user": bot,
                        "html_url": comment_url(index), "created_at": "2026-01-01T00:00:00Z",
                    })
                });
                let url = pull_url(id(number));
                let replies = self.replies.iter().filter(|reply| reply["pull_request_url"] == url);
                page(posted.chain(replies.cloned()).collect())
            }
            ("PATCH", ["pulls", "comments", number]) => {
                let index = usize::try_from(id(number)).unwrap() - 1;
                self.line_comments().nth(index).unwrap()["body"] = body["body"].clone();
                axum::Json(json!({"id": id(number)})).into_response()
            }
            ("POST", ["pulls", number, "comments", first, "replies"]) => {
                let is_first = self.replies.iter().all(|reply| reply["id"] != id(first));
                if !is_first {
                    return refusal(422, "in_reply_to must be a top-level comment");
                }
                let text = body["body"].as_str().unwrap();
                let reply = self.reply(id(number), id(first), APP_LOGIN, text);
                axum::Json(json!({"id": reply})).into_response()
            }
            _ => panic!("GitHub has no {verb} {path}"),
        }
    }
}

fn about(id: i64, name: &str, visibility: &str, default_branch: &str) -> Value {
    json!({
        "id": id, "full_name": name, "private": visibility != "public", "visibility": visibility,
        "default_branch": default_branch,
    })
}

fn pull_url(number: i64) -> String {
    format!("https://api.github.com/repos/acme/web/pulls/{number}")
}

/// Where GitHub shows an inline comment, counted from 1.
pub fn comment_url(index: usize) -> String {
    format!("https://github.com/acme/web/pull/7#discussion_r{index}")
}

fn blob_sha(text: &str) -> String {
    let mut hash = DefaultHasher::new();
    text.hash(&mut hash);
    format!("blob-{:x}", hash.finish())
}

/// Packs files as GitHub does, inside a folder named after the commit.
fn archive<'a>(files: impl Iterator<Item = (&'a String, &'a String)>) -> Vec<u8> {
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_cksum();
        let path = format!("acme-web-1/{path}");
        archive
            .append_data(&mut header, path, text.as_bytes())
            .unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

/// An archive with one file of zeros, which takes up far less room than it unpacks to.
pub fn archive_of_zeros(size: u64) -> Vec<u8> {
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(size);
    header.set_cksum();
    let zeros = std::io::repeat(0).take(size);
    archive
        .append_data(&mut header, "acme-web-1/zeros.bin", zeros)
        .unwrap();
    archive.into_inner().unwrap().finish().unwrap()
}

fn refusal(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap();
    (status, axum::Json(json!({"message": message}))).into_response()
}

pub struct Fake {
    pub url: String,
    world: Arc<Mutex<World>>,
    server: AbortHandle,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fake {
    pub async fn start() -> Self {
        let world = Arc::new(Mutex::new(World {
            hook_url: "https://reviews.example.com/webhooks/github".to_owned(),
            findings: json!([]),
            lessons: json!([]),
            custom_findings: json!([]),
            missing_tests: json!([]),
            rule_breaks: json!([]),
            guide_findings: json!([]),
            guide_breaks: json!([]),
            verdicts: json!([]),
            lookups: json!([]),
            later_verdicts: json!([]),
            triage: triage(&["comment"; 20]),
            compared: json!([]),
            facts: json!([]),
            weights: None,
            weigh_prompts: Vec::new(),
            summary: summary(),
            rules: json!([]),
            searches: json!([]),
            judgement: json!([]),
            mismatches: json!([]),
            requirements: json!([]),
            answer: said("question", "stands", "The code still does it."),
            doubt: json!({"proof": "", "reason": "", "verdict": "unclear"}),
            repos: vec![(9, "acme/web")],
            account: "acme".into(),
            installation_id: 5,
            app: app("client", "knightsaber-acme"),
            ..World::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(handle).with_state(world.clone());
        let server = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        Self {
            url,
            world,
            server: server.abort_handle(),
        }
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }
}

async fn handle(State(world): State<Arc<Mutex<World>>>, request: Request) -> Response {
    let (head, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let path = head.uri.path();
    if path == "/endpoints/zdr" {
        let world = world.lock().unwrap();
        let routes = world.zero_routes.iter().map(|model| {
            json!({
                "model_id": model, "tag": "strict", "safety_retention": false,
                "supported_parameters": ["response_format", "structured_outputs", "max_tokens"],
            })
        });
        return axum::Json(json!({"data": routes.collect::<Value>()})).into_response();
    }
    // The server looks for models at its start. It is not counted, because it can come at any time.
    if path == "/models" && world.lock().unwrap().has_models {
        return axum::Json(json!({"data": [{"id": "local-coder"}]})).into_response();
    }
    if ["/models", "/key", "/balance"]
        .iter()
        .any(|start| path.starts_with(start))
    {
        return refusal(404, "no list");
    }
    let key = head.headers.get("authorization");
    let key = key.map_or("", |key| key.to_str().unwrap());
    let (trouble, answer) = {
        let mut world = world.lock().unwrap();
        world.requests += 1;
        world.asked.push(path.to_owned());
        if world.revoked.contains(key) {
            return refusal(401, "Bad credentials");
        }
        if world
            .missing_model
            .is_some_and(|model| body["model"] == model)
        {
            return refusal(404, "no longer available");
        }
        let trouble = world.trouble(&head.method, path, &body);
        if let Some(Trouble::Refuse(status, headers, message)) = trouble {
            let mut response = refusal(status, message);
            for (name, value) in headers {
                response.headers_mut().insert(name, value.parse().unwrap());
            }
            return response;
        }
        let query = head.uri.query().unwrap_or_default();
        world.caller = key.to_owned();
        let mut answer = world.answer(&head.method, path, query, &body);
        if let Some(left) = world.quota_left {
            let headers = answer.headers_mut();
            headers.insert("x-ratelimit-limit", 5_000.into());
            headers.insert("x-ratelimit-remaining", left.into());
        }
        (trouble, answer)
    };
    match trouble {
        Some(Trouble::LoseReply) => {
            let cut = std::io::Error::other("connection cut");
            Body::from_stream(stream::iter([Ok("{"), Err(cut)])).into_response()
        }
        Some(Trouble::Slow(delay)) => {
            tokio::time::sleep(delay).await;
            answer
        }
        _ => answer,
    }
}

/// What the model says to a reply, without a proof.
pub fn said(kind: &str, ruling: &str, reply: &str) -> Value {
    json!({
        "kind": kind, "wish": "", "ruling": ruling, "proof": "", "reply": reply,
        "lesson": null, "same_lesson_as": null,
    })
}

/// A new file with one line, and the finding a model could report about it.
pub fn file(name: &str, line: &str) -> Value {
    json!({
        "filename": name, "status": "added", "changes": 1,
        "sha": format!("{}-{}", name.replace(|c: char| !c.is_ascii_alphanumeric(), "-"), line),
        "patch": format!("@@ -0,0 +1 @@\n+{line}"), "blob": format!("{line}\n"),
    })
}

pub fn findings(about: &[(&str, &str)]) -> Value {
    about
        .iter()
        .map(|(name, line)| finding(name, line))
        .collect()
}

/// A vector for the topics of a text, whatever words it uses for them.
fn meaning(text: &str) -> [f32; 4] {
    let text = text.to_lowercase();
    let is_about = |words: &[&str]| words.iter().any(|word| text.contains(word)).into();
    [
        is_about(&["money", "price", "cents"]),
        is_about(&["mail", "newsletter"]),
        is_about(&["login", "password"]),
        0.1,
    ]
}

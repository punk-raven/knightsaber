//! What a workflow run is about. People write some of the texts in an event, so only its numbers,
//! names and kinds are used.

use serde::Deserialize;
use serde::de::IgnoredAny;

/// Who or what started the run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// The pull request was opened or got new commits.
    Changed { number: i64, head_sha: String },
    /// Somebody wrote a comment that asks for a review.
    Asked { number: i64, by: String },
    /// There is nothing to do, and this is why.
    Ignored(&'static str),
}

#[derive(Deserialize)]
struct PullRequestEvent {
    action: String,
    number: i64,
    pull_request: PullRequest,
}

#[derive(Deserialize)]
struct PullRequest {
    head: Head,
    base: Base,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
    /// Missing when the fork was deleted.
    repo: Option<Repository>,
}

#[derive(Deserialize)]
struct Base {
    repo: Repository,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Repository {
    id: i64,
}

#[derive(Deserialize)]
struct CommentEvent {
    action: String,
    issue: Issue,
    comment: Comment,
}

#[derive(Deserialize)]
struct Issue {
    number: i64,
    /// Missing when it is an issue.
    pull_request: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Comment {
    #[serde(default)]
    body: String,
    /// Missing when the account was deleted.
    user: Option<User>,
}

#[derive(Deserialize)]
struct User {
    login: String,
    #[serde(rename = "type")]
    kind: String,
}

impl Event {
    /// Reads the event that GitHub calls `name`.
    ///
    /// # Errors
    ///
    /// Fails when the payload is not one of such an event.
    pub fn read(name: &str, payload: &[u8]) -> serde_json::Result<Self> {
        Ok(match name {
            "pull_request" | "pull_request_target" => {
                Self::of_pull_request(name, serde_json::from_slice(payload)?)
            }
            "issue_comment" => Self::of_comment(serde_json::from_slice(payload)?),
            _ => Self::Ignored("this event does not start a review"),
        })
    }

    fn of_pull_request(name: &str, event: PullRequestEvent) -> Self {
        let starts = ["opened", "reopened", "ready_for_review", "synchronize"];
        if !starts.contains(&event.action.as_str()) {
            return Self::Ignored("this change of the pull request does not start a review");
        }
        let PullRequest { head, base } = event.pull_request;
        if name == "pull_request" && head.repo.as_ref() != Some(&base.repo) {
            return Self::Ignored(
                "the pull request comes from a fork, and GitHub gives such a run no secrets. \
                 Someone with write access can ask for a review with a comment that says /review",
            );
        }
        Self::Changed {
            number: event.number,
            head_sha: head.sha,
        }
    }

    fn of_comment(event: CommentEvent) -> Self {
        let CommentEvent {
            action,
            issue,
            comment,
        } = event;
        if action != "created" || issue.pull_request.is_none() {
            return Self::Ignored("this is not a new comment on a pull request");
        }
        if !knightsaber_server::asks_for_review(&comment.body) {
            return Self::Ignored("the comment has no line that says only /review");
        }
        match comment.user {
            Some(user) if user.kind == "Bot" => {
                Self::Ignored("a bot wrote the comment, and only people can ask for a review")
            }
            Some(user) => Self::Asked {
                number: issue.number,
                by: user.login,
            },
            None => Self::Ignored("the account that wrote the comment is gone"),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read(name: &str, payload: &Value) -> Event {
        Event::read(name, payload.to_string().as_bytes()).unwrap()
    }

    fn pull_request(action: &str, from: Value) -> Value {
        json!({"action": action, "number": 7, "pull_request": {
            "head": {"sha": "abc", "repo": from}, "base": {"repo": {"id": 9}},
        }})
    }

    fn comment(body: &str, kind: &str) -> Value {
        json!({"action": "created", "issue": {"number": 7, "pull_request": {}},
               "comment": {"body": body, "user": {"login": "dev", "type": kind}}})
    }

    #[test]
    fn four_changes_of_a_pull_request_start_a_review() {
        let changed = Event::Changed {
            number: 7,
            head_sha: "abc".into(),
        };
        for name in ["pull_request", "pull_request_target"] {
            for action in ["opened", "reopened", "ready_for_review", "synchronize"] {
                let event = pull_request(action, json!({"id": 9}));
                assert_eq!(read(name, &event), changed);
            }
            for action in ["closed", "labeled", "edited"] {
                let event = read(name, &pull_request(action, json!({"id": 9})));
                assert!(matches!(event, Event::Ignored(_)), "{action}");
            }
        }
    }

    #[test]
    fn a_fork_needs_an_event_that_has_secrets() {
        for fork in [json!({"id": 10}), Value::Null] {
            let event = pull_request("opened", fork);
            let Event::Ignored(why) = read("pull_request", &event) else {
                panic!("a fork was accepted");
            };
            assert!(why.contains("fork"), "{why}");
            let event = read("pull_request_target", &event);
            assert!(matches!(event, Event::Changed { .. }));
        }
    }

    #[test]
    fn only_a_new_comment_of_a_person_on_a_pull_request_asks() {
        let asked = Event::Asked {
            number: 7,
            by: "dev".into(),
        };
        assert_eq!(
            read("issue_comment", &comment("Please\n/review", "User")),
            asked
        );
        let mut edited = comment("/review", "User");
        edited["action"] = json!("edited");
        let mut on_issue = comment("/review", "User");
        on_issue["issue"] = json!({"number": 7});
        let mut deleted = comment("/review", "User");
        deleted["comment"]["user"] = Value::Null;
        for other in [
            comment("please /review", "User"),
            comment("/review", "Bot"),
            edited,
            on_issue,
            deleted,
        ] {
            let event = read("issue_comment", &other);
            assert!(matches!(event, Event::Ignored(_)), "{other}");
        }
    }

    #[test]
    fn other_events_are_ignored_and_broken_ones_are_an_error() {
        assert!(matches!(read("push", &json!({})), Event::Ignored(_)));
        assert!(Event::read("pull_request", b"{}").is_err());
    }
}

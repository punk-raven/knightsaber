use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use futures_util::StreamExt;
use hmac::{Hmac, KeyInit, Mac};
use knightsaber_github::RepoName;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use sha2::Sha256;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::answers::{Answers, Reply};
use crate::github_app::{GitHubLink, WEBHOOK_PATH};
use crate::memory::{Memories, Merge};
use crate::proofs::{ProofRequest, ProofStore, asks_for_proof};
use crate::queue::{Held, NewReview, Queue, STARTED_BY_HAND};
use crate::requests::{Asked, Requests, ReviewRequest};
use crate::settings::SettingsStore;

/// The largest payload GitHub sends.
const MAX_BODY_BYTES: usize = 25 * 1024 * 1024;
/// Memory for all bodies that are being read. Nobody has proven yet that they come from GitHub.
const BODY_MEMORY_KIB: usize = 64 * 1024;
/// GitHub gives up on a delivery after the same time.
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct Webhook {
    github: GitHubLink,
    queue: Queue,
    settings: SettingsStore,
    requests: Requests,
    proofs: ProofStore,
    answers: Answers,
    memories: Memories,
    /// Counts free KiB.
    memory: Arc<Semaphore>,
}

#[derive(Deserialize)]
struct Event {
    action: String,
    number: i64,
    installation: Installation,
    repository: Repository,
    pull_request: PullRequest,
    #[serde(default)]
    changes: Changes,
}

/// A new comment on an issue or a pull request.
#[derive(Deserialize)]
struct CommentEvent {
    action: String,
    installation: Installation,
    repository: Repository,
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
    id: i64,
    #[serde(default)]
    body: String,
    user: Option<Commenter>,
}

#[derive(Deserialize)]
struct Commenter {
    login: String,
    #[serde(default)]
    r#type: String,
}

/// A comment on a line of a pull request.
#[derive(Deserialize)]
struct LineCommentEvent {
    action: String,
    installation: Installation,
    repository: Repository,
    pull_request: Numbered,
    comment: LineComment,
}

#[derive(Deserialize)]
struct Numbered {
    number: i64,
}

#[derive(Deserialize)]
struct LineComment {
    id: i64,
    /// The first comment of the conversation. Missing when it is the first one itself.
    in_reply_to_id: Option<i64>,
    user: Option<Commenter>,
}

/// What an `edited` event says was different before.
#[derive(Default, Deserialize)]
struct Changes {
    base: Option<IgnoredAny>,
}

/// Someone installed the App, or changed its repositories.
#[derive(Deserialize)]
struct InstallationEvent {
    installation: InstallationOfAccount,
}

#[derive(Deserialize)]
struct InstallationOfAccount {
    account: Commenter,
}

#[derive(Deserialize)]
struct Installation {
    id: i64,
}

#[derive(Deserialize)]
struct Repository {
    id: i64,
    full_name: String,
}

#[derive(Deserialize)]
struct PullRequest {
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    title: String,
    body: Option<String>,
    #[serde(default)]
    merged: bool,
    /// Missing when the account was deleted.
    user: Option<Commenter>,
    head: Head,
    base: Base,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
}

#[derive(Deserialize)]
struct Base {
    r#ref: String,
}

/// A body that counts against the shared memory for as long as it is kept.
struct Received {
    bytes: Vec<u8>,
    _memory: OwnedSemaphorePermit,
}

impl Webhook {
    pub fn new(
        github: GitHubLink,
        queue: Queue,
        settings: SettingsStore,
        requests: Requests,
        proofs: ProofStore,
        answers: Answers,
        memories: Memories,
    ) -> Self {
        Self {
            github,
            queue,
            settings,
            requests,
            proofs,
            answers,
            memories,
            memory: Arc::new(Semaphore::new(BODY_MEMORY_KIB)),
        }
    }

    pub fn router(self) -> Router {
        Router::new()
            .route(WEBHOOK_PATH, post(receive))
            .with_state(Arc::new(self))
    }

    async fn read(&self, body: Body) -> Result<Received, StatusCode> {
        let mut bytes = Vec::new();
        let mut memory = self.reserve(0)?;
        let mut chunks = body.into_data_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| StatusCode::BAD_REQUEST)?;
            let length = bytes.len() + chunk.len();
            if length > MAX_BODY_BYTES {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            // Only what has arrived counts, so an idle sender cannot hold a large share.
            let missing = length.div_ceil(1024).saturating_sub(memory.num_permits());
            memory.merge(self.reserve(missing)?);
            bytes.extend_from_slice(&chunk);
        }
        Ok(Received {
            bytes,
            _memory: memory,
        })
    }

    fn reserve(&self, kib: usize) -> Result<OwnedSemaphorePermit, StatusCode> {
        let kib = u32::try_from(kib).map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        Arc::clone(&self.memory)
            .try_acquire_many_owned(kib)
            .map_err(|_| {
                tracing::warn!("too many webhook bodies at once, turning one away");
                StatusCode::SERVICE_UNAVAILABLE
            })
    }
}

async fn receive(State(state): State<Arc<Webhook>>, headers: HeaderMap, body: Body) -> StatusCode {
    // Nobody can have signed anything yet, so nothing is read either.
    if state.github.app().is_none() {
        return StatusCode::UNAUTHORIZED;
    }
    let body = match tokio::time::timeout(BODY_TIMEOUT, state.read(body)).await {
        Ok(Ok(body)) => body,
        Ok(Err(status)) => return status,
        Err(_) => return StatusCode::REQUEST_TIMEOUT,
    };
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    // Asked again, because the App can have been replaced while the body arrived.
    let Some(app) = state.github.app() else {
        return StatusCode::UNAUTHORIZED;
    };
    if !is_signed(
        &app.webhook_secret,
        header("x-hub-signature-256"),
        &body.bytes,
    ) {
        return StatusCode::UNAUTHORIZED;
    }
    state.github.note_event(&app).await;
    match header("x-github-event") {
        Some("pull_request") => match read(body) {
            Ok(event) => state.pull_request(event).await,
            Err(status) => status,
        },
        Some("issue_comment") => match read(body) {
            Ok(event) => state.comment(event).await,
            Err(status) => status,
        },
        Some("pull_request_review_comment") => match read(body) {
            Ok(event) => state.line_comment(event).await,
            Err(status) => status,
        },
        Some("installation" | "installation_repositories") => match read(body) {
            Ok(event) => state.installed(event).await,
            Err(status) => status,
        },
        _ => StatusCode::NO_CONTENT,
    }
}

fn read<T: DeserializeOwned>(body: Received) -> Result<T, StatusCode> {
    serde_json::from_slice(&body.bytes).map_err(|error| {
        tracing::warn!(%error, "GitHub sent an event that could not be read");
        StatusCode::BAD_REQUEST
    })
}

impl Webhook {
    /// Looks for pull requests at once when an account gives the App new repositories.
    async fn installed(&self, event: InstallationEvent) -> StatusCode {
        let account = event.installation.account.login;
        // The panel also shows accounts that are not allowed yet.
        self.github.outdate_overview();
        if self.github.accounts().allows(&account) {
            self.github.look_for_changes();
        }
        StatusCode::NO_CONTENT
    }

    /// Only notes the merge. What it changed is read later.
    async fn merged(&self, event: Event) -> StatusCode {
        if let Err(status) = self.check(&event.repository) {
            return status;
        }
        let noted = async {
            let memory = self.settings.load().await?.memory;
            let merge = Merge {
                installation_id: event.installation.id,
                repo_id: event.repository.id,
                repo: event.repository.full_name,
                number: event.number,
            };
            // What is learned from comments must not cost the memory of the merge.
            if memory.comments.is_on
                && let Err(error) = self.answers.note_merge(&merge).await
            {
                tracing::error!(%error, "could not note a merge to learn from its comments");
            }
            if !memory.is_on {
                return Ok(());
            }
            let description = event.pull_request.body.unwrap_or_default();
            self.memories.note_merge(&merge, &description).await
        };
        accepted(noted.await)
    }

    async fn pull_request(&self, event: Event) -> StatusCode {
        if event.action == "closed" && event.pull_request.merged {
            return self.merged(event).await;
        }
        if event.action == "synchronize"
            && self.check(&event.repository).is_ok()
            && let Err(error) = self
                .proofs
                .pushed(
                    event.repository.id,
                    event.number,
                    &event.pull_request.head.sha,
                )
                .await
        {
            tracing::error!(%error, "could not replace the proof of an older commit");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        let wants_review = match event.action.as_str() {
            "opened" | "reopened" | "synchronize" | "ready_for_review" => true,
            // Another base branch makes other changes visible. A new title does not.
            "edited" => event.changes.base.is_some(),
            _ => false,
        };
        if !wants_review || event.pull_request.draft {
            return StatusCode::NO_CONTENT;
        }
        if let Err(status) = self.check(&event.repository) {
            return status;
        }
        if !self.github.is_ready() {
            // The review waits until the App was found on the repository.
            self.github.look_for_changes();
        }
        // A new review comes only with a new commit.
        if matches!(event.action.as_str(), "reopened" | "ready_for_review")
            && let Err(error) = self
                .proofs
                .look_again(event.repository.id, event.number)
                .await
        {
            tracing::error!(%error, "could not look again at a proof");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        let PullRequest {
            title,
            user,
            head,
            base,
            ..
        } = event.pull_request;
        let review = NewReview {
            installation_id: event.installation.id,
            repo_id: event.repository.id,
            repo: event.repository.full_name,
            number: event.number,
            head_sha: head.sha,
            base_ref: base.r#ref,
        };
        let held = Held {
            review: &review,
            title: &title,
            author: user.as_ref().map(|user| user.login.as_str()),
            note: STARTED_BY_HAND,
        };
        accepted(self.start_or_hold(held).await)
    }

    async fn start_or_hold(&self, held: Held<'_>) -> sqlx::Result<()> {
        if self.settings.load().await?.review_start.is_manual {
            self.queue.add_waiting(held).await
        } else {
            self.queue.push(held.review).await
        }
    }

    /// Only stores that there is a reply. Its text is read when it is answered.
    async fn line_comment(&self, event: LineCommentEvent) -> StatusCode {
        let LineCommentEvent {
            comment,
            repository,
            ..
        } = event;
        if let Err(status) = self.check(&repository) {
            return status;
        }
        let stored = match event.action.as_str() {
            "edited" => self.answers.edited(comment.id).await,
            "deleted" => {
                self.answers
                    .deleted(comment.id, comment.in_reply_to_id)
                    .await
            }
            "created" => {
                let (Some(thread_id), Some(user)) = (comment.in_reply_to_id, comment.user) else {
                    return StatusCode::NO_CONTENT;
                };
                if user.r#type == "Bot" {
                    return StatusCode::NO_CONTENT;
                }
                let reply = Reply {
                    comment_id: comment.id,
                    thread_id,
                    installation_id: event.installation.id,
                    repo_id: repository.id,
                    repo: repository.full_name,
                    number: event.pull_request.number,
                    commenter: user.login,
                };
                self.answers.add(&reply).await
            }
            _ => return StatusCode::NO_CONTENT,
        };
        accepted(stored)
    }

    /// Only stores the request, because GitHub does not wait for longer answers.
    async fn comment(&self, event: CommentEvent) -> StatusCode {
        let CommentEvent {
            comment,
            issue,
            repository,
            ..
        } = event;
        let Some(commenter) = comment.user else {
            return StatusCode::NO_CONTENT;
        };
        let asked = Asked::read(&comment.body);
        let wants_proof = asks_for_proof(&comment.body);
        if event.action != "created"
            || issue.pull_request.is_none()
            || !(asked.is_some() || wants_proof)
        {
            return StatusCode::NO_CONTENT;
        }
        if let Err(status) = self.check(&repository) {
            return status;
        }
        if wants_proof {
            let request = ProofRequest {
                comment_id: comment.id,
                installation_id: event.installation.id,
                repo_id: repository.id,
                repo: repository.full_name.clone(),
                number: issue.number,
                commenter: commenter.login.clone(),
            };
            if let Err(error) = self.proofs.ask(&request).await {
                tracing::error!(%error, "could not store a request for a proof");
                return StatusCode::INTERNAL_SERVER_ERROR;
            }
        }
        let Some(asked) = asked else {
            return StatusCode::ACCEPTED;
        };
        let request = ReviewRequest {
            comment_id: comment.id,
            installation_id: event.installation.id,
            repo_id: repository.id,
            repo: repository.full_name,
            number: issue.number,
            commenter: commenter.login,
            wants_review: asked.wants_review,
            remember: asked.remember,
        };
        accepted(self.requests.add(&request).await)
    }

    /// Turns away repositories that this server does not work for.
    fn check(&self, repository: &Repository) -> Result<(), StatusCode> {
        let name: RepoName = repository
            .full_name
            .parse()
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        if self.github.accounts().allows_repo(&name) {
            Ok(())
        } else {
            Err(StatusCode::NO_CONTENT)
        }
    }
}

fn accepted(stored: sqlx::Result<()>) -> StatusCode {
    match stored {
        Ok(()) => StatusCode::ACCEPTED,
        Err(error) => {
            tracing::error!(%error, "could not store an event");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

fn is_signed(secret: &SecretString, signature: Option<&str>, body: &[u8]) -> bool {
    let Some(signature) = signature
        .and_then(|value| value.strip_prefix("sha256="))
        .and_then(|value| hex::decode(value).ok())
    else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.expose_secret().as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_signature_from_the_github_documentation() {
        let secret = SecretString::from("It's a Secret to Everybody");
        let signature = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(is_signed(&secret, Some(signature), b"Hello, World!"));
        assert!(!is_signed(&secret, Some(signature), b"Hello, World?"));
        assert!(!is_signed(&secret, Some("sha256="), b"Hello, World!"));
        assert!(!is_signed(&secret, None, b"Hello, World!"));
    }
}

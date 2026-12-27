//! Asks OSV, a public database of security holes, about packages.
//!
//! See <https://google.github.io/osv.dev/api/>. A batch answers only with the names of advisories,
//! so each new one is loaded once more. The server gets the name, the ecosystem and the version of a
//! package and nothing else.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use reqwest::{RequestBuilder, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::time::Instant;

use super::PackageId;
use super::advisory::{Advisory, Record};
use super::cache::Cache;

const PUBLIC_ADDRESS: &str = "https://api.osv.dev";
/// OSV refuses larger ones.
const MAX_BATCH: usize = 1_000;
const PARALLEL_BATCHES: usize = 4;
const PARALLEL_ADVISORIES: usize = 10;
/// OSV itself stops after 35 seconds.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(40);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: u32 = 3;
const FIRST_PAUSE: Duration = Duration::from_millis(500);
const MAX_PAUSE: Duration = Duration::from_secs(10);
const MAX_PAGES: usize = 10;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// More holes than this in one package change nothing about what to do.
const MAX_HOLES: usize = 100;
/// New holes become known every day.
const ANSWER_LIFETIME: Duration = Duration::from_secs(60 * 60);
const CACHED_ANSWERS: usize = 50_000;
const CACHED_ADVISORIES: usize = 5_000;

#[derive(Debug, Error)]
pub enum OsvError {
    #[error("could not set up the connection")]
    Setup(#[source] reqwest::Error),
}

/// Why there is no answer. It names no package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(super) enum NoAnswer {
    #[error("no connection, or it took too long")]
    Transport,
    #[error("it answered with status {0}")]
    Status(StatusCode),
    #[error("its answer was too long or made no sense")]
    Unusable,
}

/// The name of an advisory, which is safe in an address and in Markdown.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct AdvisoryId(Arc<str>);

impl AdvisoryId {
    const MAX_BYTES: usize = 64;

    fn new(id: &str) -> Option<Self> {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        let is_valid = (1..=Self::MAX_BYTES).contains(&id.len()) && id.chars().all(is_plain);
        is_valid.then(|| Self(id.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An advisory as it was at a point in time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Mention {
    pub id: AdvisoryId,
    modified: String,
}

type Holes = Arc<[Mention]>;

/// The connection to OSV with what it answered lately. Clones share both, so keep one for the whole
/// process. Making one sends nothing.
#[derive(Clone)]
pub struct Osv {
    http: reqwest::Client,
    address: Arc<str>,
    cache: Arc<Mutex<Answers>>,
}

struct Answers {
    holes: Cache<PackageId, (Instant, Holes)>,
    advisories: Cache<AdvisoryId, (String, Arc<Advisory>)>,
}

impl Osv {
    /// # Errors
    ///
    /// Returns an error when the system offers no way to make encrypted connections.
    pub fn new() -> Result<Self, OsvError> {
        Self::at(PUBLIC_ADDRESS)
    }

    /// Uses another server with the same API, like a mirror or one for tests.
    ///
    /// # Errors
    ///
    /// Returns an error when the system offers no way to make encrypted connections.
    pub fn at(address: &str) -> Result<Self, OsvError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            // The names of packages go to this server only.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(OsvError::Setup)?;
        Ok(Self {
            http,
            address: address.trim_end_matches('/').into(),
            cache: Arc::new(Mutex::new(Answers {
                holes: Cache::new(CACHED_ANSWERS),
                advisories: Cache::new(CACHED_ADVISORIES),
            })),
        })
    }

    /// Looks up which advisories exist for each package. Packages without an answer are missing in
    /// the result.
    pub(super) async fn holes(
        &self,
        packages: impl IntoIterator<Item = PackageId>,
        deadline: Instant,
    ) -> HashMap<PackageId, Holes> {
        let mut known = HashMap::new();
        let mut unknown = Vec::new();
        {
            let cache = self.answers();
            for package in packages {
                match cache.holes.get(&package) {
                    Some((asked, holes)) if asked.elapsed() < ANSWER_LIFETIME => {
                        known.insert(package, Arc::clone(holes));
                    }
                    _ => unknown.push(package),
                }
            }
        }
        let batches: Vec<Vec<PackageId>> = unknown.chunks(MAX_BATCH).map(<[_]>::to_vec).collect();
        let mut answers = stream::iter(batches)
            .map(|batch| async move {
                let answer = self.batch(&batch, deadline).await;
                (batch, answer)
            })
            .buffer_unordered(PARALLEL_BATCHES);
        while let Some((batch, answer)) = answers.next().await {
            let answer = match answer {
                Ok(answer) => answer,
                Err(error) => {
                    tracing::warn!(%error, packages = batch.len(), "OSV did not answer");
                    continue;
                }
            };
            let mut cache = self.answers();
            for (package, holes) in batch.into_iter().zip(answer) {
                let Some(holes) = holes else {
                    continue;
                };
                let holes: Holes = holes.into();
                let entry = (Instant::now(), Arc::clone(&holes));
                cache.holes.insert(package.clone(), entry);
                known.insert(package, holes);
            }
        }
        known
    }

    /// Asks about up to [`MAX_BATCH`] packages. The answers come in the same order, and `None` stands
    /// for one that did not end within [`MAX_PAGES`].
    async fn batch(
        &self,
        packages: &[PackageId],
        deadline: Instant,
    ) -> Result<Vec<Option<Vec<Mention>>>, NoAnswer> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            results: Vec<Holes>,
        }
        #[derive(Deserialize)]
        struct Holes {
            #[serde(default)]
            vulns: Vec<Hole>,
            next_page_token: Option<String>,
        }
        #[derive(Deserialize)]
        struct Hole {
            id: String,
            #[serde(default)]
            modified: String,
        }

        let mut found: Vec<Vec<Mention>> = vec![Vec::new(); packages.len()];
        // Each package that has more, and where its next page begins.
        let mut open: Vec<(usize, Option<String>)> =
            (0..packages.len()).map(|index| (index, None)).collect();
        for _ in 0..MAX_PAGES {
            let queries: Vec<Value> = open
                .iter()
                .map(|(index, page)| query(&packages[*index], page.as_deref()))
                .collect();
            let request = self.http.post(format!("{}/v1/querybatch", self.address));
            let request = request.json(&json!({"queries": queries}));
            let answer: Answer = self.ask(request, deadline).await?;
            if answer.results.len() != open.len() {
                return Err(NoAnswer::Unusable);
            }
            let mut next = Vec::new();
            for ((index, _), holes) in open.into_iter().zip(answer.results) {
                let mentions = holes.vulns.into_iter().filter_map(|hole| {
                    Some(Mention {
                        id: AdvisoryId::new(&hole.id)?,
                        modified: hole.modified,
                    })
                });
                let room = MAX_HOLES.saturating_sub(found[index].len());
                found[index].extend(mentions.take(room));
                if let Some(page) = holes.next_page_token.filter(|page| !page.is_empty())
                    && found[index].len() < MAX_HOLES
                {
                    next.push((index, Some(page)));
                }
            }
            open = next;
            if open.is_empty() {
                break;
            }
        }
        let mut found: Vec<Option<Vec<Mention>>> = found.into_iter().map(Some).collect();
        for (index, _) in open {
            found[index] = None;
        }
        Ok(found)
    }

    /// Loads advisories. Those without an answer are missing in the result.
    pub(super) async fn advisories(
        &self,
        mentions: Vec<Mention>,
        deadline: Instant,
    ) -> HashMap<AdvisoryId, Arc<Advisory>> {
        let answers = stream::iter(mentions)
            .map(|mention| async move {
                let advisory = self.advisory(&mention, deadline).await;
                (mention.id, advisory)
            })
            .buffer_unordered(PARALLEL_ADVISORIES);
        let loaded = answers.filter_map(|(id, advisory)| async move {
            match advisory {
                Ok(advisory) => Some((id, advisory)),
                Err(error) => {
                    tracing::warn!(%error, advisory = id.as_str(), "OSV did not describe an advisory");
                    None
                }
            }
        });
        loaded.collect().await
    }

    async fn advisory(
        &self,
        mention: &Mention,
        deadline: Instant,
    ) -> Result<Arc<Advisory>, NoAnswer> {
        if let Some((modified, advisory)) = self.answers().advisories.get(&mention.id)
            && *modified == mention.modified
        {
            return Ok(Arc::clone(advisory));
        }
        let address = format!("{}/v1/vulns/{}", self.address, mention.id.as_str());
        let record: Record = self.ask(self.http.get(address), deadline).await?;
        let advisory = Arc::new(Advisory::from(record));
        if advisory.id != mention.id.as_str() {
            return Err(NoAnswer::Unusable);
        }
        let entry = (mention.modified.clone(), Arc::clone(&advisory));
        self.answers().advisories.insert(mention.id.clone(), entry);
        Ok(advisory)
    }

    /// Repeats a request that failed for a reason that can pass, until the deadline.
    async fn ask<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        deadline: Instant,
    ) -> Result<T, NoAnswer> {
        let mut pause = FIRST_PAUSE;
        let mut attempt = 1;
        loop {
            let request = request.try_clone().ok_or(NoAnswer::Transport)?;
            let (error, wanted_pause) = match tokio::time::timeout_at(deadline, once(request)).await
            {
                Ok(Ok(answer)) => return Ok(answer),
                Ok(Err(failure)) => failure,
                Err(_) => return Err(NoAnswer::Transport),
            };
            let can_pass = match error {
                NoAnswer::Transport => true,
                NoAnswer::Status(status) => {
                    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
                }
                NoAnswer::Unusable => false,
            };
            let wait = wanted_pause.unwrap_or(pause);
            let is_too_late = wait > MAX_PAUSE || Instant::now() + wait >= deadline;
            if !can_pass || attempt == MAX_ATTEMPTS || is_too_late {
                return Err(error);
            }
            tokio::time::sleep(wait).await;
            pause *= 2;
            attempt += 1;
        }
    }

    fn answers(&self) -> MutexGuard<'_, Answers> {
        // Entries are added whole, so a panic elsewhere cannot leave a broken one.
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn query(package: &PackageId, page: Option<&str>) -> Value {
    let mut query = json!({
        "package": {"ecosystem": package.ecosystem.osv_name(), "name": package.name},
        "version": package.version,
    });
    if let Some(page) = page {
        query["page_token"] = page.into();
    }
    query
}

/// Also returns how long the server asks to wait before the next attempt.
async fn once<T: DeserializeOwned>(
    request: RequestBuilder,
) -> Result<T, (NoAnswer, Option<Duration>)> {
    let transport = |_| (NoAnswer::Transport, None);
    let mut response = request.send().await.map_err(transport)?;
    let status = response.status();
    if status != StatusCode::OK {
        let wait = response.headers().get(reqwest::header::RETRY_AFTER);
        let wait = wait.and_then(|wait| wait.to_str().ok()?.parse().ok());
        return Err((NoAnswer::Status(status), wait.map(Duration::from_secs)));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport)? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err((NoAnswer::Unusable, None));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| (NoAnswer::Unusable, None))
}

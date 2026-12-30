use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::HeaderMap;
use reqwest::{RequestBuilder, Response, Url};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::address::{GuardedDns, is_forbidden_url};
use crate::budget::{Budget, Cost, PlannedCall};
use crate::call::{CallId, CallLog, Purpose, Tally};
use crate::error::LlmError;
use crate::gateway::{GatewayConfig, GatewayKind};
use crate::listing::retry_after;
use crate::price::Price;
use crate::provider::{Answer, Rejection, Reply, Unread};
use crate::retention::{Retention, says_no};
use crate::schema::strict_schema;
use crate::share::Share;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// A model that thinks for long sends nothing before its answer is ready.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// A model on somebody's own machine can take many minutes for a long answer.
const OWN_SERVER_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const KEEPALIVE: Duration = Duration::from_secs(60);
const MAX_ATTEMPTS: u32 = 3;
/// A gateway that asks for a longer pause is given up on, so the backup can answer sooner.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);
/// Far more than any answer or list. It keeps a broken server from filling the memory.
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Text and code have three or four bytes for a token, so counting with this errs on the high side.
pub const BYTES_FOR_A_TOKEN: usize = 3;
/// With less room than this, a model cannot finish an answer of any use.
const MIN_OUTPUT_TOKENS: u32 = 2_000;

/// Open connections to the gateways. Clones share them, so keep one for the whole process.
#[derive(Debug, Clone)]
pub struct HttpClient(reqwest::Client);

impl HttpClient {
    pub fn new() -> Result<Self, LlmError> {
        reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            // Routers forget a connection on which nothing happens for some minutes.
            .tcp_keepalive(KEEPALIVE)
            // A redirect could take a key or a prompt to another host.
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(GuardedDns))
            .build()
            .map(Self)
            .map_err(LlmError::Transport)
    }

    pub(crate) fn get(&self, url: Url) -> Result<RequestBuilder, LlmError> {
        self.request(reqwest::Method::GET, url)
    }

    pub(crate) fn request(
        &self,
        method: reqwest::Method,
        url: Url,
    ) -> Result<RequestBuilder, LlmError> {
        if is_forbidden_url(&url) {
            return Err(LlmError::BadAddress);
        }
        Ok(self.0.request(method, url))
    }
}

/// Reads a whole response, unless it is far too long.
pub(crate) async fn read_text(mut response: Response) -> Result<String, LlmError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(LlmError::Transport)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(LlmError::Incomplete {
                reason: "the response is too long".to_owned(),
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Tries gateways in order and moves to the next one only after the current one has failed.
#[derive(Clone)]
pub struct ModelClient {
    pub(crate) http: HttpClient,
    pub(crate) gateways: Vec<GatewayConfig>,
    retry_delay: Duration,
    budget: Option<Arc<dyn Budget>>,
    log: Option<Arc<dyn CallLog>>,
}

pub struct Prompt<'a> {
    pub purpose: Purpose,
    pub system: &'a str,
    pub user: &'a str,
    pub max_output_tokens: u32,
}

/// `unpriced_calls` counts answers from gateways that do not report their price.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// All that was read, whether from the cache or not.
    pub input_tokens: u64,
    /// The part of the input that came from the cache.
    #[serde(default)]
    pub cached_tokens: u64,
    /// The part of the input that was written to the cache.
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// All that is billed as output, which is the thinking and the answer.
    pub output_tokens: u64,
    /// The part of the output that went into thinking. `None` when the provider does not say, which
    /// is not the same as a model that did not think.
    pub thinking_tokens: Option<u64>,
    pub cost_usd: f64,
    pub unpriced_calls: u32,
}

impl Usage {
    /// An answer with the cost that the provider reports, if it does.
    pub(crate) fn of_call(cost_usd: Option<f64>) -> Self {
        Self {
            cost_usd: cost_usd.unwrap_or_default(),
            unpriced_calls: u32::from(cost_usd.is_none()),
            ..Self::default()
        }
    }

    pub(crate) fn of_unpriced_call() -> Self {
        Self::of_call(None)
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        // Where nothing was written, there is no thinking to be unknown.
        self.thinking_tokens = match (self.thinking_tokens, other.thinking_tokens) {
            (Some(own), Some(more)) => Some(own + more),
            (None, more) if self.output_tokens == 0 => more,
            (own, None) if other.output_tokens == 0 => own,
            _ => None,
        };
        self.input_tokens += other.input_tokens;
        self.cached_tokens += other.cached_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.output_tokens += other.output_tokens;
        self.cost_usd += other.cost_usd;
        self.unpriced_calls += other.unpriced_calls;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Completion<T> {
    pub output: T,
    pub usage: Usage,
    pub gateway: GatewayKind,
    pub model: String,
    /// The record of the call. `None` when nothing keeps records.
    pub call: Option<CallId>,
}

impl<T> Completion<T> {
    /// The same call with its answer in another form.
    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Completion<U> {
        Completion {
            output: change(self.output),
            usage: self.usage,
            gateway: self.gateway,
            model: self.model,
            call: self.call,
        }
    }
}

impl ModelClient {
    #[must_use]
    pub fn new(http: HttpClient, gateways: Vec<GatewayConfig>) -> Self {
        Self {
            http,
            gateways,
            retry_delay: Duration::from_secs(2),
            budget: None,
            log: None,
        }
    }

    #[must_use]
    pub fn with_budget(mut self, budget: Arc<dyn Budget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// The same model for a piece of work that may use only a part of the money and time.
    #[must_use]
    pub fn sharing(&self, max_usd: f64, time: Duration) -> (Self, Arc<Share>) {
        let share = Arc::new(Share::new(self.budget.clone(), max_usd, time));
        (self.within(&share), share)
    }

    /// The same model for work that has a share together with others.
    #[must_use]
    pub fn within(&self, share: &Arc<Share>) -> Self {
        self.clone()
            .with_budget(Arc::clone(share) as Arc<dyn Budget>)
    }

    #[must_use]
    pub fn with_log(mut self, log: Arc<dyn CallLog>) -> Self {
        self.log = Some(log);
        self
    }

    #[must_use]
    pub fn with_retry_delay(mut self, retry_delay: Duration) -> Self {
        self.retry_delay = retry_delay;
        self
    }

    pub async fn complete<T: DeserializeOwned + JsonSchema>(
        &self,
        prompt: &Prompt<'_>,
    ) -> Result<Completion<T>, LlmError> {
        let start = Instant::now();
        let mut tally = Tally::default();
        let mut result = self.ask_in_turn(prompt, &mut tally).await;
        if let Some(log) = &self.log
            && let Some(record) =
                tally.into_record(prompt.purpose, start.elapsed(), result.as_ref().err())
        {
            let id = log.record(record).await;
            if let Ok(completion) = &mut result {
                completion.call = id;
            }
        }
        result
    }

    async fn ask_in_turn<T: DeserializeOwned + JsonSchema>(
        &self,
        prompt: &Prompt<'_>,
        tally: &mut Tally,
    ) -> Result<Completion<T>, LlmError> {
        let mut last_error = LlmError::NoGateway;
        for (position, gateway) in self.gateways.iter().enumerate() {
            if position > 0 {
                tally.retry_after(&last_error);
            }
            match self.complete_with(gateway, prompt, tally).await {
                Ok(completion) => return Ok(completion),
                Err(error) => {
                    tally.gave_up(&error);
                    if error.is_own_limit() {
                        return Err(error);
                    }
                    tracing::warn!(gateway = %gateway.connection.gateway(), %error, "model gateway failed");
                    // A backup with a lasting problem must not hide that the primary will recover.
                    if matches!(last_error, LlmError::NoGateway)
                        || error.recovers_sooner_than(&last_error)
                    {
                        last_error = error;
                    }
                }
            }
        }
        Err(last_error)
    }

    async fn complete_with<T: DeserializeOwned + JsonSchema>(
        &self,
        gateway: &GatewayConfig,
        prompt: &Prompt<'_>,
        tally: &mut Tally,
    ) -> Result<Completion<T>, LlmError> {
        let kind = gateway.connection.kind;
        tally.ask(kind, &gateway.model);
        if !gateway.retention.fits(kind) {
            return Err(gateway.cannot_promise("nothing was sent"));
        }
        let mut context = gateway.context;
        let mut attempt = 1;
        loop {
            let prompt = gateway.fit(prompt, context)?;
            let schema = strict_schema::<T>();
            let body = kind
                .provider()
                .body(&gateway.model, &prompt, schema, &gateway.retention);
            let error = match self
                .attempt(gateway, &body, prompt.max_output_tokens, tally)
                .await
            {
                // Now that its size is known, less room for the answer can be enough.
                Err(
                    ref error @ LlmError::TooLong {
                        window: Some(window),
                        ..
                    },
                ) if context.is_none_or(|known| window < known) => {
                    context = Some(window);
                    gateway.fit(&prompt, context)?;
                    tally.retry_after(error);
                    continue;
                }
                // After a wait as long as that, a backup is the better choice.
                Err(error) if error.ran_out_of_time() => return Err(error),
                Err(error) if error.is_transient() && attempt < MAX_ATTEMPTS => error,
                result => return result,
            };
            let backoff = self.retry_delay * attempt;
            let wait = error
                .retry_after()
                .map_or(backoff, |asked| asked.max(backoff));
            if wait > MAX_RETRY_WAIT {
                return Err(error);
            }
            tally.retry_after(&error);
            tracing::warn!(gateway = %gateway.connection.gateway(), attempt, ?wait, %error, cause = error.cause(), "retrying model call");
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    async fn attempt<T: DeserializeOwned>(
        &self,
        gateway: &GatewayConfig,
        body: &Value,
        max_output_tokens: u32,
        tally: &mut Tally,
    ) -> Result<Completion<T>, LlmError> {
        let kind = gateway.connection.kind;
        let cautious = Price::CAUTIOUS;
        let price = gateway.price.as_ref().unwrap_or(&cautious);
        let body = body.to_string();
        // Two bytes for a token is less than code and prose have, so this errs on the high side.
        let input_tokens = u64::try_from(body.len() / 2).unwrap_or(u64::MAX);
        let most_usd = price.most_for(input_tokens, max_output_tokens.into());
        // Text and code have about four bytes for a token, and few answers use all their room.
        let likely_usd = price.most_for(input_tokens / 2, u64::from(max_output_tokens) / 4);
        let reserved = match &self.budget {
            None => None,
            Some(budget) => {
                let call = PlannedCall {
                    gateway: kind,
                    model: &gateway.model,
                    most_usd,
                    likely_usd,
                };
                Some((budget, budget.reserve(call).await?))
            }
        };
        let answer = self.send(gateway, body).await;
        let cost = cost(price, &answer, most_usd, likely_usd);
        tally.sent(answer.as_ref().ok().map(|answer| answer.usage), cost);
        if let Some((budget, reservation)) = reserved {
            budget.settle(reservation, cost).await;
        }
        let Answer { text, usage } = answer?;
        let text = text.map_err(|unread| gateway.explain(unread))?;
        Ok(Completion {
            output: serde_json::from_str(&text).map_err(LlmError::InvalidOutput)?,
            usage,
            gateway: kind,
            model: gateway.model.clone(),
            call: None,
        })
    }

    async fn send(&self, gateway: &GatewayConfig, body: String) -> Result<Answer, LlmError> {
        let provider = gateway.connection.kind.provider();
        let sent_bytes = body.len();
        let Sent {
            headers,
            text,
            broken,
        } = self.http.post(gateway, provider.path(), body).await?;
        let reply = Reply {
            model: &gateway.model,
            sent_bytes,
            headers: &headers,
            text: &text,
        };
        let mut answer = provider
            .read(&reply)
            .map_err(|unread| gateway.explain(unread))?;
        if let Some(error) = broken {
            // The answer still has to be paid.
            answer.text = Err(Unread::Failed(error));
        }
        Ok(answer)
    }
}

/// The successful response of a gateway.
pub(crate) struct Sent {
    pub headers: HeaderMap,
    pub text: String,
    /// The promise to keep nothing does not hold.
    pub broken: Option<LlmError>,
}

impl HttpClient {
    pub(crate) async fn post(
        &self,
        gateway: &GatewayConfig,
        path: &str,
        body: String,
    ) -> Result<Sent, LlmError> {
        let connection = &gateway.connection;
        let provider = connection.kind.provider();
        let url = format!("{}{path}", connection.base_url);
        let url = Url::parse(&url).map_err(|_| LlmError::BadAddress)?;
        let request = self
            .request(reqwest::Method::POST, url)?
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            // Damage to a compressed answer would lose all of it, and it is paid for. Lists have
            // nothing to lose and are compressed.
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .timeout(time_limit(connection.kind))
            .body(body);
        let response = connection
            .authorize(request)
            .send()
            .await
            .map_err(LlmError::Transport)?;
        let status = response.status();
        let headers = response.headers().clone();
        let text = read_text(response).await?;
        if !status.is_success() {
            let rejection = Rejection::new(status, retry_after(&headers), &text);
            return Err(gateway.explain(Unread::Rejected(rejection)));
        }
        let is_broken = matches!(gateway.retention, Retention::Zero(_))
            && provider
                .zero_retention
                .header
                .is_some_and(|header| says_no(&headers, header));
        let broken = is_broken
            .then(|| gateway.cannot_promise("the account does not have zero data retention"));
        Ok(Sent {
            headers,
            text,
            broken,
        })
    }
}

/// How long one answer may take.
fn time_limit(kind: GatewayKind) -> Duration {
    if kind.is_own_server() {
        OWN_SERVER_TIMEOUT
    } else {
        ANSWER_TIMEOUT
    }
}

impl GatewayConfig {
    /// Asks for no longer answer than the model can write. Many servers refuse a request whose prompt
    /// and answer do not fit together, and others cut the prompt without a word.
    fn fit<'a>(&self, prompt: &Prompt<'a>, context: Option<u32>) -> Result<Prompt<'a>, LlmError> {
        let mut most = prompt.max_output_tokens;
        most = most.min(self.max_output_tokens.unwrap_or(u32::MAX));
        if let Some(context) = context {
            let input = (prompt.system.len() + prompt.user.len()) / BYTES_FOR_A_TOKEN;
            let input = u32::try_from(input).unwrap_or(u32::MAX);
            let left = context.saturating_sub(input);
            if left < MIN_OUTPUT_TOKENS.min(most) {
                return Err(LlmError::TooLong {
                    window: Some(context),
                    message: format!("it has room for {context} tokens, with the answer"),
                });
            }
            most = most.min(left);
        }
        Ok(Prompt {
            max_output_tokens: most,
            ..*prompt
        })
    }

    pub(crate) fn explain(&self, unread: Unread) -> LlmError {
        match unread {
            Unread::Failed(error) => error,
            Unread::Rejected(rejection) => {
                let gateway = self.connection.gateway();
                let key = self.connection.api_key.as_ref();
                match rejection.into_error(gateway, &self.model, key) {
                    // The model can still be there for calls that demand less.
                    LlmError::ModelUnavailable { message, .. } if self.retention.is_asked() => {
                        self.cannot_promise(&message)
                    }
                    error => error,
                }
            }
        }
    }

    pub(crate) fn cannot_promise(&self, message: &str) -> LlmError {
        LlmError::NoZeroRetention {
            gateway: self.connection.gateway(),
            model: self.model.clone(),
            message: message.to_owned(),
        }
    }
}

/// What a request cost, whether or not its answer can be used.
pub(crate) fn cost(
    price: &Price,
    answer: &Result<Answer, LlmError>,
    most_usd: f64,
    likely_usd: f64,
) -> Cost {
    let reported = |usd| Cost {
        usd,
        is_estimate: false,
    };
    let estimate = |usd| Cost {
        usd,
        is_estimate: true,
    };
    match answer {
        Ok(Answer { usage, .. }) if usage.unpriced_calls == 0 => reported(usage.cost_usd),
        Ok(Answer { usage, .. }) if usage.input_tokens + usage.output_tokens > 0 => {
            estimate(price.cost_of(usage))
        }
        // The provider failed before the model read anything.
        Ok(Answer {
            text: Err(Unread::Rejected(_)),
            ..
        }) => reported(0.0),
        // The answer never arrived whole, but the model may have written it.
        Ok(_) | Err(LlmError::InvalidOutput(_) | LlmError::Incomplete { .. }) => estimate(most_usd),
        Err(error) if error.ran_out_of_time() => estimate(most_usd),
        // The connection broke while the model was at work.
        Err(LlmError::Transport(error)) if !error.is_connect() && !error.is_builder() => {
            estimate(likely_usd)
        }
        // The gateway refused the request or never got it.
        Err(_) => reported(0.0),
    }
}

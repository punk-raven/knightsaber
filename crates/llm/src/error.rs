use std::time::Duration;

use reqwest::StatusCode;
use thiserror::Error;

use crate::call::CallProblem;
use crate::gateway::NamedGateway;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("no model gateway is configured")]
    NoGateway,
    #[error("could not reach the model gateway")]
    Transport(#[source] reqwest::Error),
    #[error("the model gateway answered {status}: {message}")]
    Rejected {
        status: StatusCode,
        message: String,
        /// How long the gateway asked to be left alone.
        retry_after: Option<Duration>,
    },
    /// Asking again helps only once someone has paid, or when the gateway names a time.
    #[error(
        "{gateway} is out of credit. Add credit to its account or raise the limit of its key. Its answer: {message}"
    )]
    OutOfCredit {
        gateway: NamedGateway,
        message: String,
        retry_after: Option<Duration>,
    },
    /// Nothing can be called with this key until someone enters another one.
    #[error("{gateway} did not accept the API key")]
    KeyRefused { gateway: NamedGateway },
    /// Lists can name models that a key may not use, and models are retired.
    #[error("{gateway} does not offer the model {model} for this API key. Its answer: {message}")]
    ModelUnavailable {
        gateway: NamedGateway,
        model: String,
        message: String,
    },
    /// Only for calls that demand zero data retention.
    #[error("{gateway} cannot answer with {model} without keeping data: {message}")]
    NoZeroRetention {
        gateway: NamedGateway,
        model: String,
        message: String,
    },
    #[error("another model answered in place of {model}, which is probably retired")]
    ModelReplaced { model: String },
    /// Nothing was sent. The same call can go through once the limit starts anew.
    #[error("the spending limit of ${limit_usd:.2} a {period} for {gateway} is reached")]
    ProviderLimit {
        gateway: NamedGateway,
        limit_usd: f64,
        period: LimitPeriod,
        /// Whether the backup may answer instead of waiting.
        may_use_backup: bool,
    },
    /// Nothing was sent. The same call can go through on the next day.
    #[error("the daily spending limit of ${limit_usd:.2} is reached")]
    DailyLimit { limit_usd: f64 },
    #[error(
        "the spending limit of ${limit_usd:.2} for one review is reached, or too low for a single call"
    )]
    ReviewLimit { limit_usd: f64 },
    #[error("could not keep track of what is spent")]
    Accounting(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("the model declined to answer ({reason})")]
    Refused { reason: String },
    #[error("the model stopped before finishing its answer ({reason})")]
    Incomplete { reason: String },
    /// Smaller parts can still fit.
    #[error("the prompt is longer than what the model can read at once: {message}")]
    TooLong {
        /// How many tokens the model reads and writes together, when the server says it.
        window: Option<u32>,
        message: String,
    },
    #[error("the gateway could not make the model follow the expected structure")]
    SchemaNotFollowed,
    /// Leaves out the cause, because it can quote the answer and errors are logged.
    #[error(
        "the model answer did not match the expected structure ({:?} error at line {}, column {})",
        .0.classify(), .0.line(), .0.column()
    )]
    InvalidOutput(serde_json::Error),
    #[error("the provider did not send a list that can be read")]
    NotAList,
    #[error("the address of the provider is not allowed")]
    BadAddress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitPeriod {
    Day,
    Month,
}

impl std::fmt::Display for LimitPeriod {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Day => "day",
            Self::Month => "month",
        })
    }
}

impl LlmError {
    /// Whether the same call can succeed soon without anyone changing anything.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(error) => !error.is_builder(),
            Self::Rejected { status, .. } => {
                matches!(
                    *status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                ) || status.is_server_error()
            }
            // OpenRouter names a time when calls that are still running hold the credit.
            Self::OutOfCredit { retry_after, .. } => retry_after.is_some(),
            Self::Accounting(_) | Self::SchemaNotFollowed | Self::InvalidOutput(_) => true,
            Self::NoGateway
            | Self::DailyLimit { .. }
            | Self::ReviewLimit { .. }
            | Self::KeyRefused { .. }
            | Self::ModelUnavailable { .. }
            | Self::NoZeroRetention { .. }
            | Self::ModelReplaced { .. }
            | Self::ProviderLimit { .. }
            | Self::NotAList
            | Self::BadAddress
            | Self::Refused { .. }
            | Self::Incomplete { .. }
            | Self::TooLong { .. } => false,
        }
    }

    /// Whether a server answered that it has no list of models, which it can do without.
    #[must_use]
    pub fn is_missing_list(&self) -> bool {
        match self {
            Self::NotAList => true,
            Self::Rejected { status, .. } => matches!(
                *status,
                StatusCode::NOT_FOUND
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::NOT_IMPLEMENTED
            ),
            _ => false,
        }
    }

    /// Whether the model ran out of room, so that asking about less can help.
    #[must_use]
    pub fn is_cut_off(&self) -> bool {
        matches!(self, Self::Incomplete { .. } | Self::TooLong { .. })
    }

    /// What went wrong at the bottom of it. The errors above name addresses, which logs do not need.
    pub(crate) fn cause(&self) -> Option<String> {
        let first = std::error::Error::source(self)?;
        let last = std::iter::successors(first.source(), |error| error.source()).last()?;
        Some(last.to_string())
    }

    /// Whether no answer came in all the time that a model gets.
    #[must_use]
    pub fn ran_out_of_time(&self) -> bool {
        matches!(self, Self::Transport(error) if error.is_timeout() && !error.is_connect())
    }

    /// Whether the same request can succeed later, which includes waiting for credit or a new day.
    #[must_use]
    pub fn can_recover(&self) -> bool {
        self.is_transient() || matches!(self, Self::OutOfCredit { .. } | Self::ProviderLimit { .. })
    }

    /// Of two failed gateways, the one that recovers sooner tells when to ask again.
    pub(crate) fn recovers_sooner_than(&self, other: &Self) -> bool {
        let rank = |error: &Self| (error.is_transient(), error.can_recover());
        rank(self) > rank(other)
    }

    /// The reason without anything that a provider or a model wrote.
    #[must_use]
    pub fn problem(&self) -> CallProblem {
        match self {
            Self::Transport(error) if error.is_timeout() => CallProblem::TimedOut,
            Self::NoGateway | Self::Transport(_) => CallProblem::Unreachable,
            Self::Rejected { status, .. } => match *status {
                StatusCode::TOO_MANY_REQUESTS => CallProblem::RateLimited,
                StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => CallProblem::TimedOut,
                status if status.is_server_error() => CallProblem::ProviderError,
                _ => CallProblem::Rejected,
            },
            Self::OutOfCredit { .. } => CallProblem::OutOfCredit,
            Self::DailyLimit { .. } | Self::ReviewLimit { .. } | Self::ProviderLimit { .. } => {
                CallProblem::SpendingLimit
            }
            Self::KeyRefused { .. } => CallProblem::KeyRefused,
            Self::ModelUnavailable { .. } | Self::ModelReplaced { .. } => {
                CallProblem::ModelUnavailable
            }
            Self::Accounting(_) => CallProblem::Accounting,
            // It says nothing about the model for calls without that demand.
            Self::NoZeroRetention { .. } | Self::NotAList | Self::BadAddress => {
                CallProblem::Rejected
            }
            Self::Refused { .. } => CallProblem::Declined,
            Self::Incomplete { .. } => CallProblem::CutOff,
            Self::TooLong { .. } => CallProblem::TooLong,
            Self::SchemaNotFollowed | Self::InvalidOutput(_) => CallProblem::BadAnswer,
        }
    }

    #[must_use]
    pub(crate) fn is_own_limit(&self) -> bool {
        matches!(
            self,
            Self::DailyLimit { .. }
                | Self::ReviewLimit { .. }
                | Self::ProviderLimit {
                    may_use_backup: false,
                    ..
                }
        )
    }

    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Rejected { retry_after, .. } | Self::OutOfCredit { retry_after, .. } => {
                *retry_after
            }
            _ => None,
        }
    }
}

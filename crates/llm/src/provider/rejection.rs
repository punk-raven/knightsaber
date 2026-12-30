use std::time::Duration;

use reqwest::StatusCode;
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;

use crate::error::LlmError;
use crate::gateway::NamedGateway;

/// Providers can write long texts, and errors end up in logs and pages.
const LONGEST_MESSAGE: usize = 300;

/// How servers say that a prompt is longer than what the model can read at once.
const TOO_LONG_CODES: [&str; 2] = ["context_length_exceeded", "exceed_context_size_error"];
const TOO_LONG_WORDS: [&str; 7] = [
    "maximum context length",
    "prompt is too long",
    "longer than the context length",
    "exceeds the context length",
    "exceed context limit",
    "context size",
    "exceeds the maximum number of tokens",
];
/// What comes before the number of tokens that it can read.
const WINDOW_WORDS: [&str; 2] = ["maximum context length is ", "available context size ("];

/// A response with an error status, or one that reports an error in spite of its status.
pub(crate) struct Rejection {
    pub status: StatusCode,
    pub retry_after: Option<Duration>,
    /// Every name that the body gives the error, for example a code and a type.
    codes: Vec<String>,
    message: String,
    /// How many tokens the model reads and writes together, when the body names it.
    window: Option<u32>,
}

/// Says what an error means where its status misleads or says too little.
pub(crate) struct Rule {
    pub sign: Sign,
    pub meaning: Meaning,
}

pub(crate) enum Sign {
    Code(&'static [&'static str]),
    /// Words in the message, for errors that share their code with others.
    Words(&'static str),
    Status(u16),
}

#[derive(Clone, Copy)]
pub(crate) enum Meaning {
    /// Someone has to pay or raise a limit.
    NoCredit,
    WrongKey,
    NoModel,
    /// Nobody can answer without keeping what is sent.
    NoZeroRetention,
    /// The content was blocked, so sending it again cannot help.
    Blocked,
}

impl Rejection {
    pub fn new(status: StatusCode, retry_after: Option<Duration>, body: &str) -> Self {
        let body = serde_json::from_str(body).unwrap_or(Value::Null);
        Self::of(status, retry_after, &body)
    }

    /// Reads an error inside a successful response.
    pub fn inside(error: &Value) -> Self {
        let code = &error["code"];
        let status = code
            .as_u64()
            .and_then(|code| u16::try_from(code).ok())
            .and_then(|code| StatusCode::from_u16(code).ok())
            .or_else(|| match code.as_str()? {
                "rate_limit_exceeded" => Some(StatusCode::TOO_MANY_REQUESTS),
                "invalid_prompt" => Some(StatusCode::BAD_REQUEST),
                _ => None,
            });
        Self::of(status.unwrap_or(StatusCode::BAD_GATEWAY), None, error)
    }

    /// The error can be under `error` or `detail` or be the body itself, as an object or as a text.
    fn of(status: StatusCode, retry_after: Option<Duration>, body: &Value) -> Self {
        let mut codes = Vec::new();
        let mut message = None;
        let detail = &body["detail"];
        for part in [&body["error"], &detail["error"], detail, body] {
            let names = [
                &part["code"],
                &part["type"],
                &part["status"],
                &part["details"]["error_code"],
                &part["details"][0]["reason"],
                &part["metadata"]["limit_source"],
            ];
            codes.extend(names.into_iter().filter_map(|name| match name {
                Value::String(name) => Some(name.clone()),
                Value::Number(name) => Some(name.to_string()),
                _ => None,
            }));
            let text = part.as_str().or_else(|| part["message"].as_str());
            message = message.or(text.filter(|text| !text.trim().is_empty()));
        }
        let message = message.unwrap_or("no details given").to_owned();
        let window = body["error"]["n_ctx"].as_u64();
        Self {
            status,
            retry_after,
            codes,
            window: window
                .and_then(|window| u32::try_from(window).ok())
                .or_else(|| window_in(&message)),
            message,
        }
    }

    /// Whether the prompt, or the prompt with the room for the answer, does not fit.
    fn is_too_long(&self) -> bool {
        let message = self.message.to_lowercase();
        let is_code = |code: &String| TOO_LONG_CODES.contains(&code.as_str());
        self.codes.iter().any(is_code) || TOO_LONG_WORDS.iter().any(|words| message.contains(words))
    }

    fn fits(&self, sign: &Sign) -> bool {
        match sign {
            Sign::Code(known) => self.codes.iter().any(|code| known.contains(&code.as_str())),
            Sign::Words(words) => self.message.contains(words),
            Sign::Status(status) => self.status == *status,
        }
    }

    pub fn into_error(
        self,
        gateway: NamedGateway,
        model: &str,
        key: Option<&SecretString>,
    ) -> LlmError {
        let provider = gateway.kind.provider();
        let rule = provider.rules.iter().find(|rule| self.fits(&rule.sign));
        if rule.is_none() && self.is_too_long() {
            return LlmError::TooLong {
                window: self.window,
                message: quotable(&self.message, key),
            };
        }
        let meaning = rule.map(|rule| rule.meaning).or(match self.status {
            StatusCode::UNAUTHORIZED => Some(Meaning::WrongKey),
            StatusCode::PAYMENT_REQUIRED => Some(Meaning::NoCredit),
            StatusCode::NOT_FOUND => Some(Meaning::NoModel),
            _ => None,
        });
        // Only a plain 402 can mean that calls that are still running hold the credit.
        let retry_after = self.retry_after.filter(|_| rule.is_none());
        let message = quotable(&self.message, key);
        match meaning {
            Some(Meaning::NoCredit) => LlmError::OutOfCredit {
                gateway,
                message,
                retry_after,
            },
            Some(Meaning::WrongKey) => LlmError::KeyRefused { gateway },
            Some(Meaning::NoModel) => LlmError::ModelUnavailable {
                gateway,
                model: model.to_owned(),
                message,
            },
            Some(Meaning::NoZeroRetention) => LlmError::NoZeroRetention {
                gateway,
                model: model.to_owned(),
                message,
            },
            Some(Meaning::Blocked) => LlmError::Refused { reason: message },
            None => LlmError::Rejected {
                status: self.status,
                message,
                retry_after: self.retry_after,
            },
        }
    }
}

fn window_in(message: &str) -> Option<u32> {
    let after = |words: &&str| Some(message.split_once(*words)?.1);
    let rest = WINDOW_WORDS.iter().find_map(after)?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

/// The message without the key, which some providers repeat, and without its end when it is long.
fn quotable(message: &str, key: Option<&SecretString>) -> String {
    let key = key.map(ExposeSecret::expose_secret);
    let message = match key.filter(|key| !key.is_empty()) {
        Some(key) => message.replace(key, "[key]"),
        None => message.to_owned(),
    };
    let mut short: String = message.chars().take(LONGEST_MESSAGE).collect();
    if short.len() < message.len() {
        short.push_str("...");
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::GatewayKind;

    fn message(body: &str) -> String {
        let rejection = Rejection::new(StatusCode::BAD_REQUEST, None, body);
        let error = rejection.into_error(GatewayKind::Groq.into(), "m", Some(&"secret-key".into()));
        match error {
            LlmError::Rejected { message, .. } => message,
            other => panic!("{other}"),
        }
    }

    #[test]
    fn a_message_is_found_wherever_a_provider_puts_it() {
        for body in [
            r#"{"error": {"message": "why", "code": 400}}"#,
            r#"{"error": "why", "code": "invalid"}"#,
            r#"{"detail": {"error": "why"}}"#,
            r#"{"detail": "why"}"#,
            r#"{"object": "error", "message": "why", "code": "3000"}"#,
        ] {
            assert_eq!(message(body), "why", "{body}");
        }
        assert_eq!(message("<html>"), "no details given");
        assert_eq!(message(r#"{"error": {"message": ""}}"#), "no details given");
    }

    #[test]
    fn a_message_never_repeats_the_key_and_stays_short() {
        assert_eq!(
            message(r#"{"error": "wrong key secret-key given"}"#),
            "wrong key [key] given"
        );
        let long = format!(r#"{{"error": "{}"}}"#, "é".repeat(5000));
        assert_eq!(message(&long).chars().count(), LONGEST_MESSAGE + 3);
    }
}

//! The header that carries the key to an own server, where that is not the usual one.

use reqwest::header::HeaderName;
use thiserror::Error;

/// Longer than any that a service asks for.
const MOST_CHARS: usize = 64;

/// These steer the connection or say something about the request, so a key in them would break it or
/// change what it means. All that begin with one of [`TAKEN_FAMILIES`] are taken too.
const TAKEN: [&str; 26] = [
    "connection",
    "cookie",
    "cookie2",
    "date",
    "expect",
    "forwarded",
    "from",
    "host",
    "http2-settings",
    "keep-alive",
    "max-forwards",
    "origin",
    "pragma",
    "cache-control",
    "range",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "via",
    "warning",
    "x-real-ip",
    "x-request-id",
];
const TAKEN_FAMILIES: [&str; 8] = [
    "accept",
    "access-control-",
    "content-",
    "if-",
    "proxy-",
    "sec-",
    "x-forwarded-",
    "x-http-method",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KeyHeaderError {
    #[error("Enter only the name of the header, such as api-key.")]
    NotAName,
    #[error("This header has another job and cannot carry the key.")]
    Taken,
}

/// The name of a header that can carry a key. The key stands in it alone, without `Bearer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHeader(HeaderName);

impl KeyHeader {
    /// # Errors
    ///
    /// Fails when it is not the name of a header, or one that has another job.
    pub fn parse(text: &str) -> Result<Self, KeyHeaderError> {
        let text = text.trim();
        if text.len() > MOST_CHARS {
            return Err(KeyHeaderError::NotAName);
        }
        let name = HeaderName::from_bytes(text.as_bytes()).map_err(|_| KeyHeaderError::NotAName)?;
        let is_taken = TAKEN.contains(&name.as_str())
            || TAKEN_FAMILIES
                .iter()
                .any(|family| name.as_str().starts_with(family));
        if is_taken {
            return Err(KeyHeaderError::Taken);
        }
        Ok(Self(name))
    }

    /// In small letters.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_header_without_another_job_can_carry_a_key() {
        for (text, expected) in [
            ("api-key", "api-key"),
            (" X-API-Key ", "x-api-key"),
            ("Authorization", "authorization"),
            ("Ocp-Apim-Subscription-Key", "ocp-apim-subscription-key"),
        ] {
            assert_eq!(KeyHeader::parse(text).unwrap().as_str(), expected);
        }
        for text in [
            "",
            "api key",
            "api-key: secret",
            "api-key\r\nhost",
            ":authority",
            "schlüssel",
            &"a".repeat(65),
        ] {
            let refused = KeyHeader::parse(text);
            assert_eq!(refused, Err(KeyHeaderError::NotAName), "{text}");
        }
        for text in [
            "Host",
            "Connection",
            "Keep-Alive",
            "Proxy-Authorization",
            "TE",
            "Trailer",
            "Transfer-Encoding",
            "Upgrade",
            "Content-Length",
            "Content-Type",
            "Accept-Encoding",
            "Cookie",
            "X-Forwarded-For",
        ] {
            assert_eq!(KeyHeader::parse(text), Err(KeyHeaderError::Taken), "{text}");
        }
    }
}

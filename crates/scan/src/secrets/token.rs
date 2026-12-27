//! Secrets whose issuer is known from their format.

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use knightsaber_core::secret::{JSON_WEB_TOKEN, KnownToken, TOKEN_FORMATS, TokenFormat, Trust};
use regex::Regex;
use serde::Deserialize;

use super::judge::is_random_token;
use super::{Found, pattern};

/// Finds all formats at once, because almost no line has any.
static ANY: LazyLock<Regex> = LazyLock::new(|| {
    let shapes: Vec<&str> = TOKEN_FORMATS.iter().map(|format| format.shape).collect();
    pattern(&shapes.join("|"))
});

static FORMATS: LazyLock<Vec<Format>> =
    LazyLock::new(|| TOKEN_FORMATS.iter().map(Format::new).collect());

struct Format {
    shape: Regex,
    known_as: Vec<(Option<Regex>, &'static KnownToken)>,
}

impl Format {
    fn new(format: &'static TokenFormat) -> Self {
        let whole = |text: &str| pattern(&format!("^(?:{text})$"));
        Self {
            shape: whole(format.shape),
            known_as: format
                .known_as
                .iter()
                .map(|token| (token.strict.map(whole), token))
                .collect(),
        }
    }
}

pub(super) fn find(line: &str) -> impl Iterator<Item = Found<'_>> {
    ANY.find_iter(line).filter_map(|found| {
        let secret = found.as_str();
        let token = recognize(secret)?;
        let public = &secret[..token.public_chars];
        let is_real = is_random_token(&secret[token.public_chars..])
            && (token.kind != JSON_WEB_TOKEN || is_worth_a_report(secret));
        is_real.then_some(Found {
            at: found.range(),
            secret,
            kind: token.kind,
            public,
            is_certain: token.trust == Trust::Certain,
        })
    })
}

/// Whether the rules for known formats decide about a value, also when they never report it.
pub(super) fn is_known(value: &str) -> bool {
    // With spaces in its JSON, a web token does not have the usual first letters.
    let is_harmless_web_token =
        value.starts_with("ey") && value.split('.').count() == 3 && !is_worth_a_report(value);
    is_harmless_web_token || ANY.find(value).is_some_and(|found| found.start() == 0)
}

fn recognize(secret: &str) -> Option<&'static KnownToken> {
    let formats = FORMATS
        .iter()
        .filter(|format| format.shape.is_match(secret));
    formats
        .flat_map(|format| &format.known_as)
        .find(|(strict, _)| strict.as_ref().is_none_or(|strict| strict.is_match(secret)))
        .map(|(_, token)| *token)
}

/// Reads what a token says about itself. Some are made to be public, some are over, and a made-up one
/// is often that from the documentation of the format.
fn is_worth_a_report(token: &str) -> bool {
    #[derive(Deserialize)]
    struct Claims {
        #[serde(default)]
        role: serde_json::Value,
        #[serde(default)]
        sub: serde_json::Value,
        #[serde(default)]
        name: serde_json::Value,
        #[serde(default)]
        iss: serde_json::Value,
        #[serde(default)]
        exp: serde_json::Value,
    }
    let payload = token.split('.').nth(1).unwrap_or_default();
    let Ok(payload) = BASE64_URL_SAFE_NO_PAD.decode(payload) else {
        return false;
    };
    let Ok(claims) = serde_json::from_slice::<Claims>(&payload) else {
        return false;
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs());
    let is_over = claims.exp.as_u64().is_some_and(|end| end < now);
    let is_from_documents = claims.sub == "1234567890" || claims.name == "John Doe";
    // Supabase puts the first into every web page, and ships the second with its local setup.
    let is_public = claims.role == "anon" || claims.iss == "supabase-demo";
    !is_over && !is_from_documents && !is_public
}

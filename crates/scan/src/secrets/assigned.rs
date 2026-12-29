//! Secrets without a format of their own, found by the name or the place they stand in.

use std::sync::LazyLock;

use knightsaber_core::secret::{IS, MAYBE_NAME, QUOTED, SECRET_NAME, Syntax};
use regex::{Captures, Regex};

use super::judge::{entropy, is_hex, is_made_up, is_random_value};
use super::path::FileKind;
use super::{Found, pattern, token};

/// Longer lines are data or generated code. Known formats are still found in them.
const MAX_LINE_BYTES: usize = 2_000;

/// Every rule here needs one of these, and most lines have none.
static HINT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i-u)pass|pwd|secret|key|token|cred|auth|://"));

static QUOTED_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    let name = format!("(?:{SECRET_NAME}|{MAYBE_NAME})");
    pattern(&format!(
        r"(?i){name}{IS}(?:[\w.]{{1,20}}\()?[rbfuRBFU]{{0,2}}{QUOTED}"
    ))
});

/// As in .env, YAML and INI files.
static BARE_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&format!(
        r#"(?i)^\s*(?:-\s+)*(?:export\s+|set\s+|ENV\s+|ARG\s+)?(?:{SECRET_NAME}|{MAYBE_NAME})\s*[:=]\s*(?P<a>[^\s"'`\[{{(<|]\S*)\s*(?:[#;].*)?$"#
    ))
});

/// Names that end like that of a secret, but stand for something that everyone may see. They are
/// compared as [`words`] gives them, so that "latest" is no test and "canonical" is not "anon".
static HARMLESS_NAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?x)
        # No other word contains these.
        csrf | xsrf | checksum | publishable | placeholder | idempoten
        # What the value is, wherever the word stands. Some names join it to the next word.
        | _(?: public | anon(?:ymous)? | hash(?:ed)? | digest | fingerprint | integrity | etag
            | (?:unit|py|e2e|load|smoke)?test(?:ing|er)? | example | fake | dummy | sample
            | mock(?:ed)? | encrypted | sealed | cipher(?:text)?
          )(?:e?s)?\d*
          (?: key | token | secret | pass(?:word|wd)? | pwd | auth | user | account | api | net
            | db | data(?:base)? )*\d*_
        # What a key or token is for. A password for the same purpose is a secret.
        | (?: _(?: cache | next | page | sync | continuation | cursor | template | label | message
                | i18n | translation | challenge
                | (?:telemetry|analytics)(?:_api|_write|_instrumentation)?
              )s?
            | verification
          )_?(?:key|token)_?\d*_$
        | _(?:site|sort|primary|foreign|partition|write)_?key_?\d*_$",
    )
});

/// Placeholders for the name of a computer. A real name can end in the same letters.
static EXAMPLE_HOST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"example|yourdomain|mydomain|(?:^|\.)(?:(?:my|your|some|the|remote|local)[_-]?)?(?:host\.|server\.|domain\.com$)",
    )
});

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"\b(?P<scheme>[A-Za-z][A-Za-z0-9+.-]{1,30})://(?P<user>[^\s/:@"'`<>]*):(?P<password>[^\s/"'`@<>]+)@(?P<host>[^\s/:"'`?,<>)]+)"#,
    )
});

static AWS_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?i)\baws_?secret_?(?:access_?)?key\W{1,6}(?P<value>[A-Za-z0-9/+]{40})(?:\W|$)"#)
});
static AZURE_KEY: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bAccountKey=(?P<value>[A-Za-z0-9+/]{86}==)"));

pub(super) fn find<'a>(line: &'a str, file: &FileKind, found: &mut Vec<Found<'a>>) {
    if line.len() > MAX_LINE_BYTES || !HINT.is_match(line) {
        return;
    }
    let mut add = |new: Option<Found<'a>>| {
        let overlaps = |old: &Found<'_>, new: &Found<'_>| {
            old.at.start < new.at.end && new.at.start < old.at.end
        };
        if let Some(new) = new
            && !found.iter().any(|old| overlaps(old, &new))
        {
            found.push(new);
        }
    };
    for (rule, kind) in [
        (&AWS_SECRET, "AWS secret key"),
        (&AZURE_KEY, "Azure storage key"),
    ] {
        for captures in rule.captures_iter(line) {
            let value = Found::new(&captures, "value", kind, true);
            add(value.filter(|value| entropy(value.secret) >= 4.0 && !is_made_up(value.secret)));
        }
    }
    for captures in ADDRESS.captures_iter(line) {
        add(password_in_address(&captures));
    }
    // Among samples and in comments that document code, almost every value of this kind is made up.
    let is_documentation = ["* ", "/**", "///", "//!"]
        .iter()
        .any(|mark| line.trim_start().starts_with(mark));
    if file.is_sample || is_documentation {
        return;
    }
    for captures in QUOTED_VALUE.captures_iter(line) {
        add(assigned(&captures));
    }
    if file.syntax == Syntax::Text
        && let Some(captures) = BARE_VALUE.captures(line)
    {
        add(assigned(&captures));
    }
}

fn assigned<'a>(captures: &Captures<'a>) -> Option<Found<'a>> {
    let (name, is_telling) = match (captures.name("name"), captures.name("maybe")) {
        (Some(name), _) => (name.as_str(), true),
        (None, name) => (name?.as_str(), false),
    };
    let quote = ["a", "b", "c"]
        .into_iter()
        .find(|group| captures.name(group).is_some())?;
    let value = Found::new(captures, quote, "password or key", false)?;
    // Keys that their issuers made for web pages.
    let is_public = ["pk_", "sb_publishable_", "phc_"]
        .iter()
        .any(|start| value.secret.starts_with(start));
    let is_secret = is_random_value(value.secret)
        && !is_public
        // The rules for known formats have decided about it already.
        && !token::is_known(value.secret)
        // A hash looks the same, so the name has to leave no doubt.
        && (is_telling || !is_hex(value.secret))
        && !HARMLESS_NAME.is_match(&words(name));
    is_secret.then_some(value)
}

/// The words of a name in small letters, with a `_` around each: "publicApiKey" is "_public_api_key_".
fn words(name: &str) -> String {
    let mut words = String::from("_");
    let mut before = '_';
    let mut rest = name.chars().peekable();
    while let Some(c) = rest.next() {
        let ends_capitals =
            before.is_alphanumeric() && rest.peek().is_some_and(|next| next.is_lowercase());
        if c.is_uppercase() && (before.is_lowercase() || ends_capitals) {
            words.push('_');
        }
        if c.is_alphanumeric() {
            words.extend(c.to_lowercase());
        } else {
            words.push('_');
        }
        before = c;
    }
    words.push('_');
    words
}

fn password_in_address<'a>(captures: &Captures<'a>) -> Option<Found<'a>> {
    let scheme = captures["scheme"].to_ascii_lowercase();
    let is_database = [
        "postgres",
        "mysql",
        "mariadb",
        "mongodb",
        "redis",
        "amqp",
        "mssql",
        "sqlserver",
        "clickhouse",
        "cockroach",
        "snowflake",
        "libsql",
        "nats",
    ]
    .iter()
    .any(|database| scheme.starts_with(database));
    let kind = if is_database {
        "database address with a password"
    } else {
        "address with a password"
    };
    let found = Found::new(captures, "password", kind, is_database)?;
    let is_secret = is_real_host(&captures["host"])
        && is_real_password(found.secret)
        && found.secret != &captures["user"];
    is_secret.then_some(found)
}

/// Names that work only on one computer, and those reserved for examples, protect nothing.
fn is_real_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    let has_name = host.contains('.') && !host.contains(['$', '{', '}', '%', '*', '[', '\\', '(']);
    let is_local = ["127.", "10.", "192.168.", "0.0.0.0"]
        .iter()
        .any(|start| host.starts_with(start))
        || host.strip_prefix("172.").is_some_and(|rest| {
            // Only this part of them is private. Without a number it is a placeholder.
            let second = rest.split('.').next().unwrap_or_default();
            second
                .parse()
                .is_ok_and(|second: u8| (16..32).contains(&second))
                || second == "x"
        });
    let is_reserved = [
        ".test",
        ".local",
        ".localhost",
        ".internal",
        ".invalid",
        ".lan",
    ]
    .iter()
    .any(|end| host.ends_with(end));
    let last_label = host.rsplit('.').next().unwrap_or_default();
    has_name && !is_local && !is_reserved && !last_label.is_empty() && !EXAMPLE_HOST.is_match(host)
}

/// Shorter than a generated key, but not a word either.
fn is_real_password(password: &str) -> bool {
    let is_reference = password.contains(['$', '{', '}', '(', ')', '[', ']', '\\', '*'])
        || password.starts_with(['%', ':']);
    let has_digit = password.bytes().any(|byte| byte.is_ascii_digit());
    let has_letter = password.bytes().any(|byte| byte.is_ascii_alphabetic());
    let is_word_and_number = password
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .bytes()
        .all(|byte| byte.is_ascii_lowercase());
    password.len() >= 10
        && !is_reference
        && has_digit
        && has_letter
        && !is_word_and_number
        && entropy(password) >= 3.0
        && !is_made_up(password)
        && !password.to_ascii_lowercase().contains("pass")
}

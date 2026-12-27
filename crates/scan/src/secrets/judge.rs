//! Tells made-up values and ordinary text from secrets.

use std::sync::LazyLock;

use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use regex::Regex;

/// Words that people put into a value to say that it is not real.
static MADE_UP: LazyLock<Regex> = LazyLock::new(|| {
    super::pattern(
        r"(?i)example|sample|dummy|fake|placeholder|change.?me|replace|redacted|your.|insert|\btest|test\b|testing|_test|mock|foobar|xxxx|\*\*\*|\.\.\.|todo|n0t.?a|not.?a.?real|invalid|deadbeef|lorem|hunter2|abc123|123abc|def456|secret.?key|password",
    )
});

/// Whether this was typed by hand to stand for a secret.
pub(super) fn is_made_up(value: &str) -> bool {
    MADE_UP.is_match(value) || has_pattern(value)
}

/// Repeated and counted-up characters, which a random value of this length does not have.
fn has_pattern(value: &str) -> bool {
    const RUN: usize = 6;
    let bytes = value.as_bytes();
    let mut same = 1;
    let mut up = 1;
    let mut down = 1;
    for pair in bytes.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let extend = |run: usize, goes_on: bool| if goes_on { run + 1 } else { 1 };
        same = extend(same, a == b);
        up = extend(up, b.is_ascii_alphanumeric() && a.checked_add(1) == Some(b));
        down = extend(
            down,
            a.is_ascii_alphanumeric() && b.checked_add(1) == Some(a),
        );
        if same.max(up).max(down) >= RUN {
            return true;
        }
    }
    // "0123456789" is caught above, "abababab" is not.
    bytes.len() >= 16 && bytes.iter().skip(4).zip(bytes).all(|(a, b)| a == b)
}

/// Bits per character, from 0 for one repeated character to 6 for random base 64.
pub(super) fn entropy(value: &str) -> f64 {
    let mut counts = [0_u32; 256];
    for byte in value.bytes() {
        counts[usize::from(byte)] += 1;
    }
    let total = value.len() as f64;
    let shares = counts.iter().filter(|count| **count > 0);
    shares
        .map(|count| {
            let share = f64::from(*count) / total;
            -share * share.log2()
        })
        .sum()
}

/// The part of a known format after its fixed start.
pub(super) fn is_random_token(body: &str) -> bool {
    let needed = if is_hex(body) { 2.5 } else { 3.0 };
    entropy(body) >= needed && !is_made_up(body) && encoded_text(body).is_none()
}

/// What a value in base 64 says, if that is text. Random bytes are never text by chance. A value can
/// have several parts with dots between them, and its end can be missing.
fn encoded_text(value: &str) -> Option<String> {
    const MIN_BYTES: usize = 12;
    let is_text = |byte: &u8| byte.is_ascii_graphic() || byte.is_ascii_whitespace();
    let mut bytes = Vec::new();
    for part in value.trim_end_matches('=').split('.') {
        let part = part.replace('-', "+").replace('_', "/");
        let whole = part.len() - part.len() % 4;
        bytes.extend(BASE64_STANDARD_NO_PAD.decode(part.get(..whole)?).ok()?);
    }
    let is_text = bytes.len() >= MIN_BYTES && bytes.iter().all(is_text);
    is_text.then(|| String::from_utf8(bytes).ok())?
}

/// A value without a known format, which has to look like the output of a random generator.
pub(super) fn is_random_value(value: &str) -> bool {
    match encoded_text(value) {
        Some(text) => is_random_text(&text),
        None => is_random_text(value),
    }
}

fn is_random_text(value: &str) -> bool {
    const LENGTH: std::ops::RangeInclusive<usize> = 16..=256;
    if !LENGTH.contains(&value.len()) || is_made_up(value) || is_uuid(value) {
        return false;
    }
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "+/=_-.~!@#%^&*$".contains(c);
    if !value.chars().all(is_plain) || value.starts_with(['/', '.', '$', '@', '#', '%']) {
        return false;
    }
    if is_hex(value) {
        // The usual sizes of keys. Other lengths are colors, ids and numbers.
        return matches!(value.len(), 32 | 40 | 48 | 64 | 96 | 128) && entropy(value) >= 3.0;
    }
    entropy(value) >= 3.5 && has_random_part(value) && !is_mostly_words(value)
}

/// Whether more than half of it is made of words, as in "useNoSpecialSymbols1". Random letters rarely
/// form one: three small letters in a row, or seven where there are no capital ones.
fn is_mostly_words(value: &str) -> bool {
    let bytes = value.as_bytes();
    let has_capitals = bytes.iter().any(u8::is_ascii_uppercase);
    let shortest = if has_capitals { 3 } else { 7 };
    let mut in_words = 0;
    let mut at = 0;
    for run in bytes.split(|byte| !byte.is_ascii_lowercase()) {
        if run.len() >= shortest {
            let is_capitalized = at > 0 && bytes[at - 1].is_ascii_uppercase();
            in_words += run.len() + usize::from(is_capitalized);
        }
        at += run.len() + 1;
    }
    in_words * 2 > value.len()
}

/// Words joined by dashes or dots have entropy too, but none of their parts mixes characters.
fn has_random_part(value: &str) -> bool {
    value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.len() >= 12 && changes(part) >= part.len() / 4)
        || (value.len() >= 20 && changes(value) >= value.len() / 3)
}

/// How often the kind of character changes: digit, small or capital letter, or another. The step
/// from a capital to a small letter does not count, because words begin that way. Neither do the
/// marks that join words.
fn changes(value: &str) -> usize {
    let kind = |byte: u8| match byte {
        b'0'..=b'9' => 0,
        b'a'..=b'z' => 1,
        b'A'..=b'Z' => 2,
        _ => 3,
    };
    let digits = value.bytes().filter(u8::is_ascii_digit).count();
    if digits < 2 {
        return 0;
    }
    let kinds = value
        .bytes()
        .filter(|byte| !b"._-/:".contains(byte))
        .map(kind);
    let steps = kinds.clone().zip(kinds.skip(1));
    steps.filter(|(a, b)| a != b && (*a, *b) != (2, 1)).count()
}

pub(super) fn is_hex(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !(value.bytes().any(|byte| byte.is_ascii_uppercase())
            && value.bytes().any(|byte| byte.is_ascii_lowercase()))
}

fn is_uuid(value: &str) -> bool {
    let parts = value.split('-').map(str::len);
    parts.eq([8, 4, 4, 4, 12])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_values_are_told_from_words_and_ids() {
        for random in [
            "q7Rk2LmX9vTz4BnW8sYd",
            "9f8b2c71d04e6a35b7c81f2e6d3a9054",
            "k9$Lm2@xQ7!pR4&vT8zW1",
            "Zx8/Qw3+Lk9/Tr2+Mv7/Bn4+Hs6=",
            "wJ7lrXU8nFEMI2K9MDENGbPxRfi3YCzY5Kq1Lr0s",
        ] {
            assert!(is_random_value(random), "{random}");
        }
        for plain in [
            "correct-horse-battery-staple",
            "my-service-account-name-v2",
            "123e4567-e89b-12d3-a456-426614174000",
            "https://auth.acme.test/oauth2/token",
            "/run/secrets/db_password_2",
            "UserAccessTokenRepository2",
            "00000000000000000000000000000000",
            "abcdefghijklmnop1234567890",
            "your-api-key-goes-here-123",
            "AKIAIOSFODNN7EXAMPLE",
            "resource.user.token.v1beta2",
            "short1A",
            "d0notUseSpecialSymbolsForPq123-",
            // "This is an example of a shorter text"
            "VGhpcyBpcyBhbiBleGFtcGxlIG9mIGEgc2hvcnRlciB0ZXh0",
            // {"alg":"HS256","typ":"JWT"}.{"name":"Acme Shop
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJuYW1lIjoiQWNtZSBTaG9wIiwi",
            "2026-12-01T10:11:12.000Z",
            "abcd1234abcd1234abcd1234",
        ] {
            assert!(!is_random_value(plain), "{plain}");
        }
    }

    #[test]
    fn made_up_tokens_are_recognized() {
        for body in [
            "xxxxxxxxxxxxxxxxxxxx",
            "1234567890abcdef",
            "aaaaaaaaaaaa",
            "",
        ] {
            assert!(!is_random_token(body), "{body}");
        }
        assert!(is_random_token("aB3dE6gH9jK2mN5pQ8sT1vW4xY7z"));
        assert!(is_random_token("0a1b9c3d8e5f6172"));
    }
}

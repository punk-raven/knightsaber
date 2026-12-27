//! Private keys, which a line announces and the lines after it hold.

use std::sync::LazyLock;

use knightsaber_core::secret::PRIVATE_KEY_BEGIN;
use regex::Regex;

use super::judge::{entropy, is_made_up};
use super::{Found, pattern};

/// How far below its first line a key has to begin. Some start with a few lines about themselves.
const MAX_HEADER_LINES: usize = 6;

static BEGIN: LazyLock<Regex> = LazyLock::new(|| pattern(PRIVATE_KEY_BEGIN));
/// A line of a key is much longer than any word, and the last one may be short.
static BODY: LazyLock<Regex> = LazyLock::new(|| pattern(r"[A-Za-z0-9+/]{40,}={0,2}"));

/// `next` are the added lines that follow this one. The frame of a key alone is no secret, and
/// programs that look for keys contain it.
pub(super) fn find<'a>(
    line: &'a str,
    mut next: impl Iterator<Item = &'a str>,
) -> Option<Found<'a>> {
    let frame = BEGIN.find(line)?;
    let body = body(&line[frame.end()..])
        .or_else(|| next.by_ref().take(MAX_HEADER_LINES).find_map(body))?;
    Some(Found {
        at: frame.start()..line.len(),
        secret: body,
        kind: "private key",
        public: "",
        is_certain: true,
    })
}

fn body(line: &str) -> Option<&str> {
    let body = BODY.find(line)?.as_str();
    // The first line of a key in the format of OpenSSH has the lowest, with 4.1.
    (entropy(body) >= 3.7 && !is_made_up(body)).then_some(body)
}

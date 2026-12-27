//! What counts as code when habits are looked for, and the part of it that a model is shown.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::{Arc, LazyLock};

use regex::{Regex, RegexBuilder};

use crate::docs::Language;
use crate::knowledge::search::is_comment;
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::{SourceFile, is_test};

/// About 25,000 tokens.
const SAMPLE_CHARS: usize = 80_000;
const FILE_CHARS: usize = 5_000;
const FILES_PER_AREA: usize = 6;
const MAX_SHOWN_LINE: usize = 160;
/// A larger file is generated.
const MAX_FILE_BYTES: usize = 300 * 1024;
/// A file about something names it often, but a long one is not better than several short ones.
const MAX_LINES_COUNTED: usize = 12;
const PATH_COUNTS_AS: usize = 6;

/// The words that code about access, payments, stored data, background jobs and errors uses.
static AREAS: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
        "auth|permission|session|role|tenant|access|guard|policy|privacy|owner",
        "payment|price|amount|invoice|refund|billing|money|currency|charge|cents",
        r"insert|update|delete|transaction|migration|repository|\bdb\b|database|\bsql",
        r"jobs?\b|worker|queue|\btasks?\b|cron|schedul|retry|retries|idempoten",
        r"except\b|catch\b|raise\b|throw\b|rollback|\berr\(|on_error|onerror",
    ]
    .map(|words| {
        let words = RegexBuilder::new(words).case_insensitive(true).build();
        words.expect("the patterns for areas are valid")
    })
});

/// Whether habits of the product can show in this file.
pub(super) fn is_product(path: &str) -> bool {
    Syntax::of(path) == Syntax::Code && !is_test(path)
}

/// Leaves only what runs, on the lines where it stood. A comment proves nothing about the code, and
/// it is the easiest place to talk to a model.
pub(super) fn without_comments(path: &str, content: &str) -> String {
    let mut text = match Language::of(path) {
        Some(language) => {
            let mut text = String::with_capacity(content.len());
            let mut end = 0;
            for comment in language.comments(content) {
                text.push_str(&content[end..comment.span.start]);
                let hidden = content[comment.span.clone()].chars();
                text.extend(hidden.filter(|own| *own == '\n'));
                end = comment.span.end;
            }
            text + &content[end..]
        }
        None => {
            let lines = content.lines().map(|line| {
                if is_comment(line) {
                    ""
                } else {
                    before_comment(line)
                }
            });
            lines.collect::<Vec<_>>().join("\n")
        }
    };
    // Rust keeps the tests of a file at its end.
    if path.ends_with(".rs")
        && let Some(tests) = text.find("\n#[cfg(test)]\nmod ")
    {
        text.truncate(tests);
    }
    text
}

/// Cuts a comment at the end of a line, unless the slashes stand in a string.
fn before_comment(line: &str) -> &str {
    let mut marks = line.match_indices(" //").map(|(at, _)| at);
    let end = marks.find(|&at| line[..at].matches('"').count().is_multiple_of(2));
    &line[..end.unwrap_or(line.len())]
}

/// Chooses files for each area and shows the code in them. Empty when there is nothing to look at.
pub(super) fn sample(code: &[Arc<SourceFile>]) -> String {
    let mut ranked: [Vec<(usize, usize)>; 5] = Default::default();
    for (file, source) in code.iter().enumerate() {
        if !is_product(&source.path) || source.content.len() > MAX_FILE_BYTES {
            continue;
        }
        for (area, words) in AREAS.iter().enumerate() {
            let lines = source.content.lines();
            let lines = lines.filter(|line| !is_comment(line) && words.is_match(line));
            let mut score = lines.take(MAX_LINES_COUNTED).count();
            if words.is_match(&source.path) {
                score += PATH_COUNTS_AS;
            }
            if score > 0 {
                ranked[area].push((score, file));
            }
        }
    }
    for files in &mut ranked {
        files.sort_by_key(|(score, file)| (Reverse(*score), *file));
    }
    let mut chosen = BTreeSet::new();
    let mut size = 0;
    let mut shown = Vec::new();
    // In turns, so that no area takes the room of another.
    for turn in 0..FILES_PER_AREA {
        for files in &ranked {
            let Some((_, file)) = files.get(turn) else {
                continue;
            };
            if !chosen.insert(*file) {
                continue;
            }
            let text = show(&code[*file]);
            if size + text.len() <= SAMPLE_CHARS {
                size += text.len();
                shown.push((*file, text));
            }
        }
    }
    // Neighbors stand together, because habits show in what they have in common.
    shown.sort_unstable_by_key(|(file, _)| *file);
    shown.into_iter().map(|(_, text)| text).collect()
}

/// Shows the first part of a file without its comments and empty lines.
fn show(file: &SourceFile) -> String {
    let code = without_comments(&file.path, &file.content);
    let mut text = format!("\n=== {} ===\n", show_line(&file.path));
    for line in show_lines(code.lines(), Syntax::Code) {
        if line.trim().is_empty() {
            continue;
        }
        if text.len() > FILE_CHARS {
            text.push_str("...\n");
            break;
        }
        let line: String = line.chars().take(MAX_SHOWN_LINE).collect();
        let _ = writeln!(text, "{line}");
    }
    text
}

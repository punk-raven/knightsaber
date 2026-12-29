//! The code that a model sees while it answers, and the search for the lines it quotes.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::slice;

use knightsaber_core::finding::Finding;

use super::Talk;
use crate::docs::is_only_comment;
use crate::redact::{HIDDEN, show_line};
use crate::related::is_test;
use crate::render::{ShownFile, write_part};
use crate::review::ChangedFile;
use crate::vet::{is_long, squash};

/// How many lines above and below the finding are shown.
const MARGIN: u32 = 80;
const RELATED_CHARS: usize = 8_000;
const NAMED_CHARS: usize = 12_000;
const MAX_PROOF_LINES: usize = 8;

/// Lines of code that decide a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub path: String,
    pub line: u32,
    /// As the model saw them, so without secrets.
    pub code: String,
}

/// A line of the product, as it was shown.
struct Line<'a> {
    path: &'a str,
    number: u32,
    text: &'a str,
}

pub(super) struct ShownCode(String);

impl ShownCode {
    pub async fn new(talk: &Talk<'_>) -> Self {
        let Talk {
            finding, codebase, ..
        } = talk;
        let mut text = String::new();
        let mut around = (*finding).clone();
        match talk.file {
            Some(file) => {
                let lines = finding.start_line.saturating_sub(MARGIN).max(1)
                    ..=finding.end_line.saturating_add(MARGIN);
                let content = file.content.as_deref().unwrap_or_default();
                // What the finding is about helps to look up what belongs to it.
                let own = content
                    .lines()
                    .skip(finding.start_line.saturating_sub(1) as usize);
                let count = finding.end_line.saturating_sub(finding.start_line) as usize + 1;
                around.evidence = own.take(count.min(50)).collect::<Vec<_>>().join("\n");
                let part = ShownFile::new(&file.diff, content).part(&BTreeSet::from_iter(lines));
                let path = show_line(&file.diff.path);
                let _ = write!(text, "=== {path} ===\n{}", write_part(&part));
            }
            None => text.push_str("The file of the finding is no longer part of the change.\n"),
        }
        let said = talk.newest();
        let named = codebase.look_named_in(said, &finding.path, NAMED_CHARS);
        let named = named.await;
        around.explanation = format!("{} {said}", finding.explanation);
        let shown = format!("{text}{named}");
        let related = codebase.look_around(slice::from_ref(&around), &shown, RELATED_CHARS);
        let related = related.await;
        Self(format!("{shown}{related}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Lists what is there now, without the lines that were removed.
    fn lines(&self) -> impl Iterator<Item = Line<'_>> {
        let mut path = "";
        self.0.lines().filter_map(move |line| {
            if let Some(heading) = line.strip_prefix("=== ") {
                let heading = heading.strip_suffix(" ===").unwrap_or(heading);
                path = heading.strip_suffix(" (elsewhere)").unwrap_or(heading);
                return None;
            }
            let (start, text) = line.split_once(" | ")?;
            let number = start.trim_start_matches('+').trim().parse().ok()?;
            Some(Line { path, number, text })
        })
    }

    /// Finds the quoted lines. Returns `None` when one of them was not shown, or when none of them
    /// is code of the product.
    pub fn find(&self, quote: &str, talk: &Talk<'_>) -> Option<Proof> {
        let quoted: Vec<String> = quote
            .lines()
            .map(squash)
            .filter(|line| !line.is_empty())
            .collect();
        if quoted.is_empty() || quoted.len() > MAX_PROOF_LINES {
            return None;
        }
        let shown: Vec<(Line<'_>, String)> = self
            .lines()
            .map(|line| {
                let text = squash(line.text);
                (line, text)
            })
            .collect();
        let has = |at: usize, wanted: &String| {
            let line = shown.get(at).map(|(_, text)| text);
            line.is_some_and(|text| text == wanted || is_long(wanted) && text.contains(wanted))
        };
        // Together at one place, or else each line somewhere.
        let together = (0..shown.len()).find(|start| {
            quoted
                .iter()
                .zip(*start..)
                .all(|(wanted, at)| has(at, wanted))
        });
        let places: Vec<usize> = match together {
            Some(start) => (start..start + quoted.len()).collect(),
            None => quoted
                .iter()
                .map(|wanted| (0..shown.len()).find(|at| has(*at, wanted)))
                .collect::<Option<_>>()?,
        };
        let contents = talk.contents();
        let first = places.iter().map(|at| &shown[*at]).find(|(line, text)| {
            is_long(text)
                && !text.contains(&squash(HIDDEN))
                && counts(line, talk.finding, &contents)
        })?;
        let code: Vec<&str> = places.iter().map(|at| shown[*at].0.text).collect();
        Some(Proof {
            path: first.0.path.to_owned(),
            line: first.0.number,
            code: dedent(&code),
        })
    }
}

/// Whether a secret stands in these lines, so that nobody may talk the finding away.
#[must_use]
pub fn hides_secret(file: &ChangedFile, start_line: u32, end_line: u32) -> bool {
    let content = file.content.as_deref().unwrap_or_default();
    let changed = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let changed = changed.filter_map(|line| line.new_line).max();
    // A model can name an end far behind that of the file.
    let last = u32::try_from(content.lines().count()).unwrap_or(u32::MAX);
    let last = last.max(changed.unwrap_or(0));
    let lines = BTreeSet::from_iter(start_line..=end_line.min(last));
    write_part(&ShownFile::new(&file.diff, content).part(&lines)).contains(HIDDEN)
}

/// A comment or a test can say anything. Only code that runs in the product proves something.
fn counts(line: &Line<'_>, finding: &Finding, contents: &HashMap<String, &str>) -> bool {
    let is_product = !is_test(line.path) || is_test(&finding.path);
    let content = contents.get(line.path);
    is_product && content.is_some_and(|text| !is_only_comment(line.path, text, line.number))
}

fn dedent(lines: &[&str]) -> String {
    let filled = lines.iter().filter(|line| !line.trim().is_empty());
    let indent = filled
        .map(|line| line.len() - line.trim_start().len())
        .min();
    let own = lines
        .iter()
        .map(|line| line.get(indent.unwrap_or(0)..).unwrap_or_default());
    own.collect::<Vec<_>>().join("\n")
}

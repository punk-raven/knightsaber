//! Finds the places in the code that a model is shown for a rule.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write;
use std::sync::Arc;

use super::claim::Claim;
use super::excerpt::around;
use super::names::Names;
use super::search::{Found, Place, Spot, search};
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::SourceFile;

const MAX_PLACES: usize = 10;
/// Leaves room for several rules in one request.
const MAX_RULE_CHARS: usize = 14_000;
const MAX_SHOWN_LINE: usize = 160;
const SHOWN_FILES: usize = 8;

/// The code that rules are compared with.
#[derive(Debug)]
pub(super) struct Code {
    files: Vec<Arc<SourceFile>>,
    names: Names,
}

/// Where a rule applies, for the model that proposes searches.
#[derive(Debug)]
pub(super) struct Surroundings {
    pub files: usize,
    pub examples: Vec<String>,
    pub names: Vec<String>,
}

/// A place that a model is asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shown {
    pub place: Place,
    /// The first and the last line of what is shown, counted from 1.
    pub lines: (u32, u32),
    pub text: String,
}

/// The result of the searches for one rule.
#[derive(Debug, Clone, Default)]
pub(super) struct Look {
    pub files: u32,
    pub found: u32,
    pub shown: Vec<Shown>,
    /// Whether at least one search could be used, even if it found nothing.
    pub has_searched: bool,
    /// What to tell a model whose searches did not work.
    pub problems: Vec<String>,
}

impl Code {
    pub fn new(mut files: Vec<Arc<SourceFile>>) -> Self {
        // The same code leads to the same sample, in whatever order it was downloaded.
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Self {
            names: Names::new(&files),
            files,
        }
    }

    pub fn surroundings(&self, claim: &Claim) -> Surroundings {
        let Ok(scope) = claim.scope.matcher() else {
            return Surroundings {
                files: 0,
                examples: Vec::new(),
                names: Vec::new(),
            };
        };
        let inside = self.files.iter().filter(|file| scope.matches(&file.path));
        let paths: Vec<&str> = inside.map(|file| file.path.as_str()).collect();
        let step = paths.len().div_ceil(SHOWN_FILES).max(1);
        let examples = paths.iter().step_by(step).map(|path| show_line(path));
        let rule = format!("{} {}", claim.text, claim.quote);
        let names = self.names.like(&rule, &self.files);
        Surroundings {
            files: paths.len(),
            examples: examples.collect(),
            names: names.into_iter().map(str::to_owned).collect(),
        }
    }

    /// Runs the searches for one rule. `cache` keeps files that are ready to be shown.
    pub fn look(
        &self,
        claim: &Claim,
        patterns: &[String],
        cache: &mut HashMap<usize, Vec<String>>,
    ) -> Look {
        let Ok(scope) = claim.scope.matcher() else {
            return Look::default();
        };
        let found = search(&self.files, &scope, patterns);
        let mut look = Look {
            files: found.files,
            found: u32::try_from(found.count()).unwrap_or(u32::MAX),
            shown: Vec::new(),
            has_searched: !found.spots.is_empty(),
            problems: problems(patterns, &found),
        };
        let mut size = 0;
        for spot in found.sample(&self.files, MAX_PLACES) {
            let lines = match cache.entry(spot.file) {
                Entry::Occupied(lines) => lines.into_mut(),
                Entry::Vacant(free) => free.insert(self.readable(spot.file)),
            };
            let shown = show(&self.files[spot.file], lines, spot);
            size += shown.text.len();
            if size > MAX_RULE_CHARS && !look.shown.is_empty() {
                break;
            }
            look.shown.push(shown);
        }
        look
    }

    pub fn files(&self) -> &[Arc<SourceFile>] {
        &self.files
    }

    pub fn shown(&self, spot: &Spot) -> Shown {
        show(&self.files[spot.file], &self.readable(spot.file), spot)
    }

    /// Shows a place that was found before.
    pub fn show(&self, place: &Place) -> Option<String> {
        let file = self.files.iter().position(|file| file.path == place.path)?;
        let line = usize::try_from(place.line).ok()?.checked_sub(1)?;
        let source = &self.files[file];
        let lines: Vec<&str> = source.content.lines().collect();
        let excerpt = (line < lines.len()).then(|| around(&lines, line))?;
        let spot = Spot {
            file,
            line,
            excerpt,
        };
        Some(self.shown(&spot).text)
    }

    /// The whole file, because a secret can begin far above the line that is shown.
    fn readable(&self, file: usize) -> Vec<String> {
        let file = &self.files[file];
        show_lines(file.content.lines(), Syntax::of(&file.path))
    }
}

fn problems(patterns: &[String], found: &Found) -> Vec<String> {
    if patterns.is_empty() {
        return vec!["no pattern was given".to_owned()];
    }
    let mut problems: Vec<String> = found
        .failed
        .iter()
        .map(|(pattern, error)| format!("{}: {error}", show_line(pattern)))
        .collect();
    if found.count() == 0 {
        let failed = |pattern: &&String| !found.failed.iter().any(|(own, _)| own == *pattern);
        let empty = patterns.iter().filter(failed);
        problems.extend(empty.map(|pattern| format!("{}: found nothing", show_line(pattern))));
    }
    problems
}

fn show(file: &SourceFile, lines: &[String], spot: &Spot) -> Shown {
    let number = |line: usize| u32::try_from(line + 1).unwrap_or(u32::MAX);
    let range = &spot.excerpt.lines;
    let mut text = String::new();
    let mut last = 0;
    for line in spot.excerpt.headers.iter().copied().chain(range.clone()) {
        if line > last {
            text.push_str("      ...\n");
        }
        last = line + 1;
        let shown: String = lines[line].chars().take(MAX_SHOWN_LINE).collect();
        let _ = writeln!(text, "{:>5} {shown}", line + 1);
    }
    if last < lines.len() {
        text.push_str("      ...\n");
    }
    Shown {
        place: Place {
            path: file.path.clone(),
            line: number(spot.line),
        },
        lines: (number(range.start), number(range.end - 1)),
        text,
    }
}

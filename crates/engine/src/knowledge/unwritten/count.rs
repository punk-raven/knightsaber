//! Counts how many places in the code keep to a rule that nobody wrote down. A model only says what
//! to search for, so no number depends on what it claims.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use regex::Regex;

use super::code::{is_product, without_comments};
use super::{Proposal, Within};
use crate::knowledge::excerpt::{Excerpt, MAX_LINES, around, block_at, function_at};
use crate::knowledge::scope::Matcher;
use crate::knowledge::search::{MAX_LINE_CHARS, SearchError, Spot, compile, is_import};
use crate::related::SourceFile;

/// For all searches of a run together.
const MAX_TIME: Duration = Duration::from_secs(30);
/// A search that finds more is not about one thing.
const MAX_PLACES: usize = 20_000;

static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_]{3,}").expect("the pattern for names is valid"));
static CLASS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[A-Za-z]").expect("the pattern for classes is valid"));

/// The places that a rule is about.
#[derive(Debug, Default)]
pub(super) struct Count {
    pub following: Vec<Spot>,
    pub others: Vec<Spot>,
}

impl Count {
    /// In how many files the rule is kept.
    pub fn files(&self) -> usize {
        let files: HashSet<usize> = self.following.iter().map(|spot| spot.file).collect();
        files.len()
    }
}

/// Why a search shows nothing about a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum BadSearch {
    #[error("its search failed: {0}")]
    Unusable(#[from] SearchError),
    #[error("its search fits any code")]
    FitsAnything,
    /// It finds only places that keep to the rule, so it could never find one that does not.
    #[error("its search cannot find a place that breaks it")]
    Circular,
}

struct Open {
    scope: Matcher,
    about: Regex,
    keeps: Regex,
    within: Within,
    is_circular: bool,
    count: Count,
}

impl Open {
    fn new(search: &Proposal, scope: Matcher) -> Result<Self, BadSearch> {
        if names_in(&search.keeps).is_empty() {
            return Err(BadSearch::FitsAnything);
        }
        Ok(Self {
            scope,
            about: compile(&search.about)?,
            keeps: compile(&search.keeps)?,
            within: search.within,
            is_circular: true,
            count: Count::default(),
        })
    }

    fn look_at(&mut self, file: usize, code: &[&str], shown: &[&str]) -> Result<(), BadSearch> {
        let mut seen = HashSet::new();
        for (line, text) in code.iter().enumerate() {
            if text.len() > MAX_LINE_CHARS || is_import(text) {
                continue;
            }
            let Some(hit) = self.about.find(text) else {
                continue;
            };
            let place = match self.within {
                Within::Statement => block_at(code, line),
                Within::Function => function_at(code, line),
            };
            // Several matches in one function are one place.
            if !seen.insert((place.start, place.end)) {
                continue;
            }
            let mut lines = code[place].iter();
            let is_kept = lines.any(|own| own.len() <= MAX_LINE_CHARS && self.keeps.is_match(own));
            self.is_circular &= is_kept && self.keeps.is_match(hit.as_str());
            let spot = Spot {
                file,
                line,
                excerpt: excerpt(shown, code, line),
            };
            if is_kept {
                self.count.following.push(spot);
            } else {
                self.count.others.push(spot);
            }
            if self.count.following.len() + self.count.others.len() > MAX_PLACES {
                return Err(SearchError::TooBroad.into());
            }
        }
        Ok(())
    }
}

/// Shows the function around a line and nothing of its neighbors, which may treat a rule differently.
fn excerpt(shown: &[&str], code: &[&str], line: usize) -> Excerpt {
    let function = function_at(code, line);
    if function.len() > MAX_LINES {
        return around(shown, line);
    }
    Excerpt {
        headers: Vec::new(),
        lines: function,
    }
}

/// Runs all searches in one pass, because taking the comments out of the code takes the longest.
/// Blocks until it is done, at most for about [`MAX_TIME`].
pub(super) fn count(
    code: &[Arc<SourceFile>],
    searches: Vec<(&Proposal, Matcher)>,
) -> Vec<Result<Count, BadSearch>> {
    let start = Instant::now();
    let searches = searches.into_iter();
    let mut open: Vec<_> = searches
        .map(|(search, scope)| Open::new(search, scope))
        .collect();
    for (file, source) in code.iter().enumerate() {
        let mut wanted = open.iter().flatten();
        if !is_product(&source.path) || !wanted.any(|own| own.scope.matches(&source.path)) {
            continue;
        }
        let text = without_comments(&source.path, &source.content);
        let lines: Vec<&str> = text.lines().collect();
        let shown: Vec<&str> = source.content.lines().collect();
        for own in &mut open {
            if let Ok(search) = own
                && search.scope.matches(&source.path)
                && let Err(error) = search.look_at(file, &lines, &shown)
            {
                *own = Err(error);
            }
        }
        if start.elapsed() > MAX_TIME {
            let all = open.iter();
            return all.map(|_| Err(SearchError::TooSlow.into())).collect();
        }
    }
    let results = open.into_iter().map(|own| {
        let own = own?;
        let found_any = !own.count.following.is_empty();
        if found_any && own.is_circular {
            return Err(BadSearch::Circular);
        }
        Ok(own.count)
    });
    results.collect()
}

/// The words that a pattern looks for, whatever stands around them.
pub(super) fn names_in(pattern: &str) -> BTreeSet<String> {
    let pattern = CLASS.replace_all(pattern, " ").to_lowercase();
    let names = NAME.find_iter(&pattern);
    names.map(|name| name.as_str().to_owned()).collect()
}

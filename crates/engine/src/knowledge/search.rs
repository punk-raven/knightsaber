//! Runs the searches that a model proposes. The model never counts: every number and place that
//! anyone is shown was found here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::excerpt::{Excerpt, around};
use super::scope::Matcher;
use crate::related::{SourceFile, is_test};

const MAX_PATTERNS: usize = 6;
const MAX_PATTERN_CHARS: usize = 300;
const MAX_COMPILED_BYTES: usize = 1024 * 1024;
/// A longer line is minified or generated, and would only cost time.
pub(super) const MAX_LINE_CHARS: usize = 1_000;
/// A pattern that finds more than this says nothing about one rule.
const MAX_MATCHES: usize = 2_000;
const MAX_TIME: Duration = Duration::from_secs(5);

/// A line of code, counted from 1.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct Place {
    pub path: String,
    pub line: u32,
}

/// How many places keep to a rule. Only places that somebody looked at are counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub follow: u32,
    pub against: u32,
    /// Files the rule is about, whether or not anything was found in them.
    pub files: u32,
    /// Places that the searches found, and how many of them were looked at. Some turn out to have
    /// nothing to do with the rule.
    pub found: u32,
    pub looked_at: u32,
    /// Places it applies to, but where other code decides whether they keep to it.
    pub unclear: u32,
}

impl Tally {
    /// Places that keep to the rule or break it.
    #[must_use]
    pub fn places(self) -> u32 {
        self.follow + self.against
    }

    /// Whether the numbers describe only a part of what was found.
    #[must_use]
    pub fn is_sample(self) -> bool {
        self.looked_at < self.found
    }
}

/// Why a pattern has no result that could be relied on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum SearchError {
    #[error("not a valid pattern")]
    Invalid,
    #[error("matched far too much")]
    TooBroad,
    #[error("took too long")]
    TooSlow,
}

/// A matching line with what has to be seen to judge it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Spot {
    /// The position of the file.
    pub file: usize,
    /// Counted from 0.
    pub line: usize,
    pub excerpt: Excerpt,
}

#[derive(Debug, Default)]
pub(super) struct Found {
    /// Files the rule is about.
    pub files: u32,
    /// What each usable pattern found. Lines that are shown together count once.
    pub spots: Vec<Vec<Spot>>,
    /// Patterns without a result.
    pub failed: Vec<(String, SearchError)>,
}

impl Found {
    pub fn count(&self) -> usize {
        self.spots.iter().map(Vec::len).sum()
    }

    /// Chooses places to look at. Every pattern gets its turn, and within a pattern every file.
    pub fn sample(&self, code: &[Arc<SourceFile>], size: usize) -> Vec<&Spot> {
        let mut queues: Vec<_> = self
            .spots
            .iter()
            .map(|spots| spread(spots, code).into_iter())
            .collect();
        let mut sample = Vec::new();
        while sample.len() < size {
            let before = sample.len();
            for queue in &mut queues {
                if sample.len() < size {
                    sample.extend(queue.next());
                }
            }
            if sample.len() == before {
                break;
            }
        }
        sample.sort_by_key(|spot| (spot.file, spot.line));
        sample
    }
}

/// Orders places so that any first part of them covers as many files as it can. Tests, comments
/// and imports come last, because they seldom show whether a rule is kept.
fn spread<'a>(spots: &'a [Spot], code: &[Arc<SourceFile>]) -> Vec<&'a Spot> {
    let mut files: BTreeMap<usize, Vec<&Spot>> = BTreeMap::new();
    for spot in spots {
        files.entry(spot.file).or_default().push(spot);
    }
    let count = files.len();
    let mut ordered = Vec::new();
    for (index, (file, spots)) in files.into_iter().enumerate() {
        // Turns the order of the files, so that neighbors in one folder do not come together.
        let turn = (index * stride(count)) % count;
        for (round, spot) in spots.into_iter().enumerate() {
            let line = code[file].content.lines().nth(spot.line).unwrap_or("");
            let rank = is_test(&code[file].path) || is_comment(line) || is_import(line);
            ordered.push(((rank, round, turn), spot));
        }
    }
    ordered.sort_by_key(|(order, _)| *order);
    ordered.into_iter().map(|(_, spot)| spot).collect()
}

/// A step near a third of the way that reaches every file before it returns to one.
fn stride(count: usize) -> usize {
    let is_coprime = |step: &usize| {
        let (mut a, mut b) = (count, *step);
        while b > 0 {
            (a, b) = (b, a % b);
        }
        a == 1
    };
    (count / 3 + 1..=count).find(is_coprime).unwrap_or(1)
}

pub(super) fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    ["#", "//", "/*", "* ", "--", "\"\"\"", "<!--"]
        .iter()
        .any(|start| line.starts_with(start))
        // An attribute of Rust.
        && !line.starts_with("#[")
}

pub(super) fn is_import(line: &str) -> bool {
    let line = line.trim_start();
    let is_python = line.starts_with("from ") && line.contains(" import ");
    is_python
        || ["import ", "use ", "#include "]
            .iter()
            .any(|start| line.starts_with(start))
}

/// Blocks until it is done, at most for about [`MAX_TIME`].
pub(super) fn search(code: &[Arc<SourceFile>], scope: &Matcher, patterns: &[String]) -> Found {
    let mut found = Found::default();
    let mut searches: Vec<Search<'_>> = Vec::new();
    for pattern in patterns.iter().take(MAX_PATTERNS) {
        match compile(pattern) {
            Ok(regex) => searches.push(Search {
                pattern,
                regex,
                spots: Vec::new(),
                error: None,
            }),
            Err(error) => found.failed.push((pattern.clone(), error)),
        }
    }
    let start = Instant::now();
    loop {
        found.files = look_through(code, scope, &mut searches, start);
        let is_broad = |own: &Search<'_>| own.spots.len() > MAX_MATCHES;
        let Some(broad) = searches.iter().position(is_broad) else {
            break;
        };
        // It took places from the others, so they look again without it.
        let pattern = searches.remove(broad).pattern.to_owned();
        found.failed.push((pattern, SearchError::TooBroad));
        for search in &mut searches {
            search.spots.clear();
        }
    }
    for search in searches {
        match search.error {
            Some(error) => found.failed.push((search.pattern.to_owned(), error)),
            None => found.spots.push(search.spots),
        }
    }
    found
}

/// Gives each place to the first pattern that finds it, and returns the number of files. Ends early
/// when a pattern finds too much.
fn look_through(
    code: &[Arc<SourceFile>],
    scope: &Matcher,
    searches: &mut [Search<'_>],
    start: Instant,
) -> u32 {
    let mut files = 0;
    for (file, source) in code.iter().enumerate() {
        if !scope.matches(&source.path) {
            continue;
        }
        files += 1;
        let lines: Vec<&str> = source.content.lines().collect();
        // Shared by the patterns, so that no place is shown twice.
        let mut shown = vec![false; lines.len()];
        for (line, text) in lines.iter().enumerate() {
            if shown[line] || text.len() > MAX_LINE_CHARS {
                continue;
            }
            let mut all = searches.iter_mut();
            let Some(search) = all.find(|own| own.regex.is_match(text)) else {
                continue;
            };
            let excerpt = around(&lines, line);
            shown[excerpt.lines.clone()].fill(true);
            search.spots.push(Spot {
                file,
                line,
                excerpt,
            });
            if search.spots.len() > MAX_MATCHES {
                return files;
            }
        }
        if start.elapsed() > MAX_TIME {
            for search in searches {
                search.error = Some(SearchError::TooSlow);
            }
            break;
        }
    }
    files
}

struct Search<'a> {
    pattern: &'a str,
    regex: Regex,
    spots: Vec<Spot>,
    error: Option<SearchError>,
}

pub(super) fn compile(pattern: &str) -> Result<Regex, SearchError> {
    if pattern.trim().is_empty() || pattern.len() > MAX_PATTERN_CHARS {
        return Err(SearchError::Invalid);
    }
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(MAX_COMPILED_BYTES)
        .dfa_size_limit(MAX_COMPILED_BYTES)
        .build()
        .map_err(|_| SearchError::Invalid)?;
    if regex.is_match("") {
        return Err(SearchError::TooBroad);
    }
    Ok(regex)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use proptest::prelude::*;

    use super::super::scope::Scope;
    use super::*;
    use crate::fixtures::source;

    fn code(files: &[(&str, &str)]) -> Vec<Arc<SourceFile>> {
        files
            .iter()
            .map(|(path, content)| Arc::new(source(path, content)))
            .collect()
    }

    fn run(code: &[Arc<SourceFile>], patterns: &[&str]) -> Found {
        let scope = Scope {
            globs: vec!["src/**".into()],
            ..Scope::default()
        };
        let patterns: Vec<String> = patterns.iter().map(|own| (*own).to_owned()).collect();
        search(code, &scope.matcher().unwrap(), &patterns)
    }

    #[test]
    fn places_are_found_only_where_the_rule_applies() {
        let code = code(&[
            ("src/a.py", "service.get()\n"),
            ("src/b.py", "DB.get()\n"),
            ("lib/c.py", "db.get()\n"),
        ]);
        let found = run(&code, &[r"service\.", r"\bdb\.get"]);
        assert_eq!((found.files, found.count()), (2, 2));
        assert_eq!((found.spots[0][0].file, found.spots[1][0].file), (0, 1));
        assert_eq!(run(&code, &[]).files, 2);
    }

    #[test]
    fn a_useless_pattern_is_dropped_and_the_others_still_count() {
        let huge = "x".repeat(MAX_PATTERN_CHARS + 1);
        let code = code(&[("src/a.py", "service.get()\n")]);
        for (pattern, error) in [
            ("a(", SearchError::Invalid),
            ("(?=a)", SearchError::Invalid),
            (r"(\w{1000}){1000}", SearchError::Invalid),
            (&huge, SearchError::Invalid),
            ("", SearchError::Invalid),
            (".*", SearchError::TooBroad),
            ("a?", SearchError::TooBroad),
        ] {
            let found = run(&code, &[pattern, "service"]);
            assert_eq!(found.failed, [(pattern.to_owned(), error)]);
            assert_eq!(found.count(), 1, "{pattern}");
        }
    }

    #[test]
    fn what_matches_everywhere_or_in_endless_lines_is_not_used() {
        let block = format!("x\n{}", "  y\n".repeat(45));
        let many = code(&[("src/a", &block.repeat(MAX_MATCHES + 1))]);
        let found = run(&many, &["x"]);
        assert_eq!(found.failed, [("x".to_owned(), SearchError::TooBroad)]);
        let wide = code(&[("src/a", &"x".repeat(MAX_LINE_CHARS + 1))]);
        assert_eq!(run(&wide, &["x"]).count(), 0);
    }

    #[test]
    fn a_sample_covers_every_pattern_and_leaves_tests_for_last() {
        let paths: Vec<String> = (0..20).map(|number| format!("src/m{number}.py")).collect();
        let mut files: Vec<(&str, &str)> = paths.iter().map(|path| (&**path, "good()\n")).collect();
        files.push(("src/old.py", "bad()\n"));
        files.push(("src/tests/test_a.py", "good()\n"));
        files.push(("src/a.py", "from tools import good\n"));
        let code = code(&files);
        let found = run(&code, &["good", "bad"]);
        assert_eq!(found.count(), 23);
        let sample = found.sample(&code, 8);
        let shown: HashSet<&str> = sample.iter().map(|own| &*code[own.file].path).collect();
        assert_eq!((sample.len(), shown.len()), (8, 8));
        assert!(shown.contains("src/old.py") && !shown.contains("src/tests/test_a.py"));
        assert!(!shown.contains("src/a.py"), "an import shows nothing");
        assert_eq!(found.sample(&code, 99).len(), 23);
    }

    proptest! {
        #[test]
        fn a_sample_repeats_nothing_and_shows_every_match(
            files in prop::collection::vec(prop::collection::vec("[abc ]{0,3}", 0..90), 1..8),
            size in 0_usize..30,
        ) {
            let files: Vec<(String, String)> = files
                .iter()
                .enumerate()
                .map(|(number, lines)| (format!("src/{number}"), lines.join("\n")))
                .collect();
            let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
            let code = code(&files);
            let found = run(&code, &["a", "b"]);
            let sample = found.sample(&code, size);
            prop_assert_eq!(sample.len(), size.min(found.count()));
            let places: HashSet<_> = sample.iter().map(|own| (own.file, own.line)).collect();
            prop_assert_eq!(places.len(), sample.len());
            for (number, file) in code.iter().enumerate() {
                for (line, text) in file.content.lines().enumerate() {
                    let is_shown = found.spots.iter().flatten().any(|own| {
                        own.file == number && own.excerpt.lines.contains(&line)
                    });
                    prop_assert!(is_shown || !text.contains(['a', 'b']));
                }
            }
        }
    }
}

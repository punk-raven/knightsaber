//! Knows the names that the code uses, so that a model can search for names that exist.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::redact::{Syntax, show_lines};
use crate::related::SourceFile;

const MAX_NAMES: usize = 100_000;
const MIN_WORD_CHARS: usize = 4;
const MAX_WORDS: usize = 14;
const NAMES_PER_WORD: usize = 5;
const MAX_LINE_CHARS: usize = 1_000;

static NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z_][A-Za-z0-9_]{2,59}").expect("the pattern for names is valid")
});

/// Words of nearly every rule, which lead to no name.
const COMMON: [&str; 48] = [
    "about", "after", "again", "also", "always", "before", "code", "does", "each", "every", "file",
    "files", "from", "have", "instead", "into", "keep", "kept", "made", "make", "must", "name",
    "named", "never", "none", "only", "other", "place", "rather", "rule", "same", "should", "such",
    "than", "that", "their", "them", "then", "they", "this", "through", "unless", "used", "uses",
    "when", "where", "with", "without",
];

#[derive(Debug, Clone)]
struct Name {
    text: String,
    lower: String,
    count: u32,
    /// Where it stands first: the position of the file and the line.
    first: (usize, usize),
}

#[derive(Debug, Default)]
pub(super) struct Names(Vec<Name>);

impl Names {
    pub fn new(code: &[Arc<SourceFile>]) -> Self {
        let mut found: HashMap<&str, (u32, (usize, usize))> = HashMap::new();
        for (file, source) in code.iter().enumerate() {
            for (line, text) in source.content.lines().enumerate() {
                if text.len() > MAX_LINE_CHARS {
                    continue;
                }
                for name in NAME.find_iter(text) {
                    found.entry(name.as_str()).or_insert((0, (file, line))).0 += 1;
                }
            }
        }
        let mut names: Vec<Name> = found
            .into_iter()
            .map(|(text, (count, first))| Name {
                text: text.to_owned(),
                lower: text.to_ascii_lowercase(),
                count,
                first,
            })
            .collect();
        names.sort_unstable_by(|a, b| (b.count, &a.text).cmp(&(a.count, &b.text)));
        names.truncate(MAX_NAMES);
        Self(names)
    }

    /// Finds names that contain a word of the rule, the most frequent first.
    pub fn like(&self, rule: &str, code: &[Arc<SourceFile>]) -> Vec<&str> {
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for word in words(rule) {
            let matching = self.0.iter().filter(|name| name.lower.contains(&word));
            let shown = matching
                .filter(|name| seen.insert(name.text.as_str()) && is_public(name, code))
                .take(NAMES_PER_WORD);
            names.extend(shown.map(|name| name.text.as_str()));
        }
        names
    }
}

/// Whether the name is still there once the secrets of its line are hidden.
fn is_public(name: &Name, code: &[Arc<SourceFile>]) -> bool {
    let (file, line) = name.first;
    let file = &code[file];
    let line = file.content.lines().nth(line);
    show_lines(line, Syntax::of(&file.path))
        .iter()
        .any(|line| line.contains(&name.text))
}

/// The words that can be part of a name, without their usual endings.
pub(super) fn words(rule: &str) -> Vec<String> {
    let mut words = Vec::new();
    for word in rule.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        let word = word.to_ascii_lowercase();
        if word.len() < MIN_WORD_CHARS || COMMON.contains(&word.as_str()) {
            continue;
        }
        let stem = ["ing", "ed", "es", "s"]
            .iter()
            .find_map(|ending| word.strip_suffix(ending))
            .filter(|stem| stem.len() >= MIN_WORD_CHARS)
            .map(str::to_owned);
        let word = stem.unwrap_or(word);
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words.truncate(MAX_WORDS);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_leads_to_the_names_that_the_code_has() {
        let file = |path: &str, content: &str| {
            Arc::new(SourceFile {
                path: path.into(),
                content: content.into(),
            })
        };
        let code = [
            file(
                "a.py",
                "def require_session():\nSessionStore(require_session)\n",
            ),
            file("b.py", "password = \"sessionhunter\"\nunrelated()\n"),
        ];
        let names = Names::new(&code);
        assert_eq!(
            names.like("Every route requires signed-in sessions.", &code),
            ["require_session", "SessionStore"]
        );
        assert!(names.like("It must be so.", &code).is_empty());
    }
}

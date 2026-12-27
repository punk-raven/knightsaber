//! Finds the definitions and callers of the code under review elsewhere in the repository.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::{Arc, LazyLock};

use knightsaber_core::diff::{FileDiff, LineKind};
use knightsaber_core::finding::Finding;
use regex::Regex;

use crate::code_map::Family;
use crate::redact::{Syntax, show_line, show_lines};

/// Names defined more often than this say little about which definition is meant.
const MAX_DEFINITIONS: usize = 3;
const MAX_CALLERS: usize = 3;
const MAX_DEFINITION_LINES: usize = 40;
const MAX_NAMED_FILES: usize = 2;
const MAX_NAMED_LINES: usize = 150;
/// Lines shown before and after a call.
const CALL_MARGIN: usize = 6;

static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^(?:
            \s*(?:async\s+)?def\s+(\w+)
            | (?:export\s+)?(?:default\s+)?(?:abstract\s+)?(?:async\s+)?
              (?:function\*?|class|interface|type|enum|const)\s+([\w$]+)
            | ([A-Z][A-Z0-9_]{2,})\s*(?::[^=]+)?=
        )",
    )
    .expect("the definition pattern is valid")
});
/// Names that are called, or that no English word looks like, so prose does not match.
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([A-Za-z_$][\w$]{2,})\(|\b(\w+_\w+|[A-Za-z][a-z0-9]+[A-Z]\w*)\b")
        .expect("the name pattern is valid")
});

/// One file of the version under review.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: String,
    pub content: String,
}

/// Python and TypeScript files of the version under review. Empty when they are not available.
#[derive(Debug, Clone, Default)]
pub struct Codebase {
    files: Vec<Arc<SourceFile>>,
    /// Files that only a comparison of rules with the code reads.
    others: Vec<Arc<SourceFile>>,
    definitions: HashMap<String, Vec<Place>>,
}

/// A line of a file, both counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    file: usize,
    line: usize,
}

impl Codebase {
    /// The files in which the users of changed code are looked up. More than [`Codebase::reads`].
    #[must_use]
    pub fn reads_callers(path: &str) -> bool {
        Family::of(path).is_some()
    }

    /// The files this can read, so a host can leave out the rest.
    #[must_use]
    pub fn reads(path: &str) -> bool {
        [".py", ".ts", ".tsx"]
            .iter()
            .any(|ending| path.ends_with(ending))
    }

    /// Also takes the files that [`Repository::reads`](crate::knowledge::Repository::reads)
    /// accepts, which are needed when [`DocChecks::needs_whole_repository`](crate::DocChecks) says so.
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = SourceFile>) -> Self {
        let (mut files, others): (Vec<_>, Vec<_>) = files
            .into_iter()
            .map(Arc::new)
            .partition(|file| Self::reads(&file.path));
        // Callers in tests say the least about how code is used, so they come last.
        files.sort_by_cached_key(|file| (is_test(&file.path), file.path.clone()));
        let mut definitions: HashMap<String, Vec<Place>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            for (line, text) in file.content.lines().enumerate() {
                if let Some(name) = defined_name(text) {
                    definitions
                        .entry(name.to_owned())
                        .or_default()
                        .push(Place { file: index, line });
                }
            }
        }
        Self {
            files,
            others,
            definitions,
        }
    }

    /// How many bytes of code it holds.
    #[must_use]
    pub fn size(&self) -> usize {
        self.all().map(|file| file.content.len()).sum()
    }

    /// What a host with room for `max_bytes` would have read: all of it, or only the files that
    /// `has_use` accepts, or nothing when those are too much as well.
    #[must_use]
    pub fn within(self, max_bytes: usize, has_use: impl Fn(&str, &str) -> bool) -> Self {
        if self.size() <= max_bytes {
            return self;
        }
        let files = self.all().filter(|file| has_use(&file.path, &file.content));
        let kept = Self::new(files.map(|file| SourceFile::clone(file)));
        if kept.size() <= max_bytes {
            kept
        } else {
            Self::default()
        }
    }

    /// Every file it was given.
    pub(crate) fn all(&self) -> impl Iterator<Item = &Arc<SourceFile>> {
        self.files.iter().chain(&self.others)
    }

    /// Shows the definitions of what the findings mention and the callers of the code they are in,
    /// except for what `shown` already contains.
    pub(crate) fn around(&self, findings: &[Finding], shown: &str, max_chars: usize) -> String {
        let mut excerpts = Excerpts::new(self, shown, max_chars);
        for finding in findings {
            let text = format!(
                "{} {} {}",
                finding.evidence, finding.title, finding.explanation
            );
            for name in names(&text) {
                excerpts.add_definitions(name, &finding.path);
            }
            if let Some(name) = self.enclosing(finding) {
                excerpts.add_callers(name, &finding.path);
            }
        }
        excerpts.text
    }

    /// Shows the definitions of what the added lines use, except for what `shown` already contains.
    pub(crate) fn used_by<'a>(
        &self,
        files: impl IntoIterator<Item = &'a FileDiff>,
        shown: &str,
        max_chars: usize,
    ) -> String {
        let mut excerpts = Excerpts::new(self, shown, max_chars);
        for file in files {
            let added = file
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .filter(|line| line.kind == LineKind::Added);
            for name in added.flat_map(|line| names(&line.text)) {
                excerpts.add_definitions(name, &file.path);
            }
        }
        excerpts.text
    }

    /// Shows the beginning of the files that a text names, such as `app.py`, except for `without`.
    pub(crate) fn named_in(&self, text: &str, without: &str, max_chars: usize) -> String {
        let mut excerpts = Excerpts::new(self, "", max_chars);
        let words = text.split(|c: char| !(c.is_alphanumeric() || "._-/$[]".contains(c)));
        let words: HashSet<&str> = words
            .map(|word| word.trim_matches(['.', '/']))
            .filter(|word| {
                word.rsplit_once('.')
                    .is_some_and(|(name, _)| !name.is_empty())
            })
            .collect();
        let is_named = |path: &str| {
            words.iter().any(|word| {
                let rest = path.strip_suffix(word);
                rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            })
        };
        let named = self.files.iter().enumerate();
        let named = named.filter(|(_, file)| file.path != without && is_named(&file.path));
        for (index, file) in named.take(MAX_NAMED_FILES) {
            let lines: Vec<&str> = file.content.lines().collect();
            let end = lines.len().min(MAX_NAMED_LINES);
            excerpts.push(
                Place {
                    file: index,
                    line: 0,
                },
                &lines,
                end,
            );
        }
        excerpts.text
    }

    /// Whether a test, new or old, names the code the finding is in, or is named after its file or
    /// folder. A test that goes through the API or the browser never names the code.
    pub(crate) fn is_tested(&self, finding: &Finding) -> bool {
        let name = self.enclosing(finding);
        let topics: Vec<String> = finding.path.rsplit('/').take(2).filter_map(topic).collect();
        self.files
            .iter()
            .filter(|file| is_test(&file.path))
            .any(|file| {
                let mut words = file
                    .content
                    .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$');
                let own = file
                    .path
                    .rsplit('/')
                    .next()
                    .and_then(topic)
                    .unwrap_or_default();
                topics.iter().any(|topic| own.contains(topic.as_str()))
                    || name.is_some_and(|name| words.any(|word| word == name))
            })
    }

    fn enclosing(&self, finding: &Finding) -> Option<&str> {
        let file = self.files.iter().find(|file| file.path == finding.path)?;
        let lines: Vec<&str> = file
            .content
            .lines()
            .take(usize::try_from(finding.start_line).ok()?)
            .collect();
        let mut indent = lines.last().map(|line| indent_of(line))?;
        // A one-line constant can stand above the finding without containing it.
        lines.iter().rev().find_map(|line| {
            let opens = !line.trim().is_empty() && indent_of(line) <= indent;
            if !opens {
                return None;
            }
            indent = indent_of(line);
            defined_name(line).filter(|_| line.trim_end().ends_with([':', '{', '(']))
        })
    }
}

/// Collects excerpts until there is no room for another.
struct Excerpts<'a> {
    codebase: &'a Codebase,
    shown: &'a str,
    max_chars: usize,
    names: HashSet<String>,
    text: String,
}

impl<'a> Excerpts<'a> {
    fn new(codebase: &'a Codebase, shown: &'a str, max_chars: usize) -> Self {
        Self {
            codebase,
            shown,
            max_chars,
            names: HashSet::new(),
            text: String::new(),
        }
    }

    fn add_definitions(&mut self, name: &str, user: &str) {
        let Some(places) = self.codebase.definitions.get(name) else {
            return;
        };
        if places.len() > MAX_DEFINITIONS || !self.names.insert(name.to_owned()) {
            return;
        }
        for place in places {
            let file = &self.codebase.files[place.file];
            if is_test(&file.path) || is_python(&file.path) != is_python(user) {
                continue;
            }
            let lines: Vec<&str> = file.content.lines().collect();
            if !self.shown.contains(lines[place.line]) {
                self.push(*place, &lines, definition_end(&lines, place.line));
            }
        }
    }

    fn add_callers(&mut self, name: &str, definer: &str) {
        if !self.names.insert(format!("{name}()")) {
            return;
        }
        let Ok(call) = Regex::new(&format!(r"(?:^|[^\w$]){}\b", regex::escape(name))) else {
            return;
        };
        let codebase = self.codebase;
        let calls = codebase
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| {
                if is_python(&file.path) != is_python(definer) || !file.content.contains(name) {
                    return None;
                }
                let line = file.content.lines().position(|text| {
                    call.is_match(text)
                        && defined_name(text) != Some(name)
                        && !text.contains("import ")
                        && text.trim_end_matches(',').trim() != name
                        && !self.shown.contains(text)
                })?;
                Some(Place { file: index, line })
            });
        let calls: Vec<Place> = calls.take(MAX_CALLERS).collect();
        for place in calls {
            let lines: Vec<&str> = codebase.files[place.file].content.lines().collect();
            let end = (place.line + CALL_MARGIN + 1).min(lines.len());
            let start = Place {
                line: place.line.saturating_sub(CALL_MARGIN),
                ..place
            };
            self.push(start, &lines, end);
        }
    }

    fn push(&mut self, start: Place, lines: &[&str], end: usize) {
        let path = &self.codebase.files[start.file].path;
        let mut excerpt = format!("=== {} (elsewhere) ===\n", show_line(path));
        let shown = show_lines(lines[start.line..end].iter().copied(), Syntax::of(path));
        for (number, line) in (start.line + 1..).zip(shown) {
            let _ = writeln!(excerpt, " {number:>6} | {line}");
        }
        if self.text.len() + excerpt.len() <= self.max_chars {
            self.text.push_str(&excerpt);
        }
    }
}

fn is_python(path: &str) -> bool {
    path.ends_with(".py")
}

/// Whether the path looks like that of a test.
#[must_use]
pub fn is_test(path: &str) -> bool {
    path.split('/').any(|part| {
        matches!(part, "test" | "tests" | "spec" | "e2e" | "__tests__")
            || part.starts_with("test_")
            || part.contains("_test.")
            || part.contains(".test.")
            || part.contains(".spec.")
    })
}

/// The words of a file or folder name. A single word, such as "core", says too little.
fn topic(name: &str) -> Option<String> {
    let stem = name.split('.').next()?;
    let words: Vec<_> = stem
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .collect();
    (words.len() > 1).then(|| format!(" {} ", words.join(" ").to_lowercase()))
}

fn names(text: &str) -> impl Iterator<Item = &str> {
    NAME.captures_iter(text)
        .filter_map(|found| found.iter().skip(1).flatten().next())
        .map(|name| name.as_str())
}

fn defined_name(line: &str) -> Option<&str> {
    let found = DEFINITION.captures(line)?;
    found.iter().skip(1).flatten().next().map(|m| m.as_str())
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The line after a definition, which ends where the indentation returns to where it began.
fn definition_end(lines: &[&str], start: usize) -> usize {
    let indent = indent_of(lines[start]);
    let limit = lines.len().min(start + MAX_DEFINITION_LINES);
    let next = lines[start + 1..limit].iter().position(|line| {
        let text = line.trim_start();
        !text.is_empty() && indent_of(line) <= indent && !text.starts_with([')', ']', '}'])
    });
    let end = next.map_or(limit, |offset| start + 1 + offset);
    let blank = lines[start..end]
        .iter()
        .rev()
        .take_while(|line| line.trim().is_empty())
        .count();
    end - blank
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::diff::parse;
    use knightsaber_core::finding::{Category, Severity};

    fn codebase() -> Codebase {
        let file = |path: &str, content: &str| SourceFile {
            path: path.into(),
            content: content.into(),
        };
        Codebase::new([
            file(
                "tests/test_shop.py",
                "from shop import total\n\ndef test_total():\n    assert total(1, 2) == 3\n",
            ),
            file(
                "shop.py",
                "from tax import (\n    add_tax,\n)\n\ndef total(\n    price,\n):\n    if price:\n        return add_tax(price)\n    return 0\n",
            ),
            file(
                "tax.py",
                "RATE = 2\n\ndef add_tax(price):\n    return price * RATE\n\n\ndef other():\n    pass\n",
            ),
            file(
                "web/cart.tsx",
                "export function Cart() {\n  return total(1);\n}\n",
            ),
            file("bill.py", "def bill():\n    return total(1)\n"),
        ])
    }

    fn finding(line: u32, evidence: &str) -> Finding {
        Finding {
            path: "shop.py".into(),
            start_line: line,
            end_line: line,
            severity: Severity::MustFix,
            category: Category::FunctionalCorrectness,
            title: String::new(),
            explanation: String::new(),
            example: String::new(),
            evidence: evidence.into(),
            replacement: None,
            rule: None,
        }
    }

    #[test]
    fn code_is_tested_when_a_test_names_what_encloses_it() {
        assert!(codebase().is_tested(&finding(9, "return add_tax(price)")));
        let other = Finding {
            path: "tax.py".into(),
            ..finding(4, "return price * RATE")
        };
        assert!(!codebase().is_tested(&other));
        assert!(!Codebase::default().is_tested(&other));
    }

    #[test]
    fn code_is_tested_when_a_test_is_named_after_its_file_or_folder() {
        let codebase = Codebase::new([SourceFile {
            path: "e2e/test_gift_cards_refund.py".into(),
            content: "api.post('/refunds')\n".into(),
        }]);
        for (path, tested) in [
            ("shop/gift_cards/rules.py", true),
            ("web/gift-cards.tsx", true),
            ("shop/refund.py", false),
            ("shop/gift_card.py", false),
        ] {
            let finding = Finding {
                path: path.into(),
                ..finding(1, "x")
            };
            assert_eq!(codebase.is_tested(&finding), tested, "{path}");
        }
    }

    #[test]
    fn shows_definitions_and_callers_with_tests_last() {
        let shown = "        return add_tax(price)";
        let text = codebase().around(&[finding(9, "return add_tax(price)")], shown, 10_000);
        let place = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{text}"));
        assert!(place("def add_tax(price)") < place("return total(1)"));
        assert!(place("return total(1)") < place("assert total(1, 2)"));
        assert!(text.contains("=== tax.py (elsewhere) ===\n      3 | def add_tax"));
        assert!(!text.contains("def other"));
        assert!(!text.contains("cart.tsx"));
    }

    #[test]
    fn leaves_out_what_is_shown_and_what_does_not_fit() {
        let change = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-old_name()\n+x = add_tax(1)\n";
        let files = parse(change).unwrap();
        let used = |shown: &str, max_chars| codebase().used_by(&files, shown, max_chars);
        assert!(used("", 10_000).contains("def add_tax"));
        assert_eq!(used("def add_tax(price):", 10_000), "");
        assert_eq!(used("", 10), "");
        assert_eq!(Codebase::default().used_by(&files, "", 10_000), "");
    }

    #[test]
    fn a_definition_ends_with_its_body() {
        let lines = ["def f(", "    a,", ") -> int:", "    return a", "", "x = 1"];
        assert_eq!(definition_end(&lines, 0), 4);
        let lines = ["export function f() {", "  g();", "}", "h();"];
        assert_eq!(definition_end(&lines, 0), 3);
    }
}

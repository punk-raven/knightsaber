//! Finds the definitions and callers of the code under review elsewhere in the repository.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};

use knightsaber_core::diff::{FileDiff, LineKind};
use knightsaber_core::finding::Finding;
use regex::Regex;

use crate::code_map::{Family, Typed, is_manifest, is_own};
use crate::knowledge::{blocking, indent_of};
use crate::redact::{Syntax, show_line, show_lines};

/// Names defined more often than this say little about which definition is meant.
const MAX_DEFINITIONS: usize = 3;
const MAX_CALLERS: usize = 3;
const MAX_DEFINITION_LINES: usize = 40;
const MAX_NAMED_FILES: usize = 2;
const MAX_NAMED_LINES: usize = 150;
/// Lines shown before and after a call.
const CALL_MARGIN: usize = 6;
/// Limits for reading Go, Rust and Java for one question. They keep a review from waiting, and most
/// questions need a few files.
const MAX_TYPED_BYTES: usize = 4 << 20;
const MAX_TYPED_TIME: Duration = Duration::from_secs(1);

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

/// The code of the version under review. Empty when it is not available.
#[derive(Debug, Clone, Default)]
pub struct Codebase {
    files: Vec<Arc<SourceFile>>,
    /// Files that only a comparison of rules with the code reads.
    others: Vec<Arc<SourceFile>>,
    /// Only of Python and TypeScript. In Go, Rust and Java the imports and types say what a name
    /// means, so its definition is looked up from the code that uses it.
    definitions: Arc<HashMap<String, Vec<Place>>>,
    /// Files are missing that a host had no room for.
    is_part: bool,
    /// Files were not read that can use scripts.
    misses_scripts: bool,
    /// Gone when nobody waits any more for what this copy looks up.
    asker: Option<Weak<()>>,
}

/// A line of a file, both counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    file: usize,
    line: usize,
}

impl Codebase {
    /// Says which files a review of the `changed` paths reads, so that a host can leave out the rest.
    /// Go, Rust and Java only count when the change has files of them, so that they take no room
    /// from others. Looking for `callers` needs more files.
    pub fn reader(
        changed: &[&str],
        callers: bool,
    ) -> impl Fn(&str) -> bool + Clone + Send + 'static + use<> {
        let typed = changed.iter().filter_map(|path| typed_family(path));
        let typed: HashSet<Family> = typed.collect();
        move |path| {
            if is_manifest(path) {
                let family = if path.ends_with("go.mod") {
                    Family::Go
                } else {
                    Family::Rust
                };
                return typed.contains(&family) && is_own(path);
            }
            match typed_family(path) {
                Some(family) => typed.contains(&family) && is_own(path),
                None => is_indexed(path) || (callers && Family::of(path).is_some()),
            }
        }
    }

    /// Whether files like this one are only read for a change that has one.
    #[must_use]
    pub fn reads_only_for_change(path: &str) -> bool {
        is_typed(path)
    }

    /// Also takes the files that [`Repository::reads`](crate::knowledge::Repository::reads)
    /// accepts, which are needed when [`DocChecks::needs_whole_repository`](crate::DocChecks) says so.
    #[must_use]
    pub fn new(files: impl IntoIterator<Item = SourceFile>) -> Self {
        let (mut files, others): (Vec<_>, Vec<_>) =
            files.into_iter().map(Arc::new).partition(|file| {
                is_indexed(&file.path) || (is_typed(&file.path) && is_own(&file.path))
            });
        // Callers in tests say the least about how code is used, so they come last.
        files.sort_by_cached_key(|file| (is_test(&file.path), file.path.clone()));
        let mut definitions: HashMap<String, Vec<Place>> = HashMap::new();
        let indexed = files.iter().enumerate();
        for (index, file) in indexed.filter(|(_, file)| is_indexed(&file.path)) {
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
            definitions: Arc::new(definitions),
            is_part: false,
            misses_scripts: false,
            asker: None,
        }
    }

    /// Says that files are missing, so that nothing is concluded from what is not there.
    #[must_use]
    pub fn as_part(self) -> Self {
        Self {
            is_part: true,
            ..self
        }
    }

    pub(crate) fn is_part(&self) -> bool {
        self.is_part
    }

    /// Whether a file can use what scripts define. When a host leaves one out, it has to say so with
    /// [`Codebase::missing_scripts`].
    #[must_use]
    pub fn can_use_scripts(path: &str) -> bool {
        const COMPONENTS: [&str; 5] = [".svelte", ".vue", ".astro", ".mdx", ".html"];
        let name = path.rsplit('/').next().unwrap_or(path);
        // The settings of tools are in nearly every repository, and use nothing of the product.
        let is_setting = name.starts_with('.') || name.contains(".config.");
        let is_script = Family::of(path) == Some(Family::Script);
        (is_script || COMPONENTS.iter().any(|ending| name.ends_with(ending)))
            && !is_setting
            && is_own(path)
    }

    #[must_use]
    pub fn missing_scripts(self) -> Self {
        Self {
            misses_scripts: true,
            ..self
        }
    }

    pub(crate) fn misses_scripts(&self) -> bool {
        self.misses_scripts
    }

    /// The files with code.
    pub(crate) fn code(&self) -> &[Arc<SourceFile>] {
        &self.files
    }

    /// Looks something up without holding up the threads that serve requests. A thread cannot be
    /// stopped from outside, so the work asks by itself whether the review still waits for it.
    pub(crate) async fn aside<T: Send + 'static>(
        &self,
        look: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> T {
        let asker = Arc::new(());
        let own = Self {
            asker: Some(Arc::downgrade(&asker)),
            ..self.clone()
        };
        let found = blocking(move || look(&own)).await;
        drop(asker);
        found
    }

    pub(crate) fn is_wanted(&self) -> bool {
        let asker = self.asker.as_ref();
        asker.is_none_or(|asker| asker.strong_count() > 0)
    }

    /// Like [`Codebase::around`], but does not hold up other work.
    pub(crate) async fn look_around(
        &self,
        findings: &[Finding],
        shown: &str,
        max_chars: usize,
    ) -> String {
        let (findings, shown) = (findings.to_vec(), shown.to_owned());
        self.aside(move |own| own.around(&findings, &shown, max_chars))
            .await
    }

    /// Like [`Codebase::used_by`], but does not hold up other work.
    pub(crate) async fn look_used_by(
        &self,
        files: impl IntoIterator<Item = &FileDiff>,
        shown: &str,
        max_chars: usize,
    ) -> String {
        let files: Vec<FileDiff> = files.into_iter().cloned().collect();
        let shown = shown.to_owned();
        self.aside(move |own| own.used_by(&files, &shown, max_chars))
            .await
    }

    /// Like [`Codebase::named_in`], but does not hold up other work.
    pub(crate) async fn look_named_in(
        &self,
        text: &str,
        without: &str,
        max_chars: usize,
    ) -> String {
        let (text, without) = (text.to_owned(), without.to_owned());
        self.aside(move |own| own.named_in(&text, &without, max_chars))
            .await
    }

    /// Like [`Codebase::is_tested`], but does not hold up other work.
    pub(crate) async fn look_is_tested(&self, finding: &Finding) -> bool {
        let finding = finding.clone();
        self.aside(move |own| own.is_tested(&finding)).await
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
            kept.as_part()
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
        let typed = self.typed(findings.iter().map(|finding| finding.path.as_str()));
        for finding in findings.iter().take_while(|_| self.is_wanted()) {
            if let Some(typed) = typed.as_ref().filter(|_| is_typed(&finding.path)) {
                excerpts.add_typed(typed, finding);
                continue;
            }
            let text = format!(
                "{} {} {}",
                finding.evidence, finding.title, finding.explanation
            );
            for name in names(&text).take_while(|_| self.is_wanted()) {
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
        let files: Vec<&FileDiff> = files.into_iter().collect();
        let typed = self.typed(files.iter().map(|file| file.path.as_str()));
        for file in files.into_iter().take_while(|_| self.is_wanted()) {
            let added = file.lines().filter(|line| line.kind == LineKind::Added);
            if let Some(typed) = typed.as_ref().filter(|_| is_typed(&file.path)) {
                let lines = added.filter_map(|line| line.new_line);
                let lines: HashSet<usize> = lines.map(|line| line as usize).collect();
                let is_added = |line: usize| lines.contains(&(line + 1));
                excerpts.add_places(typed.definitions_on(&file.path, is_added));
                continue;
            }
            let named = added.flat_map(|line| names(&line.text));
            for name in named.take_while(|_| self.is_wanted()) {
                excerpts.add_definitions(name, &file.path);
            }
        }
        excerpts.text
    }

    /// Reads Go, Rust and Java, when one of the paths is of them.
    fn typed<'p>(&self, paths: impl IntoIterator<Item = &'p str>) -> Option<Typed<'_>> {
        paths.into_iter().find(|path| is_typed(path))?;
        let files: Vec<&SourceFile> = self.files.iter().map(|file| &**file).collect();
        let count = files.len();
        let others = self.others.iter().map(|file| &**file);
        let deadline = Instant::now() + MAX_TYPED_TIME;
        Some(Typed::new(files, count, others, MAX_TYPED_BYTES, deadline))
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
    /// Go, Rust and Java do not count here, because this drops the finding that a test is missing.
    pub(crate) fn is_tested(&self, finding: &Finding) -> bool {
        let name = self.enclosing(finding);
        let topics: Vec<String> = finding.path.rsplit('/').take(2).filter_map(topic).collect();
        self.files
            .iter()
            .take_while(|_| self.is_wanted())
            .filter(|file| is_test(&file.path) && is_indexed(&file.path))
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
        let mut files = self.files.iter().filter(|file| is_indexed(&file.path));
        let file = files.find(|file| file.path == finding.path)?;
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
            .take_while(|_| codebase.is_wanted())
            .filter_map(|(index, file)| {
                if !is_indexed(&file.path)
                    || is_python(&file.path) != is_python(definer)
                    || !file.content.contains(name)
                {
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
        for place in calls.take(MAX_CALLERS).collect::<Vec<_>>() {
            self.push_call(place);
        }
    }

    fn push_call(&mut self, place: Place) {
        let codebase = self.codebase;
        let lines: Vec<&str> = codebase.files[place.file].content.lines().collect();
        let end = (place.line + CALL_MARGIN + 1).min(lines.len());
        let start = Place {
            line: place.line.saturating_sub(CALL_MARGIN),
            ..place
        };
        self.push(start, &lines, end);
    }

    /// Does for Go, Rust and Java what `add_definitions` and `add_callers` do for the others.
    fn add_typed(&mut self, typed: &Typed<'_>, finding: &Finding) {
        let (start, end) = (finding.start_line as usize, finding.end_line as usize);
        let prose = format!("{} {}", finding.title, finding.explanation);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut named: HashSet<&str> = names(&prose).collect();
        named.extend(finding.evidence.split(|c: char| !is_word(c)));
        let is_here = |line: usize| (start..=end).contains(&(line + 1));
        self.add_places(typed.definitions_of(&finding.path, &named, is_here));
        let callers = typed.callers_of(&finding.path, start.saturating_sub(1));
        let mut seen = HashSet::new();
        for (file, line) in callers {
            if seen.len() == MAX_CALLERS {
                break;
            }
            let text = self.codebase.files[file].content.lines().nth(line);
            let is_new = text.is_some_and(|text| !self.shown.contains(text));
            if is_new && seen.insert(file) {
                self.push_call(Place { file, line });
            }
        }
    }

    fn add_places(&mut self, places: Vec<(usize, Range<usize>)>) {
        for (file, range) in places {
            let (path, line) = (&self.codebase.files[file].path, range.start);
            let lines: Vec<&str> = self.codebase.files[file].content.lines().collect();
            let is_shown = lines.get(line).is_none_or(|text| self.shown.contains(text));
            if !is_shown && self.names.insert(format!("{path}:{line}")) {
                let end = range.end.min(line + MAX_DEFINITION_LINES).min(lines.len());
                self.push(Place { file, line }, &lines, end);
            }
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

/// Whether definitions of this file are found by their name alone.
pub(crate) fn is_indexed(path: &str) -> bool {
    [".py", ".ts", ".tsx"]
        .iter()
        .any(|ending| path.ends_with(ending))
}

fn typed_family(path: &str) -> Option<Family> {
    Family::of(path).filter(|family| family.is_typed())
}

fn is_typed(path: &str) -> bool {
    typed_family(path).is_some()
}

fn is_python(path: &str) -> bool {
    path.ends_with(".py")
}

/// Whether the path looks like that of a test.
#[must_use]
pub fn is_test(path: &str) -> bool {
    path.split('/').any(|part| {
        matches!(
            part,
            "test" | "tests" | "tests.rs" | "spec" | "e2e" | "__tests__"
        ) || part.starts_with("test_")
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

pub(crate) fn names(text: &str) -> impl Iterator<Item = &str> {
    NAME.captures_iter(text)
        .filter_map(|found| found.iter().skip(1).flatten().next())
        .map(|name| name.as_str())
}

pub(crate) fn defined_name(line: &str) -> Option<&str> {
    let found = DEFINITION.captures(line)?;
    found.iter().skip(1).flatten().next().map(|m| m.as_str())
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
    use crate::fixtures::{self, source as file};
    use knightsaber_core::diff::parse;

    #[tokio::test]
    async fn a_lookup_leaves_the_thread_that_asks_and_finds_the_same() {
        let own = codebase();
        let here = std::thread::current().id();
        assert_ne!(own.aside(|_| std::thread::current().id()).await, here);
        let text = own.named_in("see tests/test_shop.py", "", 10_000);
        assert!(!text.is_empty());
        let found = own.look_named_in("see tests/test_shop.py", "", 10_000);
        assert_eq!(found.await, text);
    }

    #[tokio::test]
    async fn a_lookup_ends_when_nobody_waits_for_it() {
        let own = codebase();
        let (started, starts) = tokio::sync::oneshot::channel();
        let (ended, ends) = tokio::sync::oneshot::channel();
        let look = own.aside(move |own| {
            let _ = started.send(());
            while own.is_wanted() {
                std::thread::yield_now();
            }
            let _ = ended.send(own.named_in("see tests/test_shop.py", "", 10_000));
        });
        tokio::select! {
            () = look => panic!("it ended while it was wanted"),
            started = starts => started.unwrap(),
        }
        ends.await.unwrap();
    }

    fn codebase() -> Codebase {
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
        fixtures::finding("shop.py", line, evidence)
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
    fn a_missing_test_in_go_is_still_reported() {
        let codebase = Codebase::new([
            file(
                "new_total.go",
                "package shop\n\nfunc total() int {\n\treturn 1\n}\n",
            ),
            file(
                "new_total_test.go",
                "package shop\n\nfunc TestIt() { total() }\n",
            ),
            file("tests/test_all.py", "total()\n"),
        ]);
        let finding = Finding {
            path: "new_total.go".into(),
            ..finding(4, "return 1")
        };
        assert!(!codebase.is_tested(&finding));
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

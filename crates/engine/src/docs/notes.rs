//! Chooses, without a model, the comments of a changed file that may no longer match their code.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};

use super::language::{Comment, Form, Language, blank};
use crate::knowledge::{block_at, indent_of};

/// Lines after a comment that it can speak about when it is not about a definition.
const MAX_PARAGRAPH: usize = 12;
/// Code this short is about nothing else than the comment next to it.
const SHORT: usize = 3;
const MIN_WORDS: usize = 3;
/// A larger change is asked about without comparing its words with those of the comment.
const MAX_COMPARED_LINES: usize = 200;
const MAX_COMPARED_BYTES: usize = 20_000;
/// After this, the rest of two versions counts as changed.
const MAX_DIFF_TIME: Duration = Duration::from_millis(100);

/// Written for a tool, or about work and rights instead of the code. Some of these words also begin
/// a sentence, so there the case or a sign behind them counts too.
static ASIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^\W*(?:
            eslint | tslint | jshint | jslint | jscs | prettier- | biome | oxlint | deno-lint | ts-\w+
            | noqa | nosec | nosemgrep | type:\s*ignore | pyright | pylint | mypy | ruff | flake8
            | isort | fmt: | yapf | (?-i:pragma)\b | istanbul | c8\s | v8\s | webpack\w+: | sourcemappingurl
            | todo\b | fixme\b | (?-i:HACK)\b | hack\s*[:(] | xxx\b | copyright | \(c\) | licen[sc]e | spdx | (?-i:region)\b
            | (?-i:endregion)\b | -\*- | !/ | <reference | <amd | @(?:generated|format|flow|license|preserve)
            | (?-i:globals?)\s | use\s(?:client|server|strict)\b
        )",
    )
    .expect("the pattern for asides is valid")
});
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^\s*(?:
            # Words that also begin a sentence need a sign that no sentence has.
            (?:if|for|while|return|import|from|const|let|var|def|class|await|export|elif|else|try)\b
              (?:.*[{}=].* | .*\):.* | .*:\s* | .*\w\(.*\))
            | (?:if|for|while)\s*\(.*
            | (?:if|elif|while|for)\b[^:]*:\s*(?:return|yield|raise|continue|break|pass)\b.*
            | from\s+\S+\s+import\b.*
            | [\w.\[\]]+\s*(?:=|\+=|-=)\s*\S.*
            | [\w.]+\(.*\)[;,]?
            | [{}()\[\],;]+
            | .*;
        )$",
    )
    .expect("the pattern for code is valid")
});
/// Says how much, how long or how often.
static MEASURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\d | \b(?:
            one | two | three | four | five | six | seven | eight | nine | ten | once | twice | half
            | (?:milli|micro|nano)?seconds? | secs? | ms | minutes? | mins? | hours? | days? | weeks?
            | months? | years? | bytes? | [kmgt]i?b | percent | cents? | dollars? | euros? | pixels?
            | px | rem | met(?:er|re)s? | grams? | degrees? | radians? | utc | default(?:s|ed)?
        )\b",
    )
    .expect("the pattern for measures is valid")
});
static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Z]+(?:[a-z]+)?|[a-z]+|\d+(?:\.\d+)?").expect("the pattern for words is valid")
});

/// Words that say nothing about what a comment is about.
const COMMON: [&str; 40] = [
    "the", "and", "for", "that", "this", "with", "from", "are", "was", "not", "has", "have", "its",
    "but", "can", "will", "when", "then", "than", "also", "into", "only", "all", "any", "use",
    "used", "uses", "self", "const", "let", "var", "def", "function", "class", "async", "await",
    "import", "export", "new", "str",
];
/// Words that mean the same in a comment and in code.
const SAME: [&[&str]; 4] = [
    &[
        "raise",
        "raises",
        "throw",
        "throws",
        "error",
        "errors",
        "exception",
        "reject",
        "fail",
        "fails",
    ],
    &[
        "null",
        "none",
        "undefined",
        "nothing",
        "empty",
        "missing",
        "optional",
    ],
    &["return", "returns", "returned", "yield", "yields", "result"],
    &["true", "false", "whether", "bool", "boolean"],
];

/// A comment with the code that it is about. Lines are counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub comment: Comment,
    pub code: Range<usize>,
    /// Whether the change wrote or reworded the comment. Otherwise it changed only the code.
    pub is_new: bool,
}

/// A comment with everything that tells whether something about it has changed.
struct Pair {
    comment: Comment,
    code: Range<usize>,
    is_about_file: bool,
    /// The words of the comment, without its marks.
    text: String,
}

/// The comments of one version of a file.
struct Pairs {
    pairs: Vec<Pair>,
    /// The lines of the file without comments, and with single spaces.
    bare: Vec<String>,
}

impl Pairs {
    /// The lines that a comment is about.
    fn code(&self, pair: &Pair) -> impl Iterator<Item = &str> + Clone {
        let lines = self.bare[pair.code.clone()].iter();
        lines.map(String::as_str).filter(|line| !line.is_empty())
    }
}

/// The comments that the change from `old` to `new` may have made wrong.
pub(super) fn worth_asking(language: &'static Language, old: &str, new: &str) -> Vec<Note> {
    let (old, new) = (pairs(language, old), pairs(language, new));
    let mut before: HashMap<&str, Vec<&Pair>> = HashMap::new();
    for pair in &old.pairs {
        before.entry(&pair.text).or_default().push(pair);
    }
    let is_asked = |pair: &&Pair| {
        let Some(same) = before.get(pair.text.as_str()) else {
            return true;
        };
        let code = new.code(pair);
        if pair.is_about_file || same.iter().any(|own| old.code(own).eq(code.clone())) {
            return false;
        }
        let is_short = || pair.comment.form != Form::Docstring && code.clone().count() <= SHORT;
        is_short() || is_related(&pair.text, old.code(same[0]), code.clone())
    };
    let asked = new.pairs.iter();
    let asked = asked
        .filter(|pair| says_something(&pair.text))
        .filter(is_asked);
    asked
        .map(|pair| Note {
            comment: pair.comment.clone(),
            code: pair.code.clone(),
            is_new: !before.contains_key(pair.text.as_str()),
        })
        .collect()
}

fn pairs(language: &'static Language, text: &str) -> Pairs {
    let lines: Vec<&str> = text.lines().collect();
    let comments = language.comments(text);
    let bare = without_comments(text, &comments);
    let mut is_comment = vec![false; lines.len() + 1];
    for comment in comments.iter().filter(|comment| comment.is_alone) {
        is_comment[comment.lines.clone()].fill(true);
    }
    let pair = |comment: Comment| {
        let is_docstring = comment.form == Form::Docstring;
        let definition = is_docstring.then(|| language.described_by(&lines, &comment));
        let code = match definition {
            Some(Some(head)) => block_at(&lines, head),
            Some(None) => 0..lines.len(),
            None if comment.is_alone => code_below(&lines, &is_comment, &comment)?,
            None => comment.lines.clone(),
        };
        Some(Pair {
            text: words_of(&text[comment.span.clone()]),
            is_about_file: definition == Some(None),
            comment,
            code,
        })
    };
    let pairs = comments.into_iter().filter_map(pair).collect();
    Pairs { pairs, bare }
}

/// The lines of the text without comments, and with single spaces.
fn without_comments(text: &str, comments: &[Comment]) -> Vec<String> {
    let bare = blank(text, comments);
    let lines = bare.lines().map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.join(" ")
    });
    let mut lines: Vec<String> = lines.collect();
    // A comment at the very end leaves no text on its line.
    lines.resize(text.lines().count(), String::new());
    lines
}

/// What a comment on lines of its own is about. One with a gap below it is about nothing special.
fn code_below(lines: &[&str], is_comment: &[bool], comment: &Comment) -> Option<Range<usize>> {
    let mut first = comment.lines.end;
    while is_comment[first] {
        first += 1;
    }
    let own = indent_of(lines[comment.lines.start]);
    let next = lines.get(first)?;
    if next.trim().is_empty()
        || indent_of(next) < own
        || next.trim_start().starts_with(['}', ')', ']'])
    {
        return None;
    }
    let mut end = block_at(lines, first).end;
    if !lines[comment.lines.start].trim_start().starts_with("/**") {
        while end < lines.len()
            && end - first < MAX_PARAGRAPH
            && !is_comment[end]
            && !lines[end].trim().is_empty()
            && indent_of(lines[end]) == indent_of(next)
        {
            end = block_at(lines, end).end.max(end + 1);
        }
    }
    Some(first..end)
}

fn words_of(comment: &str) -> String {
    let is_mark = |c: char| c.is_whitespace() || matches!(c, '/' | '*' | '#');
    let lines = comment.lines().map(|line| {
        let line = line.trim_start_matches(is_mark);
        line.trim_end_matches("*/").trim_matches(['"', '\''])
    });
    let words: Vec<&str> = lines.flat_map(str::split_whitespace).collect();
    words.join(" ")
}

/// Whether the text could be true or false about the code.
fn says_something(text: &str) -> bool {
    let words = text.split_whitespace();
    let words = words.filter(|word| word.contains(char::is_alphabetic));
    !ASIDE.is_match(text)
        && !CODE.is_match(text)
        && (words.count() >= MIN_WORDS || MEASURE.is_match(text))
}

/// Whether lines that differ share a word with the comment, or a measure can have changed.
fn is_related<'a>(
    text: &str,
    old: impl Iterator<Item = &'a str>,
    new: impl Iterator<Item = &'a str>,
) -> bool {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.collect(), new.collect());
    // Not as sets, because a line can also be wrong at its new place.
    let deadline = Some(Instant::now() + MAX_DIFF_TIME);
    let edits = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, deadline);
    let edits = edits.iter().filter(|edit| edit.tag() != DiffTag::Equal);
    let changed = edits.flat_map(|edit| [&old[edit.old_range()], &new[edit.new_range()]].concat());
    let changed: Vec<&str> = changed.collect();
    let size = changed.iter().map(|line| line.len()).sum::<usize>();
    if changed.len() > MAX_COMPARED_LINES || size + text.len() > MAX_COMPARED_BYTES {
        return true;
    }
    let has_digit = |line: &&str| line.contains(|c: char| c.is_ascii_digit());
    if MEASURE.is_match(text) && changed.iter().any(has_digit) {
        return true;
    }
    let said = words(text);
    let is_said = |done: &String| said.iter().any(|said| is_alike(said, done));
    changed.iter().any(|line| words(line).iter().any(is_said))
}

/// Splits names such as `maxRetries` and `max_retries` into their words.
fn words(text: &str) -> HashSet<String> {
    let words = WORD.find_iter(text).map(|word| word.as_str());
    let words = words.map(str::to_lowercase);
    words
        .filter(|word| word.len() >= 3 && !COMMON.contains(&word.as_str()))
        .collect()
}

fn is_alike(one: &str, other: &str) -> bool {
    let shared = one.bytes().zip(other.bytes());
    let shared = shared.take_while(|(one, other)| one == other).count();
    let shorter = one.len().min(other.len());
    one == other
        || shared >= 4.max(shorter - 1)
        || SAME
            .iter()
            .any(|group| group.contains(&one) && group.contains(&other))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The first lines of the comments that are worth asking about, and whether they are new.
    fn asked(path: &str, old: &str, new: &str) -> Vec<(String, bool)> {
        let lines: Vec<&str> = new.lines().collect();
        let notes = worth_asking(Language::of(path).unwrap(), old, new).into_iter();
        notes
            .map(|note| {
                (
                    lines[note.comment.lines.start].trim().to_owned(),
                    note.is_new,
                )
            })
            .collect()
    }

    const PYTHON: &str = "\
def fetch(url, timeout=30):
    \"\"\"Fetches a page.

    Waits up to 30 seconds and raises Timeout after that.
    \"\"\"
    log(url)
    # Only pages in English.
    page = get(url, timeout, lang=\"en\")
    return page
";

    #[test]
    fn code_that_a_text_speaks_about_makes_it_worth_asking() {
        let fetches = ("\"\"\"Fetches a page.".to_owned(), false);
        let pages = ("# Only pages in English.".to_owned(), false);
        for (from, to, expected) in [
            ("timeout=30", "timeout=60", vec![fetches.clone()]),
            (
                "return page",
                "return None",
                vec![fetches.clone(), pages.clone()],
            ),
            ("lang=\"en\"", "lang=\"de\"", vec![fetches.clone(), pages]),
            ("    log(url)\n", "    trace(url)\n", vec![]),
            ("    log(url)\n", "    log(url)\n\n", vec![]),
            ("    log(url)\n", "    log(url)  # noqa: E501\n", vec![]),
        ] {
            assert_eq!(
                asked("a.py", PYTHON, &PYTHON.replace(from, to)),
                expected,
                "{to}"
            );
        }
        assert!(asked("a.py", PYTHON, PYTHON).is_empty());
        let moved = format!("import x\n\n\nclass A:\n    pass\n\n\n{PYTHON}");
        assert!(asked("a.py", PYTHON, &moved).is_empty());
    }

    #[test]
    fn new_and_reworded_texts_are_asked_about_unless_they_say_nothing() {
        let new = "\
// Copyright 2026 Acme and others.
import x from \"x\";

/** Adds tax to a price in cents. */
export const tax = (price: number) => price * 2;

// eslint-disable-next-line no-console, because this is a tool
console.log(1);
// TODO: make this faster for all users
run();
// const old = await run(1);
run();
// Short.
run();
const wait = 5; // seconds
// ---- Helpers for the shop ----

function a() {
  run();
  // Nothing follows this one here.
}
";
        let expected = [
            "/** Adds tax to a price in cents. */",
            "const wait = 5; // seconds",
        ];
        let expected = expected.map(|text| (text.to_owned(), true));
        assert_eq!(asked("a.ts", "", new), expected);
        assert!(asked("a.ts", new, new).is_empty());
        let reworded = new.replace("in cents", "in dollars");
        assert_eq!(asked("a.ts", new, &reworded).len(), 1);
    }

    #[test]
    fn code_in_another_order_makes_a_text_worth_asking() {
        let old = "def drop(user, file):\n    \"\"\"Checks the rights before deleting.\"\"\"\n    log(1)\n    check_rights(user)\n    delete(file)\n    log(2)\n";
        let swapped = old.replace(
            "    check_rights(user)\n    delete(file)\n",
            "    delete(file)\n    check_rights(user)\n",
        );
        assert_eq!(asked("a.py", old, &swapped).len(), 1);
        let others = old.replace("log(1)", "log(3)").replace("log(2)", "log(1)");
        assert!(asked("a.py", old, &others.replace("log(3)", "log(2)")).is_empty());
    }

    #[test]
    fn sentences_are_told_from_code_and_from_marks_for_tools() {
        for text in [
            "Global timeout for every request, 30 seconds.",
            "Region is always eu-west-1 for these buckets.",
            "Pragma headers are kept for old clients.",
            "Hack to keep the old order of rows.",
            "Prettier output with one row per line.",
            "for expired sessions (older than 30 days), returns None",
            "if parse() fails, the old value stays",
            "return the total (in cents)",
            "while the import runs, nothing else does: it would wait",
        ] {
            assert!(says_something(text), "{text}");
        }
        for text in [
            "global window, document",
            "region Helpers of the shop",
            "pragma: no cover because of this",
            "HACK until the next release comes",
            "hack: until the next release comes",
            "prettier-ignore because of the table",
            "for row in rows: total += row.price",
            "for (const row of rows) add(row)",
            "if row is None: return the_default",
            "if check(row): row.save()",
            "return total(rows, tax, True)",
            "from shop.cart import total, tax",
            "const old = await run(1);",
            "while not done(a, b):",
        ] {
            assert!(!says_something(text), "{text}");
        }
    }

    #[test]
    fn a_comment_belongs_to_the_code_next_to_it() {
        let text = "\
class Shop {
  /**
   * Closes the shop for the day.
   */
  @logged
  close(
    now: Date,
  ) {
    // Tell all the visitors first.
    this.tell();
    if (now) {
      this.lock();
    }

    this.sleep(5); // five minutes
  }

  open() {}
}
";
        let notes = worth_asking(Language::of("a.ts").unwrap(), "", text);
        let places: Vec<_> = notes
            .iter()
            .map(|note| (note.comment.lines.clone(), note.code.clone()))
            .collect();
        assert_eq!(places, [(1..4, 4..16), (8..9, 9..13), (14..15, 14..15)]);
    }

    #[test]
    fn words_are_compared_by_their_meaning_for_code() {
        for (one, other) in [
            ("retries", "retry"),
            ("raises", "throw"),
            ("cached", "cache"),
        ] {
            assert!(is_alike(one, other), "{one} {other}");
        }
        for (one, other) in [("max", "map"), ("user", "used"), ("order", "ordinal")] {
            assert!(!is_alike(one, other), "{one} {other}");
        }
        let words = words("maxRetries of HTTP_CLIENT is 3.5");
        for word in ["max", "retries", "http", "client", "3.5"] {
            assert!(words.contains(word), "{word}");
        }
    }

    proptest! {
        #[test]
        fn every_change_can_be_looked_at(
            old in "((    |  )?(# a b c|x = 1|def f\\(\\):|\"\"\"|// d e f|/\\*|\\*/|\\}|f\\(\\) \\{)?\n){0,30}",
            new in "((    |  )?(# a b c|x = 2|def f\\(\\):|\"\"\"|// d e f|/\\*|\\*/|\\}|f\\(\\) \\{)?\n){0,30}",
            path in "a\\.(py|ts)",
        ) {
            let language = Language::of(&path).unwrap();
            let count = new.lines().count();
            for note in worth_asking(language, &old, &new) {
                prop_assert!(!note.code.is_empty() && note.code.end <= count);
                prop_assert!(note.comment.lines.end <= count.max(1));
            }
            prop_assert!(worth_asking(language, &new, &new).is_empty());
        }
    }
}

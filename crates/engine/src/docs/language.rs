//! Finds comments and docstrings. A new language needs an entry in [`LANGUAGES`], and a test.

use std::ops::Range;

use crate::knowledge::indent_of;
use crate::redact::Syntax;

/// More lines than the first part of any definition has.
const MAX_HEAD_LINES: usize = 100;

/// How a language writes strings and comments, as far as it takes to tell them from code.
#[derive(Debug)]
pub(crate) struct Language {
    endings: &'static [&'static str],
    line_comment: &'static str,
    block_comment: Option<(&'static str, &'static str)>,
    /// Longer marks stand before shorter ones that they begin with.
    strings: &'static [Quote],
    /// Whether `/x/` can be a pattern, in which quotes and slashes mean nothing.
    has_patterns: bool,
    /// Words that begin a definition whose first line can be a string that describes it.
    docstrings_after: &'static [&'static str],
}

#[derive(Debug)]
struct Quote {
    mark: &'static str,
    spans_lines: bool,
    /// Whether `${` leads back to code.
    has_holes: bool,
}

const fn quote(mark: &'static str) -> Quote {
    Quote {
        mark,
        spans_lines: false,
        has_holes: false,
    }
}

const fn long_quote(mark: &'static str) -> Quote {
    Quote {
        mark,
        spans_lines: true,
        has_holes: false,
    }
}

static LANGUAGES: [Language; 2] = [
    Language {
        endings: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        line_comment: "//",
        block_comment: Some(("/*", "*/")),
        strings: &[
            quote("\""),
            quote("'"),
            Quote {
                mark: "`",
                spans_lines: true,
                has_holes: true,
            },
        ],
        has_patterns: true,
        docstrings_after: &[],
    },
    Language {
        endings: &["py", "pyi"],
        line_comment: "#",
        block_comment: None,
        strings: &[
            long_quote("\"\"\""),
            long_quote("'''"),
            quote("\""),
            quote("'"),
        ],
        has_patterns: false,
        docstrings_after: &["def ", "async def ", "class "],
    },
];

/// Languages that write comments like C. Close enough to tell the lines of a comment from code, but
/// not to compare each comment with its code.
static LIKE_C: Language = Language {
    endings: &[
        "rs", "go", "java", "kt", "kts", "scala", "swift", "dart", "c", "h", "cc", "cpp", "cxx",
        "hh", "hpp", "cs",
    ],
    line_comment: "//",
    block_comment: Some(("/*", "*/")),
    // A quote without an end, as in a lifetime of Rust, then only hides the rest of its line.
    strings: &[quote("\""), quote("'"), long_quote("`")],
    has_patterns: false,
    docstrings_after: &[],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    /// Text up to the end of the line.
    Line,
    Block,
    /// A string that describes the definition or the file that it stands in.
    Docstring,
}

/// A comment in a file. Lines are counted from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Comment {
    pub form: Form,
    pub lines: Range<usize>,
    /// Whether nothing else stands on its lines.
    pub is_alone: bool,
    /// The bytes of the file it takes up.
    pub span: Range<usize>,
}

/// The text without these comments, with everything else still on its line.
pub(crate) fn blank(text: &str, comments: &[Comment]) -> String {
    let mut bare = String::with_capacity(text.len());
    let mut done = 0;
    for Comment { span, .. } in comments {
        bare.push_str(&text[done..span.start]);
        bare.extend(text[span.clone()].chars().filter(|c| *c == '\n'));
        done = span.end;
    }
    bare + &text[done..]
}

impl Language {
    pub fn of(path: &str) -> Option<&'static Self> {
        debug_assert!(
            LANGUAGES
                .iter()
                .flat_map(|own| own.endings)
                .all(|ending| { Syntax::of(&format!("a.{ending}")) == Syntax::Code })
        );
        let (_, ending) = path.rsplit_once('.')?;
        LANGUAGES.iter().find(|own| own.endings.contains(&ending))
    }

    /// The same with languages of which only the marks of comments are known.
    pub fn with_marks(path: &str) -> Option<&'static Self> {
        let is_like_c = |ending| LIKE_C.endings.contains(&ending);
        let like_c = || path.rsplit_once('.').is_some_and(|(_, own)| is_like_c(own));
        Self::of(path).or_else(|| like_c().then_some(&LIKE_C))
    }

    /// Lists the comments from top to bottom. Neighboring comments that take the rest of their line
    /// are one comment when nothing else stands on their lines.
    pub fn comments(&'static self, text: &str) -> Vec<Comment> {
        let mut scan = Scan::new(self, text);
        scan.run();
        let mut comments: Vec<Comment> = Vec::new();
        for comment in std::mem::take(&mut scan.found) {
            if let Some(last) = comments.last_mut()
                && (last.form, comment.form) == (Form::Line, Form::Line)
                && last.is_alone
                && comment.is_alone
                && last.lines.end == comment.lines.start
                && indent_of(scan.lines[last.lines.start])
                    == indent_of(scan.lines[comment.lines.start])
            {
                last.lines.end = comment.lines.end;
                last.span.end = comment.span.end;
            } else {
                comments.push(comment);
            }
        }
        comments
    }

    /// The line where the definition begins that a string on `line` would describe.
    fn definition_above(&self, lines: &[&str], line: usize) -> Option<usize> {
        let is_blank = |line: &usize| lines[*line].trim().is_empty();
        let above = (0..line).rev().find(|above| !is_blank(above))?;
        if !lines[above].contains(':') {
            return None;
        }
        let head = (0..=above).rev().take(MAX_HEAD_LINES).find(|head| {
            !is_blank(head)
                && indent_of(lines[*head]) < indent_of(lines[line])
                && !lines[*head].trim_start().starts_with([')', ']', '}'])
        })?;
        let text = lines[head].trim_start();
        let mut starts = self.docstrings_after.iter();
        starts.any(|start| text.starts_with(start)).then_some(head)
    }

    /// Where the definition begins that this docstring describes, or `None` for that of a file.
    pub fn described_by(&self, lines: &[&str], docstring: &Comment) -> Option<usize> {
        self.definition_above(lines, docstring.lines.start)
    }
}

/// Walks through a file once, from its first byte to its last.
struct Scan<'a> {
    language: &'static Language,
    text: &'a str,
    lines: Vec<&'a str>,
    /// Where each line begins.
    starts: Vec<usize>,
    at: usize,
    /// Open braces within each `${` that is still open.
    holes: Vec<u32>,
    /// Where the last word or sign of code ended.
    last_code: Option<usize>,
    found: Vec<Comment>,
}

impl<'a> Scan<'a> {
    fn new(language: &'static Language, text: &'a str) -> Self {
        let mut starts = vec![0];
        let ends = text.match_indices('\n');
        starts.extend(ends.map(|(end, _)| end + 1));
        Self {
            language,
            text,
            lines: text.split('\n').collect(),
            starts,
            at: 0,
            holes: Vec::new(),
            last_code: None,
            found: Vec::new(),
        }
    }

    fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|start| *start <= at) - 1
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn run(&mut self) {
        while let Some(next) = self.rest().chars().next() {
            let start = self.at;
            if self.rest().starts_with(self.language.line_comment) {
                let length = self.rest().find('\n').unwrap_or(self.rest().len());
                self.at += length;
                self.add(Form::Line, start);
            } else if let Some((open, close)) = self.language.block_comment
                && self.rest().starts_with(open)
            {
                self.at += open.len();
                let end = self.rest().find(close).map(|end| end + close.len());
                self.at += end.unwrap_or(self.rest().len());
                self.add(Form::Block, start);
            } else if let Some(quote) = self.quote() {
                self.at += quote.mark.len();
                self.skip_string(quote);
                if self.is_docstring(start) {
                    self.add(Form::Docstring, start);
                }
                self.last_code = Some(self.at);
            } else if next == '/' && self.language.has_patterns && self.can_be_pattern() {
                self.skip_pattern();
                self.last_code = Some(self.at);
            } else {
                self.at += next.len_utf8();
                match (next, self.holes.last_mut()) {
                    ('{', Some(open)) => *open += 1,
                    ('}', Some(0)) => {
                        self.holes.pop();
                        let mut quotes = self.language.strings.iter();
                        if let Some(quote) = quotes.find(|quote| quote.has_holes) {
                            self.skip_string(quote);
                        }
                    }
                    ('}', Some(open)) => *open -= 1,
                    _ => {}
                }
                if !next.is_whitespace() {
                    self.last_code = Some(self.at);
                }
            }
        }
    }

    fn quote(&self) -> Option<&'static Quote> {
        let mut quotes = self.language.strings.iter();
        quotes.find(|quote| self.rest().starts_with(quote.mark))
    }

    /// Goes to the end of a string, or to the code within it.
    fn skip_string(&mut self, quote: &Quote) {
        let mut is_escaped = false;
        while let Some(next) = self.rest().chars().next() {
            if is_escaped {
                is_escaped = false;
            } else if next == '\\' {
                is_escaped = true;
            } else if self.rest().starts_with(quote.mark) {
                self.at += quote.mark.len();
                return;
            } else if quote.has_holes && self.rest().starts_with("${") {
                self.at += 2;
                self.holes.push(0);
                return;
            } else if next == '\n' && !quote.spans_lines {
                // An apostrophe in text between tags is no string either.
                return;
            }
            self.at += next.len_utf8();
        }
    }

    /// Whether a slash can begin a pattern here. After a value, it divides.
    fn can_be_pattern(&self) -> bool {
        let Some(end) = self.last_code else {
            return true;
        };
        let before = &self.text[..end];
        let word_start = before
            .rfind(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
            .map_or(0, |at| {
                at + before[at..].chars().next().map_or(1, char::len_utf8)
            });
        let word = &before[word_start..];
        if word.is_empty() {
            before.ends_with([
                '(', ',', '=', ':', '[', '!', '&', '|', '?', '{', ';', '>', '+',
            ])
        } else {
            [
                "return", "typeof", "case", "in", "of", "void", "throw", "else", "do", "await",
            ]
            .contains(&word)
        }
    }

    /// Goes to the end of a pattern. A slash without another one on its line is only a slash.
    fn skip_pattern(&mut self) {
        let start = self.at + 1;
        let mut in_class = false;
        let mut is_escaped = false;
        let line = self.text[start..].split('\n').next().unwrap_or_default();
        for (offset, next) in line.char_indices() {
            match next {
                _ if is_escaped => is_escaped = false,
                '\\' => is_escaped = true,
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => {
                    self.at = start + offset + 1;
                    return;
                }
                _ => {}
            }
        }
        self.at = start;
    }

    /// Whether the string that began at `start` describes a definition or the file.
    fn is_docstring(&self, start: usize) -> bool {
        if self.language.docstrings_after.is_empty() {
            return false;
        }
        let line = self.line_of(start);
        let prefix = &self.text[self.starts[line]..start];
        let is_first_on_line = matches!(prefix.trim(), "" | "r" | "R" | "u" | "U");
        let after = self.rest().split('\n').next().unwrap_or_default().trim();
        if !is_first_on_line || !(after.is_empty() || after.starts_with('#')) {
            return false;
        }
        // The prefix itself was read as code.
        let is_first = self.text[..self.starts[line]]
            .lines()
            .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'));
        let ends_head = |end: usize| self.text[..end].ends_with(':');
        let last = self.text[..self.starts[line]].trim_end().len();
        is_first
            || (self.language.definition_above(&self.lines, line).is_some()
                && (ends_head(last) || self.last_code_before(line).is_some_and(ends_head)))
    }

    /// Where the code ended above this line, when a comment follows it.
    fn last_code_before(&self, line: usize) -> Option<usize> {
        let comment = self.found.last()?;
        let gap = self.text.get(comment.span.end..self.starts[line])?;
        let first = &self.text[..comment.span.start];
        gap.trim().is_empty().then(|| first.trim_end().len())
    }

    fn add(&mut self, form: Form, start: usize) {
        let first = self.line_of(start);
        let last = self.line_of(self.at.max(start + 1) - 1);
        let before = &self.text[self.starts[first]..start];
        let after = self.rest().split('\n').next().unwrap_or_default();
        self.found.push(Comment {
            form,
            lines: first..last + 1,
            is_alone: form == Form::Docstring
                || (before.trim().is_empty() && after.trim().is_empty()),
            span: start..self.at,
        });
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn comments(path: &str, text: &str) -> Vec<(String, bool)> {
        let found = Language::of(path).unwrap().comments(text);
        let texts = found.into_iter();
        texts
            .map(|own| (text[own.span].to_owned(), own.is_alone))
            .collect()
    }

    fn texts(path: &str, text: &str) -> Vec<String> {
        let found = comments(path, text).into_iter();
        found.map(|(text, _)| text).collect()
    }

    #[test]
    fn languages_are_known_by_their_endings() {
        for path in ["a.py", "a.pyi", "b/a.ts", "a.tsx", "a.js", "a.jsx", "a.mjs"] {
            assert!(Language::of(path).is_some(), "{path}");
        }
        for path in ["a.rs", "a.md", "py", "Makefile"] {
            assert!(Language::of(path).is_none(), "{path}");
        }
        assert!(Language::with_marks("a.rs").is_some() && Language::with_marks("a.md").is_none());
    }

    #[test]
    fn comments_are_told_from_strings_patterns_and_text() {
        let text = concat!(
            "const url = \"https://a.test\"; // The address.\n",
            "const p = /[/'\"]\\//g; // A pattern.\n",
            "const t = `// no ${f('}', /* yes */ {a: 1})} // no`;\n",
            "const half = size / 2; // Half of it.\n",
            "return <p>Don't stop</p>;\n",
            "// One\n// comment.\n  // Another.\n",
            "/** Adds.\n * @returns the sum */\n",
        );
        assert_eq!(
            comments("a.tsx", text),
            [
                ("// The address.".to_owned(), false),
                ("// A pattern.".to_owned(), false),
                ("/* yes */".to_owned(), false),
                ("// Half of it.".to_owned(), false),
                ("// One\n// comment.".to_owned(), true),
                ("// Another.".to_owned(), true),
                ("/** Adds.\n * @returns the sum */".to_owned(), true),
            ]
        );
    }

    #[test]
    fn docstrings_are_told_from_other_strings() {
        let text = concat!(
            "# License\n\"\"\"About the file.\"\"\"\n",
            "X = \"\"\"not # this\"\"\"\n",
            "class A:\n    '''About A.'''\n\n",
            "    async def f(\n        self,\n        a: int = 1,\n    ) -> int:  # noqa\n",
            "        r\"\"\"About f.\n\n        # Not a comment.\n        \"\"\"\n",
            "        \"\"\"Not about f.\"\"\"\n",
            "        return {\n            1:\n            \"no\"\n        }  # At the end.\n",
            "if x:\n    \"no\"\n",
        );
        assert_eq!(
            texts("a.py", text),
            [
                "# License",
                "\"\"\"About the file.\"\"\"",
                "'''About A.'''",
                "# noqa",
                "\"\"\"About f.\n\n        # Not a comment.\n        \"\"\"",
                "# At the end.",
            ]
        );
    }

    #[test]
    fn a_docstring_belongs_to_the_definition_around_it() {
        let text =
            "class A:\n    x = 1\n\n    def f(\n        self,\n    ):\n        \"Does it.\"\n";
        let lines: Vec<&str> = text.lines().collect();
        let python = Language::of("a.py").unwrap();
        let [docstring] = &python.comments(text)[..] else {
            panic!("one docstring");
        };
        assert_eq!(python.described_by(&lines, docstring), Some(3));
    }

    proptest! {
        /// Whatever a pull request holds, the scan ends and its comments lie in order in the text.
        #[test]
        fn every_text_can_be_read(
            parts in prop::collection::vec(
                "(\"|'|`|\"\"\"|\\$\\{|\\}|\\{|/|//|/\\*|\\*/|#|\\\\|\n|:|def f|é| |x)", 0..60,
            ),
            path in "a\\.(py|tsx)",
        ) {
            let text = parts.concat();
            let mut last = 0;
            for comment in Language::of(&path).unwrap().comments(&text) {
                prop_assert!(comment.span.start >= last && !comment.span.is_empty());
                last = comment.span.end;
                prop_assert!(!text[comment.span].is_empty());
                prop_assert!(comment.lines.end <= text.split('\n').count());
            }
        }
    }
}

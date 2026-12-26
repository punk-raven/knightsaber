//! Colors for one line of code at a time. It guesses from the look of the words, so it works for
//! most languages, and a wrong guess only changes a color.

/// Longer lines are written by machines.
const MAX_BYTES: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Paint {
    Plain,
    Keyword,
    Text,
    Call,
    Comment,
    Type,
}

impl Paint {
    pub fn class(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Keyword => "k",
            Self::Text => "s",
            Self::Call => "fn",
            Self::Comment => "cm",
            Self::Type => "ty",
        }
    }
}

/// What tells the languages apart that matter here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Language {
    /// How a comment begins that ends with the line.
    comments: &'static [&'static str],
    /// A single quote can also stand alone, as in `'a`.
    has_lifetimes: bool,
    is_prose: bool,
}

impl Language {
    pub fn of(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        let ending = name.rsplit_once('.').map_or(name, |(_, ending)| ending);
        let code = Self {
            comments: &["//", "/*"],
            has_lifetimes: false,
            is_prose: false,
        };
        match ending.to_ascii_lowercase().as_str() {
            "rs" => Self {
                has_lifetimes: true,
                ..code
            },
            "py" | "rb" | "sh" | "bash" | "zsh" | "yml" | "yaml" | "toml" | "tf" | "pl" | "r"
            | "ex" | "exs" | "makefile" | "dockerfile" | "env" | "cfg" | "conf" | "gitignore" => {
                Self {
                    comments: &["#"],
                    ..code
                }
            }
            "php" => Self {
                comments: &["//", "/*", "#"],
                ..code
            },
            "sql" | "lua" | "hs" | "elm" => Self {
                comments: &["--"],
                ..code
            },
            "css" => Self {
                comments: &["/*"],
                ..code
            },
            "md" | "mdx" | "txt" | "html" | "xml" | "svg" | "csv" | "lock" | "json" | "rst" => {
                Self {
                    comments: &[],
                    is_prose: true,
                    ..code
                }
            }
            _ => code,
        }
    }
}

#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "abstract", "and", "as", "async", "await", "break", "case", "catch", "class", "const",
    "continue", "def", "default", "defer", "del", "do", "elif", "else", "end", "enum", "except",
    "export", "extends", "extern", "false", "False", "final", "finally", "fn", "for", "foreach",
    "from", "func", "function", "go", "if", "impl", "implements", "import", "in", "instanceof",
    "interface", "is", "lambda", "let", "loop", "match", "mod", "module", "move", "mut", "namespace",
    "new", "nil", "None", "not", "null", "or", "package", "pass", "private", "protected", "pub",
    "public", "raise", "range", "ref", "return", "self", "static", "struct", "super", "switch",
    "then", "this", "throw", "throws", "trait", "true", "True", "try", "type", "typeof", "undefined",
    "unsafe", "use", "using", "val", "var", "void", "where", "while", "with", "yield",
    "SELECT", "FROM", "WHERE", "INSERT", "INTO", "UPDATE", "DELETE", "SET", "VALUES", "CREATE",
    "TABLE", "ALTER", "DROP", "INDEX", "JOIN", "LEFT", "ON", "AND", "OR", "NOT", "NULL", "ORDER",
    "GROUP", "BY", "LIMIT", "RETURNING", "PRIMARY", "KEY", "REFERENCES",
];

#[rustfmt::skip]
const TYPES: &[&str] = &[
    "any", "bigint", "bool", "boolean", "byte", "char", "double", "f32", "f64", "float", "i32",
    "i64", "int", "integer", "jsonb", "long", "number", "short", "str", "string", "text", "u8",
    "u16", "u32", "u64", "unknown", "usize",
];

/// Cuts a line into pieces of one color each. Put together, they are the line again.
pub(super) fn paint(line: &str, language: Language) -> Vec<(Paint, &str)> {
    if language.is_prose || line.len() > MAX_BYTES {
        return vec![(Paint::Plain, line)];
    }
    let mut pieces: Vec<(Paint, &str)> = Vec::new();
    let mut plain_from = 0;
    let mut at = 0;
    while let Some(first) = line[at..].chars().next() {
        let rest = &line[at..];
        let (paint, length) = if language.comments.iter().any(|mark| rest.starts_with(mark)) {
            (Paint::Comment, rest.len())
        } else if matches!(first, '"' | '\'' | '`') {
            match quoted(rest, first, language) {
                Some(length) => (Paint::Text, length),
                None => (Paint::Plain, 1),
            }
        } else if first.is_alphanumeric() || first == '_' {
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
            let word = &rest[..end.unwrap_or(rest.len())];
            (paint_word(word, &rest[word.len()..]), word.len())
        } else {
            (Paint::Plain, first.len_utf8())
        };
        if paint != Paint::Plain {
            if plain_from < at {
                pieces.push((Paint::Plain, &line[plain_from..at]));
            }
            pieces.push((paint, &rest[..length]));
            plain_from = at + length;
        }
        at += length;
    }
    if plain_from < line.len() {
        pieces.push((Paint::Plain, &line[plain_from..]));
    }
    pieces
}

fn paint_word(word: &str, after: &str) -> Paint {
    if KEYWORDS.contains(&word) {
        Paint::Keyword
    } else if after.starts_with('(') {
        Paint::Call
    } else if TYPES.contains(&word)
        || (word.starts_with(char::is_uppercase) && word.contains(char::is_lowercase))
    {
        Paint::Type
    } else {
        Paint::Plain
    }
}

/// Returns how long a text in quotes is, or nothing when the quote does not end on this line.
fn quoted(rest: &str, quote: char, language: Language) -> Option<usize> {
    let mut is_escaped = false;
    for (at, c) in rest.char_indices().skip(1) {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            _ if c == quote => {
                let length = at + 1;
                let is_char = rest[1..at].chars().count() == 1 || rest[1..].starts_with('\\');
                let is_text = quote != '\'' || !language.has_lifetimes || is_char;
                return is_text.then_some(length);
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn colors<'a>(line: &'a str, path: &str) -> Vec<(&'static str, &'a str)> {
        let pieces = paint(line, Language::of(path)).into_iter();
        let colored = pieces.filter(|(paint, _)| *paint != Paint::Plain);
        colored.map(|(paint, text)| (paint.class(), text)).collect()
    }

    #[test]
    fn words_get_the_color_of_what_they_are() {
        assert_eq!(
            colors("  let res: SaveResult = put('a // b'); // done", "src/a.ts"),
            [
                ("k", "let"),
                ("ty", "SaveResult"),
                ("fn", "put"),
                ("s", "'a // b'"),
                ("cm", "// done")
            ]
        );
        assert_eq!(colors("x = 1  # one", "a.py"), [("cm", "# one")]);
        assert_eq!(
            colors("fn a<'a>(b: &'a str) { 'x' }", "a.rs"),
            [("k", "fn"), ("ty", "str"), ("s", "'x'")]
        );
        assert_eq!(colors("it isn't let", "a.ts"), [("k", "let")]);
        assert_eq!(colors("let me", "README.md"), []);
    }

    proptest! {
        #[test]
        fn no_character_is_lost(line in "\\PC{0,40}|[a('\"`/#\\\\ é-]{0,40}") {
            for path in ["a.ts", "a.rs", "a.py", "a.md"] {
                let pieces = paint(&line, Language::of(path));
                let joined: String = pieces.iter().map(|(_, text)| *text).collect();
                prop_assert_eq!(&joined, &line);
            }
        }
    }
}

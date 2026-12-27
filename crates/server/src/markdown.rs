//! Puts text that a pull request can influence into comments without letting it leave its place.

use std::fmt::Write;

/// Room that [`fill`] keeps for the note about what did not fit.
pub(crate) const NOTE_BYTES: usize = 48;

/// Stops model text from notifying people, linking issues, loading images or changing the layout of
/// the comment around it.
pub(crate) fn safe(text: &str) -> String {
    let parts: Vec<&str> = text.split('`').collect();
    // Line breaks end a code span early, and so do the cells of a table.
    let ends_early = |span: &str| {
        span.is_empty()
            || span.contains(['\n', '\r'])
            || (span.contains('|') && text.contains('\n'))
    };
    let has_plain_spans =
        parts.len() % 2 == 1 && !parts.iter().skip(1).step_by(2).any(|span| ends_early(span));
    if !has_plain_spans {
        return escape(text);
    }
    let parts = parts.iter().enumerate().map(|(index, part)| {
        if index % 2 == 1 {
            (*part).to_owned()
        } else {
            escape(part)
        }
    });
    parts.collect::<Vec<_>>().join("`")
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' | '`' | '~' | '[' => escaped.extend(['\\', character]),
            '<' => escaped.push_str("&lt;"),
            '&' => escaped.push_str("&amp;"),
            '@' | '#' => escaped.extend([character, '\u{200b}']),
            _ => escaped.push(character),
        }
    }
    escaped
        .replace("://", ":\u{200b}//")
        .replace("www.", "www\u{200b}.")
}

/// Text for one line, which can also be a cell of a table or the text of a link.
pub(crate) fn safe_line(text: &str, max_bytes: usize) -> String {
    let line = shorten(&one_line(text), max_bytes);
    // Either character ends a cell or a link even inside a code span.
    if line.contains(['|', ']']) {
        escape(&line).replace('|', "&#124;").replace(']', "&#93;")
    } else {
        safe(&line)
    }
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn shorten(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        text.to_owned()
    } else {
        format!("{} ...", &text[..text.floor_char_boundary(max_bytes)])
    }
}

/// Shows a path as code, also in a cell. A path can contain any character except NUL.
pub(crate) fn code(path: &str) -> String {
    let is_special = |character: char| matches!(character, '`' | '|') || character.is_control();
    format!("`{}`", path.replace(is_special, "?"))
}

/// Puts text into a code block that it cannot close.
pub(crate) fn code_block(language: &str, text: &str) -> String {
    let fence = fence_for(text);
    let end = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{fence}{language}\n{text}{end}{fence}")
}

fn fence_for(text: &str) -> String {
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// Whether [`fill`] would leave nothing out.
pub(crate) fn all_fit(texts: &[String], room: usize) -> bool {
    texts.iter().map(String::len).sum::<usize>() <= room.saturating_sub(NOTE_BYTES)
}

/// Joins as many of the texts as fit and notes how many did not.
pub(crate) fn fill(texts: &[String], room: usize) -> String {
    let room = room.saturating_sub(NOTE_BYTES);
    let mut filled = String::new();
    let mut left_out = 0;
    for text in texts {
        if filled.len() + text.len() <= room {
            filled.push_str(text);
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        let _ = write!(filled, "\n\n{left_out} more did not fit here.");
    }
    filled
}

/// A block that a click folds and unfolds. `title` must not come from a model.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fold<'a> {
    pub title: &'a str,
    pub is_open: bool,
}

impl Fold<'_> {
    /// `content` gets the room that is left for it. Returns nothing when that is too little.
    pub fn around(self, room: usize, content: impl FnOnce(usize) -> String) -> String {
        let open = if self.is_open { " open" } else { "" };
        let start = format!(
            "\n\n<details{open}>\n<summary><b>{}</b></summary>\n\n",
            self.title
        );
        let end = "\n\n</details>";
        match room.checked_sub(start.len() + end.len()) {
            Some(room) if room >= NOTE_BYTES => {
                format!("{start}{}{end}", content(room).trim_start_matches('\n'))
            }
            _ => String::new(),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use proptest::prelude::*;
    use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

    use crate::art::{FOLDER, ICON_SIZE};
    use crate::look::test_util::ORIGIN;
    use crate::look::{RELEASED, SCORE_HEIGHT};

    /// The only HTML that comments contain, apart from titles that no model writes.
    const OWN_HTML: [&str; 8] = [
        "<details>",
        "<details open>",
        "</details>",
        "<br>",
        "<sub>",
        "</sub>",
        "<picture>",
        "</picture>",
    ];

    /// A comment as GitHub would show it.
    #[derive(Debug, Default, PartialEq)]
    pub struct Shown {
        /// Outside code blocks.
        pub text: String,
        /// Language and content of the code blocks.
        pub blocks: Vec<(String, String)>,
        pub links: Vec<String>,
        /// The titles of the folds.
        pub folds: Vec<String>,
        /// The files and alternative texts of the pictures.
        pub pictures: Vec<(String, String)>,
        pub table_rows: usize,
    }

    impl Shown {
        /// Takes in a picture and returns the text that stands in for it.
        fn picture(&mut self, tag: &str) -> Option<String> {
            let own = format!("{ORIGIN}{FOLDER}");
            let source = tag.strip_prefix(r#"<img src=""#)?;
            let file = source
                .strip_prefix(&own)
                .or_else(|| source.strip_prefix(RELEASED))?;
            let (file, rest) = file.split_once(r#"" alt=""#)?;
            let (alt, rest) = rest.split_once('"')?;
            let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.');
            let is_known = file.chars().all(is_plain) && !alt.contains(['<', '>', '&']);
            let icon_end = format!(r#" width="{ICON_SIZE}" align="absmiddle">"#);
            let score_end = format!(r#" height="{SCORE_HEIGHT}">"#);
            let end = if file.starts_with("score-") {
                score_end
            } else if alt.is_empty() {
                icon_end
            } else {
                ">".to_owned()
            };
            (is_known && rest == end).then(|| {
                self.pictures.push((file.to_owned(), alt.to_owned()));
                alt.to_owned()
            })
        }
    }

    /// Panics on foreign HTML, on foreign images and on folds that are not closed in order.
    pub fn read(body: &str) -> Shown {
        let mut shown = Shown::default();
        let mut in_block = false;
        let mut depth = 0;
        for event in Parser::new_ext(body, Options::ENABLE_TABLES) {
            match event {
                Event::Start(Tag::Image { .. }) => panic!("an image in {body:?}"),
                Event::Start(Tag::Link { dest_url, .. }) => shown.links.push(dest_url.into()),
                Event::Start(Tag::CodeBlock(kind)) => {
                    in_block = true;
                    let language = match kind {
                        CodeBlockKind::Fenced(language) => language.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    shown.blocks.push((language, String::new()));
                }
                Event::End(TagEnd::CodeBlock) => in_block = false,
                Event::Text(part) if in_block => {
                    shown.blocks.last_mut().unwrap().1.push_str(&part);
                }
                Event::Text(part) => shown.text.push_str(&part),
                Event::Html(html) | Event::InlineHtml(html) => {
                    let html = html.trim();
                    if let Some(title) = html.strip_prefix("<summary>") {
                        let title = title.strip_prefix("<b>").unwrap();
                        let title = title.strip_suffix("</b></summary>").unwrap();
                        shown.folds.push(title.to_owned());
                        continue;
                    }
                    if let Some(alt) = shown.picture(html) {
                        shown.text.push_str(&alt);
                        continue;
                    }
                    let is_marker = html.starts_with("<!-- ai-review") && html.ends_with(" -->");
                    let is_own = is_marker || OWN_HTML.contains(&html) || html.is_empty();
                    assert!(is_own, "{html:?} in {body:?}");
                    match html {
                        "</details>" => depth -= 1,
                        "<details>" | "<details open>" => depth += 1,
                        _ => {}
                    }
                    assert!((0..=1).contains(&depth), "folds in {body:?}");
                }
                Event::Start(Tag::TableRow) => shown.table_rows += 1,
                Event::Start(_) | Event::End(_) | Event::Code(_) => shown.text.push('\n'),
                _ => {}
            }
        }
        assert_eq!(depth, 0, "a fold stays open in {body:?}");
        shown
    }

    impl Shown {
        pub fn assert_reaches_nobody(&self) {
            for reaching in ["@acme", "@team", "www.", "://", "#12"] {
                assert!(
                    !self.text.contains(reaching),
                    "{reaching} in {:?}",
                    self.text
                );
            }
        }
    }

    /// Pieces that open, close or cut short some part of a Markdown document.
    pub fn hostile_text() -> impl Strategy<Value = String> {
        let pieces = [
            "`",
            "``",
            "```",
            "~~~",
            "\n",
            "\n\n",
            "@acme/admins",
            "<img src=x>",
            "</details>",
            "<details>",
            "<summary>",
            "<!--",
            "-->",
            "<!-- ai-review-summary -->",
            "<!-- ai-review-finding:f2 -->",
            "[x](//evil.test)",
            "](//evil.test) [",
            "[x]: //evil.test",
            "[x]",
            "]",
            "!",
            "\\",
            "|",
            "\n-|-\n",
            "&#64;team",
            "&#124;",
            "www.evil.test",
            "https://evil.test",
            "#12",
            "\n> ",
            "\n- ",
            "\n    ",
            "*",
            "_",
            "a",
            " ",
            "\r",
            "suggestion",
            "<https://evil.test>",
        ];
        prop::collection::vec(prop::sample::select(pieces.to_vec()), 0..12)
            .prop_map(|chosen| chosen.concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_text_cannot_mention_people_or_load_images() {
        assert_eq!(safe("use `Vec<T>` here"), "use `Vec<T>` here");
        assert_eq!(safe("ask @team"), "ask @\u{200b}team");
        for hostile in [
            "![x](https://evil.test/?q=1)",
            "<img src=x>",
            "` <img src=x>",
            "`` ` <img src=x> ``",
        ] {
            let clean = safe(hostile);
            assert!(!clean.contains("<img"), "{clean}");
            assert!(!clean.contains("https://"), "{clean}");
        }
    }

    #[test]
    fn hostile_text_cannot_link_or_open_a_block() {
        assert_eq!(safe("\\[x](//evil.test)"), "\\\\\\[x](//evil.test)");
        assert!(!safe("see www.evil.test").contains("www."));
        assert!(!safe("like #12").contains("#12"));
        assert!(!safe("~~~\nhidden").contains("~~~"));
        assert!(!safe("```\nhidden").contains("```"));
    }

    #[test]
    fn a_line_cannot_leave_its_cell_or_link() {
        assert_eq!(safe_line("use `a`\n now", 99), "use `a` now");
        assert_eq!(
            safe_line("`a | b` \\| c", 99),
            "\\`a &#124; b\\` \\\\&#124; c"
        );
        assert_eq!(safe_line("x](//evil)", 99), "x&#93;(//evil)");
        assert_eq!(safe_line("abcdef", 3), "abc ...");
    }

    #[test]
    fn a_path_cannot_leave_its_code_span() {
        assert_eq!(code("a`\n\n@acme|.py"), "`a???@acme?.py`");
    }

    #[test]
    fn a_code_block_contains_every_fence_in_its_text() {
        assert_eq!(code_block("text", "plain"), "```text\nplain\n```");
        assert_eq!(
            code_block("", "a\n```js\nb\n```\n"),
            "````\na\n```js\nb\n```\n````"
        );
    }

    #[test]
    fn what_does_not_fit_is_counted_and_a_fold_is_always_closed() {
        let texts = ["\n- one".to_owned(), "\n- two".repeat(20), "\n- six".into()];
        assert_eq!(
            fill(&texts, 70),
            "\n- one\n- six\n\n1 more did not fit here."
        );
        let fold = Fold {
            title: "List",
            is_open: false,
        };
        for room in 0..300 {
            let text = fold.around(room, |room| fill(&texts, room));
            assert!(text.len() <= room, "{} of {room}", text.len());
            assert!(text.is_empty() || text.ends_with("</details>"));
        }
    }
}

use std::borrow::Cow;

use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

/// Text of a person or a model, with what stands between backticks as inline code. The backticks
/// themselves are left out, except for those without a partner.
#[derive(Debug, Clone, Copy)]
pub struct CodeText<'a>(pub &'a str);

impl<'a> CodeText<'a> {
    /// The same text for an attribute or a screen reader, where there can be no element.
    #[must_use]
    pub fn plain(self) -> Cow<'a, str> {
        if first_code(self.0).is_none() {
            return Cow::Borrowed(self.0);
        }
        pieces(self.0)
            .map(|(Piece::Text(text) | Piece::Code(text))| text)
            .collect()
    }
}

impl<L: DataLoader> WebRenderSync<L> for CodeText<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        for piece in pieces(self.0) {
            match piece {
                Piece::Text(text) => text.render(cx)?,
                Piece::Code(code) => {
                    html_sync! { <code class="pb-code">{code}</code> }.render(cx)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Code(&'a str),
}

/// Follows Markdown: as many backticks end the code as began it, within the same paragraph.
fn pieces(text: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = text;
    // Found together with the text in front of it.
    let mut code = None;
    std::iter::from_fn(move || {
        if let Some(code) = code.take() {
            return Some(Piece::Code(code));
        }
        if rest.is_empty() {
            return None;
        }
        let Some((before, inner, after)) = first_code(rest) else {
            return Some(Piece::Text(std::mem::take(&mut rest)));
        };
        rest = after;
        if before.is_empty() {
            return Some(Piece::Code(inner));
        }
        code = Some(inner);
        Some(Piece::Text(before))
    })
}

/// Splits the text into what stands before, in and after its first code.
fn first_code(text: &str) -> Option<(&str, &str, &str)> {
    let mut from = 0;
    while let Some((start, end)) = next_run(text, from) {
        let paragraph = text[end..].find("\n\n").map_or(text.len(), |at| end + at);
        let mut look_from = end;
        while let Some((close, after)) = next_run(&text[..paragraph], look_from) {
            if after - close == end - start {
                return Some((&text[..start], trim(&text[end..close]), &text[after..]));
            }
            look_from = after;
        }
        from = end;
    }
    None
}

/// Finds the next backticks in a row, from the first one to the end of the last one.
fn next_run(text: &str, from: usize) -> Option<(usize, usize)> {
    let start = from + text[from..].find('`')?;
    let length = text[start..].bytes().take_while(|byte| *byte == b'`');
    Some((start, start + length.count()))
}

/// One space on each side only keeps a backtick in the code apart from those around it.
fn trim(code: &str) -> &str {
    let inner = code
        .strip_prefix(' ')
        .and_then(|code| code.strip_suffix(' '));
    inner
        .filter(|inner| !inner.trim().is_empty())
        .unwrap_or(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> String {
        proa::render_to_string(CodeText(text)).replace(" class=\"pb-code\"", "")
    }

    #[test]
    fn only_pairs_become_code() {
        for (text, html, plain) in [
            ("", "", ""),
            ("No code.", "No code.", "No code."),
            ("`a`", "<code>a</code>", "a"),
            (
                "Use `a` or `b`.",
                "Use <code>a</code> or <code>b</code>.",
                "Use a or b.",
            ),
            ("One ` alone", "One ` alone", "One ` alone"),
            (
                "`a` and ` alone",
                "<code>a</code> and ` alone",
                "a and ` alone",
            ),
            ("Two `` alone", "Two `` alone", "Two `` alone"),
            ("`` a`b ``", "<code>a`b</code>", "a`b"),
            ("``a` b", "``a` b", "``a` b"),
            ("`one\n\ntwo` x", "`one\n\ntwo` x", "`one\n\ntwo` x"),
            ("`żółw` ż", "<code>żółw</code> ż", "żółw ż"),
        ] {
            assert_eq!(shown(text), html, "{text:?}");
            assert_eq!(CodeText(text).plain(), plain, "{text:?}");
        }
    }

    #[test]
    fn code_is_escaped_like_text() {
        let html = shown("<b> `<script>&\"</script>`");
        assert!(
            !html.contains("<b>") && !html.contains("<script>"),
            "{html}"
        );
        assert!(html.contains("<code>&lt;script&gt;&amp;"), "{html}");
    }
}

//! Builds the sentences that people read.

/// Turns text from outside into plain words on one line, which cannot form Markdown, HTML, a link or
/// a mention wherever they are shown.
pub(crate) fn plain(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = 0;
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        let word = plain_word(word);
        if word.is_empty() {
            continue;
        }
        chars += word.chars().count() + 1;
        if chars > max_chars {
            // Languages without spaces between words can have everything in the first one.
            if out.is_empty() {
                out.extend(word.chars().take(max_chars.saturating_sub(1)));
            }
            out.push_str(" ...");
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word);
    }
    out
}

fn plain_word(word: &str) -> String {
    let mut plain = String::with_capacity(word.len());
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        // GitHub makes a link of "//" after a scheme and of "www.".
        let makes_link = match c {
            '/' => plain.ends_with('/'),
            '.' => {
                let start = plain.len().saturating_sub(3);
                plain
                    .get(start..)
                    .is_some_and(|end| end.eq_ignore_ascii_case("www"))
            }
            _ => false,
        };
        // Between letters it belongs to a name, and Markdown leaves it alone.
        let is_in_name = c == '_'
            && plain.ends_with(char::is_alphanumeric)
            && chars.peek().is_some_and(|next| next.is_alphanumeric());
        let is_plain = c.is_alphanumeric() || "/.,;'()%+=-".contains(c);
        if is_in_name || (is_plain && !makes_link) {
            plain.push(c);
        }
    }
    plain
}

/// "1 package" or "3 packages".
pub(crate) fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

/// "a, b and c".
pub(crate) fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_outside_becomes_plain_words() {
        let hostile = "Bad `x`\n# [click](https://evil.test) <img src=x> @acme/team www.evil.test | #12 \u{202e}*b*";
        let shown = plain(hostile, 200);
        assert_eq!(
            shown,
            "Bad x click(https/evil.test) img src=x acme/team wwwevil.test 12 b"
        );
        assert_eq!(plain("one two three", 8), "one two ...");
        assert_eq!(
            plain("\u{5b89}\u{5168}\u{6f0f}\u{6d1e}", 3),
            "\u{5b89}\u{5168} ..."
        );
        assert_eq!(
            plain("_a_ __b__ yaml.safe_load c_", 80),
            "a b yaml.safe_load c"
        );
        assert_eq!(plain("(www.www.x", 80), "(wwwwwwx");
    }

    #[test]
    fn lists_and_counts_read_like_sentences() {
        let items = ["a", "b", "c"].map(str::to_owned);
        assert_eq!(list(&items), "a, b and c");
        assert_eq!(list(&items[..1]), "a");
        assert_eq!(count(1, "package"), "1 package");
        assert_eq!(count(2, "package"), "2 packages");
    }
}

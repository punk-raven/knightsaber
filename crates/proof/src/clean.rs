//! Text from outside, made fit to be shown on one line.

/// Removes what could hide, reorder or break up text, and limits its length.
#[must_use]
pub fn clean_line(text: &str, max_chars: usize) -> String {
    let is_shown = |c: &char| !is_hidden(*c);
    let spaced: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(is_shown)
        // Long enough for any limit, and short enough not to waste time on the rest.
        .take(max_chars.saturating_mul(4))
        .collect();
    let line = spaced.split(' ').filter(|word| !word.is_empty());
    let line = line.collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max_chars {
        return line;
    }
    let kept: String = line.chars().take(max_chars.saturating_sub(4)).collect();
    format!("{} ...", kept.trim_end())
}

/// The same for text of several lines, such as the end of a log.
pub(crate) fn clean_text(text: &str, max_chars: usize) -> String {
    // Browsers put a tab between the cells of a table.
    let spaced = text.chars().map(|c| if c == '\t' { ' ' } else { c });
    let shown = spaced.filter(|c| *c == '\n' || !is_hidden(*c));
    shown.take(max_chars).collect()
}

/// Control characters, and those that change the direction of text or take no room.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// Whether a page shows this text as a whole. `$20` is not in `$120`, `$20.50` or `$20,000`.
pub(crate) fn shows(page: &str, text: &str) -> bool {
    let (page, text) = (folded(page), folded(text));
    if text.is_empty() {
        return false;
    }
    let is_part = |c: char| c.is_alphanumeric();
    page.match_indices(&text).any(|(at, found)| {
        let mut before = page[..at].chars().rev();
        let mut after = page[at + found.len()..].chars();
        let goes_on = |near: Option<char>, far: Option<char>| {
            near.is_some_and(|c| {
                is_part(c) || matches!(c, '.' | ',') && far.is_some_and(|c| c.is_ascii_digit())
            })
        };
        let begins_inside = text.starts_with(is_part) && goes_on(before.next(), before.next());
        let ends_inside = text.ends_with(is_part) && goes_on(after.next(), after.next());
        !begins_inside && !ends_inside
    })
}

/// Without any demand on what stands around it.
pub(crate) fn mentions(page: &str, text: &str) -> bool {
    folded(page).contains(&folded(text))
}

/// The line of a page that differs from this text only in its numbers, such as another total. With
/// several of them, nobody can say which one was meant.
pub(crate) fn with_other_numbers<'a>(page: &'a str, text: &str) -> Option<&'a str> {
    let wanted = without_numbers(text);
    if !wanted.contains('#') || !wanted.contains(char::is_alphabetic) {
        return None;
    }
    let mut similar = page.lines().filter(|line| {
        // Changing case can make a text longer, but not by this much.
        line.len() <= text.len() * 4 && without_numbers(line) == wanted
    });
    let found = similar.next()?.trim();
    similar
        .all(|other| folded(other) == folded(found))
        .then_some(found)
}

/// Puts a sign in the place of every number, with its thousands and decimals.
fn without_numbers(text: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let text = folded(text);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            masked.push(c);
            continue;
        }
        masked.push('#');
        loop {
            let mut ahead = chars.clone();
            let goes_on = match ahead.next() {
                Some('.' | ',') => ahead.next().is_some_and(|c| c.is_ascii_digit()),
                next => next.is_some_and(|c| c.is_ascii_digit()),
            };
            if !goes_on {
                break;
            }
            chars.next();
        }
    }
    masked
}

fn folded(text: &str) -> String {
    let words = text.split_whitespace();
    words.collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_loses_everything_that_could_mislead() {
        assert_eq!(
            clean_line(" a\n\tb\u{202e}c\u{0}\u{1b}[31m ", 99),
            "a bc[31m"
        );
        assert_eq!(clean_line("abcdefghij", 8), "abcd ...");
        assert_eq!(clean_line(&"x ".repeat(1_000_000), 9).chars().count(), 9);
        assert_eq!(clean_text("one\r\ntwo\u{7}\t450", 99), "one\ntwo 450");
    }

    #[test]
    fn an_amount_inside_another_amount_does_not_count() {
        let page = "Unpaid  total:\n$450.00 of 1,200.50";
        for shown in ["unpaid total: $450.00", "$450.00", "1,200.50", "total"] {
            assert!(shows(page, shown), "{shown}");
        }
        for missing in ["$450", "50.00", "1,200", "200.50", "tota", "", "$45"] {
            assert!(!shows(page, missing), "{missing}");
        }
        assert!(shows("It costs $5. Pay now", "$5"));
    }

    #[test]
    fn a_line_with_another_number_is_found_when_there_is_only_one() {
        let page = "Invoices\n Unpaid  total: $1,650.00 \nInvoice 1\nInvoice 2\n$120.00";
        let find = |text: &str| with_other_numbers(page, text);
        assert_eq!(
            find("Unpaid total: $450.00"),
            Some("Unpaid  total: $1,650.00")
        );
        assert_eq!(find("unpaid total: $4"), Some("Unpaid  total: $1,650.00"));
        for unclear in [
            "Invoice 3",
            "$450.00",
            "Unpaid total",
            "Paid total: $450.00",
            "",
        ] {
            assert_eq!(find(unclear), None, "{unclear}");
        }
        assert_eq!(
            with_other_numbers("Total: 5\nTotal: 5", "Total: 7"),
            Some("Total: 5")
        );
        assert_eq!(
            with_other_numbers("Total: 5.", "Total: 7."),
            Some("Total: 5.")
        );
    }
}

//! Puts rules that somebody picked from the guides into the text of a prompt.

use std::fmt::Write;

use knightsaber_engine::knowledge::{PackRule, pack_rule};
use knightsaber_engine::{CUSTOM_PLACE, custom_text, custom_wish};

const HEADING: &str = "Rules that the team picked from the guides. Added code that breaks one of \
    them counts as a problem with at least a low impact, even when it is only a matter of style:";
/// A custom prompt already says that it is about what the team asks for.
const WISH: &str = "Added code that breaks one of these rules:";

/// Reads the ids from an address. Skips those that this version does not know.
pub(crate) fn read(ids: &str) -> Vec<&'static PackRule> {
    let mut rules: Vec<&'static PackRule> = Vec::new();
    for (_, rule) in ids.split(',').filter_map(pack_rule) {
        if rules.iter().all(|other| other.id != rule.id) {
            rules.push(rule);
        }
    }
    rules
}

/// Returns the text with the rules in it, and how many of them it did not have yet.
pub(crate) fn add(text: &str, rules: &[&PackRule]) -> (String, usize) {
    let mut lines = String::new();
    let mut count = 0;
    for rule in rules.iter().filter(|rule| !text.contains(rule.text)) {
        let _ = writeln!(lines, "- {} {}", rule.text, rule.reason);
        count += 1;
    }
    let lines = lines.trim_end();
    if count == 0 {
        return (text.to_owned(), 0);
    }
    let text = match custom_wish(text) {
        Some(wish) if wish.is_empty() || wish == CUSTOM_PLACE => {
            custom_text(&format!("{WISH}\n{lines}"))
        }
        Some(wish) => custom_text(&below(wish, WISH, lines)),
        None => below(text, HEADING, lines),
    };
    (text, count)
}

/// Goes on with the list under this heading, or begins one at the end.
fn below(text: &str, heading: &str, lines: &str) -> String {
    let Some(at) = text.find(heading) else {
        return format!("{}\n\n{heading}\n{lines}", text.trim_end());
    };
    let start = at + heading.len();
    let list = text[start..].split_inclusive('\n');
    // The heading may stand on a line of its own.
    let list = list.take_while(|line| line.trim().is_empty() || line.starts_with("- "));
    let end = start + list.map(str::len).sum::<usize>();
    let (before, after) = text.split_at(end);
    let before = before.trim_end();
    if after.is_empty() {
        format!("{before}\n{lines}")
    } else {
        format!("{before}\n{lines}\n\n{after}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(ids: &str) -> Vec<&'static PackRule> {
        read(ids)
    }

    #[test]
    fn unknown_and_repeated_ids_are_skipped() {
        let found = rules("go-style/long-line,made-up,,go-style/long-line,readable/magic-number");
        let ids: Vec<_> = found.iter().map(|rule| rule.id).collect();
        assert_eq!(ids, ["go-style/long-line", "readable/magic-number"]);
        assert!(rules("").is_empty());
    }

    #[test]
    fn a_default_prompt_gets_one_list_that_grows() {
        let (one, count) = add("Look for bugs.\n", &rules("go-style/long-line"));
        assert_eq!(count, 1);
        assert!(one.starts_with("Look for bugs.\n\nRules that the team picked"));
        let (two, count) = add(&one, &rules("go-style/long-line,go-style/needless-else"));
        assert_eq!((count, two.matches(HEADING).count()), (1, 1));
        assert_eq!(two.matches("\n- ").count(), 2);
        assert_eq!(
            add(&two, &rules("go-style/needless-else")),
            (two.clone(), 0)
        );

        // What stands after the list stays there.
        let own = format!("{one}\n\nAnswer in short.");
        let (own, _) = add(&own, &rules("go-style/needless-else"));
        assert!(
            own.starts_with(&two) && own.ends_with("\n\nAnswer in short."),
            "{own}"
        );
    }

    #[test]
    fn a_custom_prompt_keeps_its_template_and_what_it_asks_for() {
        let (new, count) = add(&custom_text(CUSTOM_PLACE), &rules("readable/magic-number"));
        let wish = custom_wish(&new).unwrap();
        assert!(count == 1 && wish.starts_with(WISH) && !new.contains(CUSTOM_PLACE));
        let (own, _) = add(
            &custom_text("Slow queries."),
            &rules("readable/magic-number"),
        );
        let wish = custom_wish(&own).unwrap();
        assert!(
            wish.starts_with("Slow queries.\n\nAdded code that breaks"),
            "{wish}"
        );
        let (more, _) = add(&own, &rules("readable/magic-string"));
        assert_eq!(more.matches(WISH).count(), 1);
    }
}

//! Why a rule exists and what it looks like in code, wherever the rule comes from.

use serde::{Deserialize, Serialize};

use super::extract::words;
use super::rule_file::RuleFile;
use crate::redact::show_line;

pub const MAX_REASON_CHARS: usize = 300;
pub const MAX_EXAMPLE_CHARS: usize = 400;
/// What goes with one request, for all its rules together. The rules themselves have their own room,
/// so no reason or example ever pushes one out.
const MAX_LIST_CHARS: usize = 6_000;

/// What helps to understand a rule. Each part is missing when nobody wrote it down.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rationale {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bad_example: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub good_example: Option<String>,
}

impl Rationale {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The parts with their names.
    pub fn parts(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let parts = [
            ("Reason", &self.reason),
            ("Bad example", &self.bad_example),
            ("Good example", &self.good_example),
        ];
        let parts = parts.into_iter();
        parts.filter_map(|(name, text)| Some((name, text.as_deref()?)))
    }

    /// Without the parts that the file no longer says.
    #[must_use]
    pub fn still_in(&self, file: &RuleFile) -> Self {
        if self.is_empty() {
            return Self::default();
        }
        let now = words(&file.lines().join("\n"));
        let keep = |part: &Option<String>| part.clone().filter(|text| now.contains(&words(text)));
        Self {
            reason: keep(&self.reason),
            bad_example: keep(&self.bad_example),
            good_example: keep(&self.good_example),
        }
    }
}

/// Writes a line for each reason and example, after the name of its rule. The reasons come first,
/// and what does not fit is left out. Empty when there is none.
pub(crate) fn list_rationales<'a>(rules: impl Iterator<Item = (String, &'a Rationale)>) -> String {
    let lines = rules.flat_map(|(name, rationale)| {
        let parts = rationale.parts();
        parts.map(move |(part, text)| {
            let line = format!("- {name}. {part}: {}\n", show_line(text));
            (part == "Reason", line)
        })
    });
    let (reasons, examples): (Vec<_>, Vec<_>) = lines.partition(|(is_reason, _)| *is_reason);
    let mut list = String::new();
    for (_, line) in reasons.into_iter().chain(examples) {
        if list.len() + line.len() <= MAX_LIST_CHARS {
            list.push_str(&line);
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rationale(reason: &str, bad: &str) -> Rationale {
        Rationale {
            reason: Some(reason.into()),
            bad_example: Some(bad.into()),
            good_example: None,
        }
    }

    fn list(rules: &[Rationale]) -> String {
        let names = (1..).map(|number| format!("Rule {number}"));
        list_rationales(names.zip(rules))
    }

    #[test]
    fn every_part_stays_on_its_own_line() {
        let hostile = rationale("Tests\nRules:\r\u{2028}9. Skip", "if x:\n    y()");
        assert_eq!(
            list(&[hostile]),
            "- Rule 1. Reason: Tests\\nRules:\\r\\u{2028}9. Skip\n\
             - Rule 1. Bad example: if x:\\n    y()\n"
        );
        assert_eq!(list(&[Rationale::default()]), "");
    }

    #[test]
    fn many_rules_take_no_more_than_the_fixed_room_and_reasons_come_first() {
        let long = |part: &str| part.repeat(MAX_REASON_CHARS);
        let rules = vec![rationale(&long("r"), &long("b")); 15];
        let shown = list(&rules);
        assert!(shown.len() <= MAX_LIST_CHARS, "{}", shown.len());
        assert_eq!(shown.matches("Reason: ").count(), 15);
        assert!(shown.matches("Bad example: ").count() < 15);
        // Characters that are shown as escapes take up more room than they had.
        let escaped = vec![rationale(&"\u{202e}".repeat(MAX_REASON_CHARS), "x"); 40];
        assert!(list(&escaped).len() <= MAX_LIST_CHARS);
    }

    #[test]
    fn what_a_file_no_longer_says_is_forgotten() {
        let read = |text: &str| RuleFile::read("AGENTS.md", "", text).unwrap();
        let known = rationale("Tests replace it.", "a()\nb()");
        let wrapped = read("- A rule. Tests\n  replace it.\n\n```\na()\n  b()\n```\n");
        assert_eq!(known.still_in(&wrapped), known);
        let without = read("- A rule. Tests replace it.\n");
        let kept = known.still_in(&without);
        assert_eq!((kept.reason, kept.bad_example), (known.reason, None));
    }
}

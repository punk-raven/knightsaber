//! The confirmed rules that a review looks out for.

use knightsaber_core::finding::RuleId;

use super::packs::FromPack;
use super::rationale::Rationale;
use super::scope::{Matcher, Scope};

/// Rules from files that go with one request. Beyond this, the least consequential ones are left
/// out. The own rules of an admin always go along, because whoever stores them limits them. So do the
/// rules of packs, which are short by themselves, so they never push out one of these.
const MAX_CHARS: usize = 6_000;

/// A rule that the owner of the repository confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedRule {
    pub id: RuleId,
    pub text: String,
    pub rationale: Rationale,
    /// The file and line it comes from.
    pub source: String,
    pub scope: Scope,
    /// Files that may break it.
    pub allowed: Vec<String>,
    /// An admin wrote it in the panel. `source` is its title then.
    pub is_own: bool,
    /// It came with the program. `source` is the name of its pack then.
    pub pack: Option<FromPack>,
    /// How whoever stores the rule finds it again, unlike `id`, which is only a number in a list. No
    /// request has it. A rule of a pack has its own id for this.
    pub key: Option<String>,
    /// It comes from a rule file of another repository, and those of this one count more.
    pub is_from_guide: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    rule: ConfirmedRule,
    matcher: Matcher,
}

/// Knows which rules apply to a file.
#[derive(Debug, Clone, Default)]
pub struct RuleBook(Vec<Entry>);

impl RuleBook {
    /// Takes the most consequential rules first. A rule whose files cannot be told is left out.
    #[must_use]
    pub fn new(rules: Vec<ConfirmedRule>) -> Self {
        let entries = rules.into_iter().filter_map(|rule| {
            let matcher = rule.scope.matcher().ok()?;
            Some(Entry { rule, matcher })
        });
        Self(entries.collect())
    }

    #[must_use]
    pub fn get(&self, id: RuleId) -> Option<&ConfirmedRule> {
        let mut rules = self.0.iter().map(|entry| &entry.rule);
        rules.find(|rule| rule.id == id)
    }

    /// The rules that apply to at least one of the files.
    pub(crate) fn for_files<'a>(
        &self,
        paths: impl Iterator<Item = &'a str> + Clone,
    ) -> RulesInUse<'_> {
        let mut left = MAX_CHARS;
        let applies = |entry: &&Entry| paths.clone().any(|path| entry.covers(path));
        let fits = |entry: &&Entry| {
            if entry.rule.is_own || entry.rule.pack.is_some() {
                return true;
            }
            let fits = entry.rule.text.len() <= left;
            left = left.saturating_sub(entry.rule.text.len());
            fits
        };
        RulesInUse(self.0.iter().filter(applies).filter(fits).collect())
    }
}

impl Entry {
    fn covers(&self, path: &str) -> bool {
        self.matcher.matches(path) && !self.rule.allowed.iter().any(|allowed| allowed == path)
    }
}

/// How a rule that a model named relates to the file of its finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Claimed {
    Holds,
    /// It is one of the team's rules, but not for this file.
    ElsewhereOnly,
    /// Also for a rule of a pack that is not for this file. What it is about can be a bug there too.
    Unknown,
}

/// The rules that one request was given.
#[derive(Debug, Default)]
pub(crate) struct RulesInUse<'a>(Vec<&'a Entry>);

impl RulesInUse<'_> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn check(&self, id: RuleId, path: &str) -> Claimed {
        match self.0.iter().find(|entry| entry.rule.id == id) {
            Some(entry) if entry.covers(path) => Claimed::Holds,
            Some(entry) if entry.rule.pack.is_none() => Claimed::ElsewhereOnly,
            _ => Claimed::Unknown,
        }
    }

    /// The rules of the team, from files or written in the panel.
    pub fn of_team(&self) -> impl Iterator<Item = &ConfirmedRule> {
        let rules = self.0.iter().map(|entry| &entry.rule);
        rules.filter(|rule| rule.pack.is_none())
    }

    /// The rules of packs, with where they stand.
    pub fn of_packs(&self) -> impl Iterator<Item = (&ConfirmedRule, FromPack)> {
        let rules = self.0.iter().map(|entry| &entry.rule);
        rules.filter_map(|rule| Some((rule, rule.pack?)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::knowledge::pack_rules;

    fn rule(id: i64, glob: &str, text: &str) -> ConfirmedRule {
        ConfirmedRule {
            id: RuleId(id),
            text: text.into(),
            rationale: Rationale::default(),
            source: "AGENTS.md:1".into(),
            scope: Scope {
                globs: vec![glob.into()],
                ..Scope::default()
            },
            allowed: vec!["api/old.py".into()],
            is_own: false,
            pack: None,
            key: None,
            is_from_guide: false,
        }
    }

    fn ids(book: &RuleBook, paths: &[&str]) -> Vec<i64> {
        let rules = book.for_files(paths.iter().copied());
        rules.0.iter().map(|entry| entry.rule.id.0).collect()
    }

    #[test]
    fn a_rule_goes_only_with_files_it_applies_to() {
        let book = RuleBook::new(vec![
            rule(1, "api/**", "a"),
            rule(2, "web/**", "b"),
            rule(3, "a[", "c"),
        ]);
        assert_eq!(ids(&book, &["api/a.py"]), [1]);
        assert_eq!(ids(&book, &["api/a.py", "web/a.ts"]), [1, 2]);
        assert_eq!(ids(&book, &["api/old.py"]), [0_i64; 0]);
        let shown = book.for_files(["api/a.py", "api/old.py"].into_iter());
        assert_eq!(shown.check(RuleId(1), "api/a.py"), Claimed::Holds);
        assert_eq!(shown.check(RuleId(1), "api/old.py"), Claimed::ElsewhereOnly);
        assert_eq!(shown.check(RuleId(2), "web/a.ts"), Claimed::Unknown);
    }

    #[test]
    fn the_first_rules_win_when_there_are_too_many() {
        let long = "x".repeat(MAX_CHARS / 2 + 1);
        let book = RuleBook::new((1..4).map(|id| rule(id, "**", &long)).collect());
        assert_eq!(ids(&book, &["a.py"]), [1]);
    }

    #[test]
    fn own_rules_take_no_room_from_the_others() {
        let long = "x".repeat(MAX_CHARS);
        let own = |id| ConfirmedRule {
            is_own: true,
            ..rule(id, "**", &long)
        };
        let book = RuleBook::new(vec![
            own(1),
            own(2),
            rule(3, "**", &long),
            rule(4, "**", "a"),
        ]);
        assert_eq!(ids(&book, &["a.py"]), [1, 2, 3]);
    }

    #[test]
    fn rules_of_packs_neither_push_out_a_rule_of_the_team_nor_are_pushed_out() {
        let long = "x".repeat(MAX_CHARS / 2);
        let of_pack = |id| ConfirmedRule {
            id: RuleId(id),
            ..pack_rules(&["go".to_owned()].into(), &BTreeSet::new()).remove(0)
        };
        let team = |id| rule(id, "**", &long);
        let without = RuleBook::new(vec![team(1), team(2), team(3)]);
        assert_eq!(ids(&without, &["a.go"]), [1, 2]);
        // Even in front of them.
        let with = RuleBook::new(vec![of_pack(9), team(1), team(2), team(3), of_pack(10)]);
        assert_eq!(ids(&with, &["a.go"]), [9, 1, 2, 10]);
        assert_eq!(ids(&with, &["a.py"]), [1, 2]);
        let shown = with.for_files(["a.go", "a.py"].into_iter());
        assert_eq!(shown.check(RuleId(9), "a.go"), Claimed::Holds);
        assert_eq!(shown.check(RuleId(9), "a.py"), Claimed::Unknown);
    }
}

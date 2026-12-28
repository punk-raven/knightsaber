//! Ready-made rules that come with the program: usual mistakes that make software behave wrongly, and
//! nothing about style. Every pack is off until an admin switches it on.

mod github_workflows;
mod go;
mod python;
mod rust;
mod sql;
mod typescript;

use std::collections::BTreeSet;

use knightsaber_core::finding::RuleId;

use super::book::ConfirmedRule;
use super::rationale::Rationale;
use super::scope::Scope;

/// Every pack, in the order in which people see them.
pub static PACKS: &[&Pack] = &[
    &go::PACK,
    &sql::PACK,
    &github_workflows::PACK,
    &typescript::PACK,
    &python::PACK,
    &rust::PACK,
];

/// Rules for one kind of file.
#[derive(Debug, PartialEq, Eq)]
pub struct Pack {
    /// Stored in the settings, so it never changes.
    pub key: &'static str,
    pub name: &'static str,
    /// Patterns for the files that it is for. One pack has them for all of its rules.
    pub files: &'static [&'static str],
    /// Goes along with the rules, so that a review stays quiet about it.
    pub not_reported: &'static str,
    pub rules: &'static [PackRule],
}

#[derive(Debug, PartialEq, Eq)]
pub struct PackRule {
    /// Begins with the key of the pack, like `go/ignored-error`. It is stored with every finding, so it
    /// never changes, and a rule that is gone never leaves it to another one.
    pub id: &'static str,
    pub text: &'static str,
    pub reason: &'static str,
    pub bad: &'static str,
    pub good: &'static str,
}

/// Where a rule of a pack stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FromPack {
    pub pack: &'static Pack,
    pub id: &'static str,
}

impl Pack {
    fn scope(&self) -> Scope {
        Scope {
            globs: self.files.iter().map(|&glob| glob.to_owned()).collect(),
            ..Scope::default()
        }
    }

    fn rules(&'static self) -> impl Iterator<Item = ConfirmedRule> {
        self.rules.iter().map(move |rule| ConfirmedRule {
            id: RuleId(0),
            text: rule.text.to_owned(),
            rationale: Rationale {
                reason: Some(rule.reason.to_owned()),
                bad_example: Some(rule.bad.to_owned()),
                good_example: Some(rule.good.to_owned()),
            },
            source: self.name.to_owned(),
            scope: self.scope(),
            allowed: Vec::new(),
            is_own: false,
            is_from_guide: false,
            pack: Some(FromPack {
                pack: self,
                id: rule.id,
            }),
            key: None,
        })
    }
}

#[must_use]
pub fn pack(key: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|pack| pack.key == key).copied()
}

/// Finds a rule by its id, with its pack.
#[must_use]
pub fn pack_rule(id: &str) -> Option<(&'static Pack, &'static PackRule)> {
    let mut rules = PACKS
        .iter()
        .flat_map(|pack| pack.rules.iter().map(|rule| (*pack, rule)));
    rules.find(|(_, rule)| rule.id == id)
}

/// The rules of the packs with these keys, without those whose ids are in `off`. Skips a key that only
/// another version knows. The rules still need a number each, which has to differ from those of the
/// team's rules.
#[must_use]
pub fn pack_rules(keys: &BTreeSet<String>, off: &BTreeSet<String>) -> Vec<ConfirmedRule> {
    let on = PACKS.iter().filter(|pack| keys.contains(pack.key));
    let rules = on.flat_map(|pack| pack.rules());
    rules
        .filter(|rule| rule.pack.is_none_or(|from| !off.contains(from.id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::rationale::{MAX_EXAMPLE_CHARS, MAX_REASON_CHARS};
    use super::super::scope::is_valid;
    use super::*;

    /// What all packs together may add to one request, on top of their reasons and examples.
    const MAX_CHARS: usize = 12_000;

    #[test]
    fn every_pack_is_complete_and_no_two_rules_share_an_id() {
        let mut ids = BTreeSet::new();
        for pack in PACKS {
            assert_eq!(pack.rules.len(), 10, "{}", pack.key);
            assert!(pack.files.iter().all(|glob| is_valid(glob)));
            for rule in pack.rules {
                let id = rule.id;
                let name = id
                    .strip_prefix(pack.key)
                    .and_then(|id| id.strip_prefix('/'));
                assert!(name.is_some_and(|name| !name.is_empty()), "{id}");
                assert!(ids.insert(id), "{id} is there twice");
                for (part, most) in [
                    (rule.text, 250),
                    (rule.reason, MAX_REASON_CHARS),
                    (rule.bad, MAX_EXAMPLE_CHARS),
                    (rule.good, MAX_EXAMPLE_CHARS),
                ] {
                    assert!(!part.is_empty() && part.len() <= most, "{id}: {part}");
                }
                // They are written into a list as they are.
                assert!(!rule.text.contains(char::is_control), "{id}");
            }
            assert!(!pack.not_reported.contains(char::is_control));
        }
    }

    #[test]
    fn all_packs_together_leave_room_for_the_code() {
        let texts = PACKS.iter().flat_map(|pack| {
            let rules = pack.rules.iter().map(|rule| rule.text.len());
            rules.chain([pack.not_reported.len()])
        });
        let chars: usize = texts.sum();
        assert!(chars <= MAX_CHARS, "{chars}");
    }

    /// Findings of earlier reviews name these. Add new ones, and never change or reuse one.
    #[test]
    fn the_ids_stay_as_they_were_released() {
        let ids: Vec<&str> = PACKS
            .iter()
            .flat_map(|pack| pack.rules.iter().map(|rule| rule.id))
            .collect();
        assert_eq!(
            ids,
            [
                "go/shared-slice-or-map",
                "go/unstopped-goroutine",
                "go/unchecked-type-assertion",
                "go/panic-or-exit",
                "go/mixed-atomic",
                "go/ignored-error",
                "go/unmatchable-error",
                "go/day-as-24-hours",
                "go/valid-zero-enum",
                "go/unclosed-resource",
                "sql/missing-tenant-filter",
                "sql/missing-deleted-filter",
                "sql/blocking-index",
                "sql/blocking-change",
                "sql/removed-while-in-use",
                "sql/required-without-default",
                "sql/too-many-rows-changed",
                "sql/null-comparison",
                "sql/join-multiplies-rows",
                "sql/float-money",
                "github-workflows/outside-text-in-run",
                "github-workflows/fork-code-with-rights",
                "github-workflows/broad-token",
                "github-workflows/moving-action",
                "github-workflows/exposed-secret",
                "github-workflows/unchecked-commenter",
                "github-workflows/hidden-failure",
                "github-workflows/release-after-failure",
                "github-workflows/always-true-condition",
                "github-workflows/outside-text-in-env-file",
                "typescript/unawaited-promise",
                "typescript/promise-in-foreach",
                "typescript/stale-value",
                "typescript/effect-without-cleanup",
                "typescript/late-answer",
                "typescript/unchecked-cast",
                "typescript/changed-in-place",
                "typescript/valid-empty-value",
                "typescript/unchecked-response",
                "typescript/index-as-key",
                "python/mutable-default",
                "python/blocking-in-async",
                "python/swallowed-exception",
                "python/mixed-timezones",
                "python/lost-task",
                "python/late-loop-variable",
                "python/changed-while-iterating",
                "python/used-up-iterator",
                "python/assert-as-check",
                "python/unclosed-resource",
                "rust/lock-across-await",
                "rust/lost-on-cancel",
                "rust/unwrap-on-outside-data",
                "rust/cut-number",
                "rust/unchecked-arithmetic",
                "rust/blocking-in-async",
                "rust/ignored-result",
                "rust/dropped-guard",
                "rust/cut-inside-character",
                "rust/detached-task",
            ]
        );
    }

    #[test]
    fn only_packs_that_are_on_give_rules() {
        let none = BTreeSet::new();
        assert_eq!(pack_rules(&none, &none), []);
        let unknown = ["of-a-newer-version".to_owned()].into();
        assert_eq!(pack_rules(&unknown, &none), []);
        let rules = pack_rules(&["go".to_owned()].into(), &none);
        assert_eq!(rules.len(), 10);
        assert!(rules.iter().all(|rule| rule.source == "Go"));
    }

    #[test]
    fn a_single_rule_can_be_left_out() {
        let off = ["go/ignored-error", "of-a-newer/version"].map(str::to_owned);
        let rules = pack_rules(&["go".to_owned()].into(), &off.into());
        assert_eq!(rules.len(), 9);
        let mut ids = rules.iter().filter_map(|rule| rule.pack);
        assert!(ids.all(|from| from.id != "go/ignored-error"));
    }
}

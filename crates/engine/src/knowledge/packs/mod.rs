//! Ready-made rules that come with the program: usual mistakes that make software behave wrongly, and
//! guides on how code should be written. Some packs are on until an admin switches them off.

mod ai_apps;
mod github_workflows;
mod go;
mod go_google;
mod go_style;
mod java;
mod java_style;
mod javascript_style;
mod python;
mod python_style;
mod readable;
mod rust;
mod rust_style;
mod shell;
mod shell_style;
mod sql;
mod sql_style;
mod typescript;
mod typescript_style;

use std::collections::BTreeSet;

use knightsaber_core::finding::RuleId;

use super::book::ConfirmedRule;
use super::rationale::Rationale;
use super::scope::Scope;

/// Every pack, in the order in which people see them.
pub static PACKS: &[&Pack] = &[
    &go::PACK,
    &go_style::PACK,
    &readable::PACK,
    &sql::PACK,
    &github_workflows::PACK,
    &ai_apps::PACK,
    &typescript::PACK,
    &python::PACK,
    &rust::PACK,
    &java::PACK,
    &shell::PACK,
    &sql_style::PACK,
    &python_style::PACK,
    &typescript_style::PACK,
    &java_style::PACK,
    &shell_style::PACK,
    &go_google::PACK,
    &rust_style::PACK,
    &javascript_style::PACK,
];

const UBER_GO_GUIDE: PackSource = PackSource {
    name: "Uber Go Style Guide",
    url: "https://github.com/uber-go/guide/blob/master/style.md",
};

/// Who had the advice first. The rules are our own words for it.
#[derive(Debug, PartialEq, Eq)]
pub struct PackSource {
    pub name: &'static str,
    pub url: &'static str,
}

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
    pub sources: &'static [PackSource],
    /// Its rules are about how code is written. Code that breaks one still works.
    pub is_style: bool,
    pub is_on_by_default: bool,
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
    /// Only a change that adds one of these texts can break it, so it stays out of the request for
    /// any other. Empty when nothing so simple tells, and then it always goes along.
    pub needs: &'static [&'static str],
    /// The page that says so, when the pack is made from several.
    pub source: Option<&'static str>,
}

/// Where a rule of a pack stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FromPack {
    pub pack: &'static Pack,
    pub id: &'static str,
    pub needs: &'static [&'static str],
}

impl FromPack {
    /// Whether an added line can break the rule at all.
    pub(crate) fn may_be_broken_by(&self, added: &str) -> bool {
        self.needs.is_empty() || self.needs.iter().any(|text| added.contains(text))
    }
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
                needs: rule.needs,
            }),
            key: None,
        })
    }
}

#[must_use]
pub fn pack(key: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|pack| pack.key == key).copied()
}

/// The keys of the packs that are on until somebody decides otherwise.
#[must_use]
pub fn default_packs() -> BTreeSet<String> {
    let packs = PACKS.iter().filter(|pack| pack.is_on_by_default);
    packs.map(|pack| pack.key.to_owned()).collect()
}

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

    /// What the packs for one file may add to a request, on top of their reasons and examples.
    const MAX_CHARS: usize = 14_000;

    #[test]
    fn every_pack_is_complete_and_no_two_rules_share_an_id() {
        let mut ids = BTreeSet::new();
        for pack in PACKS {
            assert!(pack.rules.len() >= 10, "{}", pack.key);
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
                let bad = FromPack {
                    pack,
                    id,
                    needs: rule.needs,
                };
                assert!(
                    bad.may_be_broken_by(rule.bad),
                    "{id} stays out for its own example"
                );
                // They are written into a list as they are.
                assert!(!rule.text.contains(char::is_control), "{id}");
            }
            assert!(!pack.not_reported.contains(char::is_control));
        }
    }

    #[test]
    fn all_packs_for_a_file_leave_room_for_the_code() {
        for path in [
            "a.go",
            "a.rs",
            "a.py",
            "a.tsx",
            "a.jsx",
            "A.java",
            "a.sh",
            "migrations/a.sql",
            ".github/workflows/a.yml",
        ] {
            let packs = PACKS.iter();
            let packs = packs.filter(|pack| pack.scope().matcher().unwrap().matches(path));
            let texts = packs.flat_map(|pack| {
                let rules = pack.rules.iter().map(|rule| rule.text.len());
                rules.chain([pack.not_reported.len()])
            });
            let chars: usize = texts.sum();
            assert!(chars > 0 && chars <= MAX_CHARS, "{path}: {chars}");
        }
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
                "go/mutable-global",
                "go/missing-field-tag",
                "go/work-in-init",
                "go/large-channel-buffer",
                "go/embedded-type-in-public-struct",
                "go-style/pointer-to-interface",
                "go-style/unverified-interface",
                "go-style/mutex-in-api",
                "go-style/unclear-embedding",
                "go-style/time-as-number",
                "go-style/error-name",
                "go-style/error-handled-twice",
                "go-style/failed-to-prefix",
                "go-style/goroutine-without-wait",
                "go-style/built-in-name",
                "go-style/several-exits",
                "go-style/fmt-for-conversion",
                "go-style/repeated-conversion",
                "go-style/missing-capacity",
                "go-style/long-line",
                "go-style/ungrouped-declarations",
                "go-style/import-order",
                "go-style/import-alias",
                "go-style/package-name",
                "go-style/function-name",
                "go-style/function-order",
                "go-style/deep-nesting",
                "go-style/needless-else",
                "go-style/repeated-type",
                "go-style/unmarked-global",
                "go-style/local-declaration",
                "go-style/empty-slice",
                "go-style/wide-scope",
                "go-style/naked-parameter",
                "go-style/escaped-string",
                "go-style/unnamed-fields",
                "go-style/zero-field",
                "go-style/empty-struct",
                "go-style/new-for-struct",
                "go-style/map-creation",
                "go-style/variable-format-string",
                "go-style/printf-name",
                "go-style/repeated-test",
                "go-style/many-optional-parameters",
                "readable/magic-number",
                "readable/magic-string",
                "readable/primitive-obsession",
                "readable/unnamed-boolean",
                "readable/lost-check",
                "readable/missing-guard-clause",
                "readable/long-condition-chain",
                "readable/hidden-condition",
                "readable/too-many-duties",
                "readable/mixed-file",
                "readable/awkward-interface",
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
                "ai-apps/answer-run-as-code",
                "ai-apps/outside-text-as-instruction",
                "ai-apps/tool-without-limit",
                "ai-apps/secret-in-prompt",
                "ai-apps/loop-without-end",
                "ai-apps/search-without-rights",
                "ai-apps/rule-only-in-prompt",
                "ai-apps/cut-off-answer",
                "ai-apps/unsafe-model-file",
                "ai-apps/open-tool-server",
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
                "java/compared-by-reference",
                "java/equals-without-hash-code",
                "java/ignored-return-value",
                "java/swallowed-exception",
                "java/lost-interrupt",
                "java/unclosed-resource",
                "java/lock-not-released",
                "java/lost-task-error",
                "java/changed-while-iterating",
                "java/shared-date-format",
                "java/volatile-counter",
                "java/unsafe-lazy-field",
                "java/wait-without-loop",
                "java/int-overflow",
                "java/decimal-from-double",
                "java/exit-from-finally",
                "shell/unquoted-variable",
                "shell/joined-arguments",
                "shell/compared-as-text",
                "shell/arguments-in-string",
                "shell/file-names-from-ls",
                "shell/file-name-as-option",
                "shell/empty-path-deleted",
                "shell/lost-loop-variable",
                "shell/local-hides-failure",
                "shell/unchecked-command",
                "shell/unchecked-pipe",
                "shell/exit-switched-off",
                "shell/and-or-as-else",
                "shell/read-and-written-file",
                "shell/error-output-kept",
                "shell/loop-input-taken",
                "shell/early-trap",
                "shell/redirect-without-sudo",
                "sql-style/missing-as",
                "sql-style/keyword-case",
                "sql-style/name-case",
                "sql-style/name-prefix",
                "sql-style/vague-column-name",
                "sql-style/boolean-name",
                "sql-style/time-name",
                "sql-style/reserved-name",
                "sql-style/unclear-alias",
                "sql-style/unqualified-column",
                "sql-style/implicit-join",
                "sql-style/nested-query",
                "sql-style/repeated-or",
                "sql-style/having-for-where",
                "sql-style/group-by-all",
                "sql-style/special-function",
                "sql-style/unnamed-check",
                "sql-style/missing-key",
                "sql-style/unit-in-column",
                "sql-style/attribute-table",
                "sql-style/split-table",
                "python-style/imported-name",
                "python-style/relative-import",
                "python-style/mutable-global",
                "python-style/wide-try",
                "python-style/nested-comprehension",
                "python-style/needless-keys-call",
                "python-style/long-lambda",
                "python-style/long-conditional",
                "python-style/surprising-property",
                "python-style/length-as-condition",
                "python-style/compared-with-true",
                "python-style/needless-staticmethod",
                "python-style/power-feature",
                "python-style/missing-type",
                "python-style/hidden-none",
                "python-style/missing-docstring",
                "python-style/string-built-in-loop",
                "python-style/formatted-log",
                "python-style/untrue-error-message",
                "python-style/todo-without-link",
                "python-style/needless-getter",
                "python-style/unclear-name",
                "python-style/work-on-import",
                "typescript-style/default-export",
                "typescript-style/changing-export",
                "typescript-style/static-container",
                "typescript-style/namespace",
                "typescript-style/var",
                "typescript-style/unfiltered-for-in",
                "typescript-style/function-expression",
                "typescript-style/unbound-method",
                "typescript-style/enum-as-boolean",
                "typescript-style/throw-without-error",
                "typescript-style/empty-catch",
                "typescript-style/wide-try",
                "typescript-style/switch-without-default",
                "typescript-style/loose-equality",
                "typescript-style/unexplained-assertion",
                "typescript-style/asserted-object",
                "typescript-style/const-enum",
                "typescript-style/debugger",
                "typescript-style/code-from-text",
                "typescript-style/changed-built-in",
                "typescript-style/any-type",
                "typescript-style/ignored-type-error",
                "typescript-style/null-in-alias",
                "typescript-style/alias-for-object",
                "typescript-style/wrapper-object",
                "typescript-style/unclear-name",
                "java-style/wildcard-import",
                "java-style/several-top-level-classes",
                "java-style/split-overloads",
                "java-style/missing-braces",
                "java-style/long-line",
                "java-style/several-variables",
                "java-style/early-declaration",
                "java-style/array-brackets",
                "java-style/lowercase-long",
                "java-style/constant-name",
                "java-style/method-name",
                "java-style/missing-override",
                "java-style/static-through-object",
                "java-style/finalizer",
                "java-style/missing-javadoc",
                "shell-style/error-on-stdout",
                "shell-style/backticks",
                "shell-style/single-bracket",
                "shell-style/filler-in-test",
                "shell-style/eval",
                "shell-style/old-arithmetic",
                "shell-style/alias-in-script",
                "shell-style/missing-local",
                "shell-style/program-for-built-in",
                "shell-style/missing-main",
                "shell-style/undescribed-function",
                "go-google/get-prefix",
                "go-google/initialism-case",
                "go-google/receiver-name",
                "go-google/repeated-package-name",
                "go-google/type-in-name",
                "go-google/underscore-in-name",
                "go-google/missing-doc-comment",
                "go-google/error-text-form",
                "go-google/error-as-value",
                "go-google/error-by-text",
                "go-google/wrapped-error-position",
                "go-google/import-for-side-effect",
                "go-google/dot-import",
                "go-google/redundant-break",
                "go-google/copied-value",
                "go-google/must-name",
                "go-google/pointer-to-small-value",
                "go-google/context-position",
                "go-google/own-context-type",
                "go-google/predictable-secret",
                "go-google/quoted-by-hand",
                "go-google/channel-direction",
                "go-google/text-built-in-loop",
                "go-google/shadowed-variable",
                "go-google/undocumented-cleanup",
                "go-google/unclear-test-message",
                "go-google/stops-at-first-failure",
                "go-google/fatal-in-goroutine",
                "go-google/unmarked-test-helper",
                "rust-style/glob-import",
                "rust-style/narrow-reference",
                "rust-style/unnamed-fields",
                "rust-style/alias-for-own-type",
                "rust-style/own-version-of-trait",
                "rust-style/handwritten-derive",
                "rust-style/missing-default",
                "rust-style/constructor-name",
                "rust-style/conversion-name",
                "rust-style/getter-name",
                "rust-style/extension-trait-name",
                "rust-style/missing-is-empty",
                "rust-style/check-then-unwrap",
                "rust-style/unexplained-unwrap",
                "rust-style/unexplained-assert",
                "rust-style/complicated-iterator-chain",
                "rust-style/chain-in-loop-head",
                "rust-style/for-each",
                "rust-style/joined-with-plus",
                "rust-style/caught-panic",
                "rust-style/ignored-poison",
                "rust-style/unexplained-unsafe",
                "rust-style/undocumented-contract",
                "rust-style/comment-repeats-name",
                "rust-style/surprising-operator",
                "rust-style/ignorable-result",
                "rust-style/needless-macro",
                "rust-style/unstable-feature",
                "rust-style/code-before-main",
                "javascript-style/default-export",
                "javascript-style/changing-export",
                "javascript-style/repeated-import",
                "javascript-style/missing-braces",
                "javascript-style/var",
                "javascript-style/several-variables",
                "javascript-style/early-declaration",
                "javascript-style/array-constructor",
                "javascript-style/property-on-array",
                "javascript-style/mixed-keys",
                "javascript-style/late-field",
                "javascript-style/prototype",
                "javascript-style/getter-with-effect",
                "javascript-style/static-container",
                "javascript-style/lost-this",
                "javascript-style/this-outside-class",
                "javascript-style/arguments-object",
                "javascript-style/optional-parameter",
                "javascript-style/joined-text",
                "javascript-style/continued-text",
                "javascript-style/leading-zero",
                "javascript-style/unfiltered-for-in",
                "javascript-style/throw-without-error",
                "javascript-style/empty-catch",
                "javascript-style/silent-fall-through",
                "javascript-style/switch-without-default",
                "javascript-style/loose-equality",
                "javascript-style/code-from-text",
                "javascript-style/wrapper-object",
                "javascript-style/changed-built-in",
                "javascript-style/unclear-name",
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
        assert_eq!(rules.len(), 15);
        assert!(rules.iter().all(|rule| rule.source == "Go"));
    }

    #[test]
    fn every_usual_mistake_has_a_source_and_is_on_by_default() {
        let on = default_packs();
        for pack in PACKS {
            let is_on = !pack.is_style || matches!(pack.key, "go-style" | "readable");
            assert_eq!(on.contains(pack.key), is_on, "{}", pack.key);
            assert!(!pack.sources.is_empty(), "{}", pack.key);
            if pack.is_style {
                continue;
            }
            for rule in pack.rules {
                let has_page = rule.source.is_some_and(|url| url.starts_with("https://"));
                assert!(has_page || pack.sources.len() == 1, "{}", rule.id);
            }
        }
    }

    #[test]
    fn a_file_gets_only_the_packs_for_its_language() {
        let rules = pack_rules(&default_packs(), &BTreeSet::new());
        let book = |path: &str| {
            let applies = |rule: &&ConfirmedRule| rule.scope.matcher().unwrap().matches(path);
            let packs = rules.iter().filter(applies).filter_map(|rule| rule.pack);
            packs.map(|from| from.pack.key).collect::<BTreeSet<_>>()
        };
        assert_eq!(
            book("a/b.go"),
            ["ai-apps", "go", "go-style", "readable"].into()
        );
        assert_eq!(book("a/b_test.go"), ["go-style"].into());
        assert_eq!(
            book("web/order.tsx"),
            ["ai-apps", "readable", "typescript"].into()
        );
        assert_eq!(book("shop/a.py"), ["ai-apps", "python", "readable"].into());
        assert_eq!(book("src/a.rs"), ["ai-apps", "readable", "rust"].into());
        assert_eq!(
            book("src/main/java/A.java"),
            ["ai-apps", "java", "readable"].into()
        );
        assert_eq!(book("bin/a.sh"), ["shell"].into());
        assert_eq!(book("db/migrations/1.sql"), ["sql"].into());
        assert_eq!(book(".github/workflows/a.yml"), ["github-workflows"].into());
        for quiet in [
            "web/order.test.tsx",
            "tests/a.py",
            "test_a.py",
            "tests/a.rs",
            "src/test/java/ATest.java",
            "README.md",
            "a.yml",
        ] {
            assert_eq!(book(quiet), BTreeSet::new(), "{quiet}");
        }
    }

    #[test]
    fn a_single_rule_can_be_left_out() {
        let off = ["go/ignored-error", "of-a-newer/version"].map(str::to_owned);
        let rules = pack_rules(&["go".to_owned()].into(), &off.into());
        assert_eq!(rules.len(), 14);
        let mut ids = rules.iter().filter_map(|rule| rule.pack);
        assert!(ids.all(|from| from.id != "go/ignored-error"));
    }
}

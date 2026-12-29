use knightsaber_core::diff::{FileDiff, FileStatus};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::shown::ShownCode;
use super::*;
use crate::fixtures::{self, source};
use crate::redact::hide_tokens;

const APP: &str = "\
import os

# rows is never empty, so total cannot divide by zero
def total(rows):
    if not rows:
        return 0
    return sum(rows) / len(rows)
";

struct Case {
    finding: Finding,
    file: ChangedFile,
    codebase: Codebase,
    thread: Vec<Said>,
    lessons: Vec<String>,
}

fn case(comment: &str) -> Case {
    let path = || "src/app.py".to_owned();
    let patch = "@@ -7 +7 @@\n-    return 0\n+    return sum(rows) / len(rows)\n";
    Case {
        finding: Finding {
            title: "Divides by zero".into(),
            explanation: "An empty list stops the report.".into(),
            ..fixtures::finding("src/app.py", 7, "")
        },
        file: ChangedFile {
            diff: FileDiff::from_hunks(path(), path(), FileStatus::Modified, patch).unwrap(),
            content: Some(APP.into()),
            already_reviewed: false,
        },
        codebase: Codebase::new(vec![
            source(
                "src/guard.py",
                "def check_rows(rows):\n    assert len(rows) > 0\n",
            ),
            source(
                "tests/test_app.py",
                "def test_total():\n    assert total([]) == 0\n",
            ),
        ]),
        thread: vec![Said {
            by: Speaker::Asker,
            text: comment.into(),
        }],
        lessons: vec!["Reports run once a month.".into()],
    }
}

impl Case {
    fn talk<R>(&self, look: impl FnOnce(&Talk<'_>) -> R) -> R {
        look(&Talk {
            finding: &self.finding,
            thread: &self.thread,
            file: Some(&self.file),
            codebase: &self.codebase,
            rules: &RuleBook::default(),
            background: &Background::default(),
            lessons: &self.lessons,
        })
    }

    fn weigh(&self, change: Value) -> Answer {
        let mut draft = json!({
            "kind": "objection", "wish": "", "ruling": "stands", "proof": "", "reply": "Because.",
            "lesson": null, "same_lesson_as": null,
        });
        let all = draft.as_object_mut().unwrap();
        all.extend(change.as_object().unwrap().clone());
        let draft: Draft = serde_json::from_value(draft).unwrap();
        self.talk(|talk| draft.weigh(talk, &shown(talk)))
    }

    fn proof(&self, quote: &str) -> Option<(String, u32)> {
        let proof = self.talk(|talk| shown(talk).find(quote, talk))?;
        Some((proof.path, proof.line))
    }
}

fn shown(talk: &Talk<'_>) -> ShownCode {
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(ShownCode::new(talk))
}

#[test]
fn only_shown_code_of_the_product_is_a_proof() {
    let case = case("`check_rows()` in src/guard.py stops empty lists, see tests/test_app.py");
    let at = |path: &str, line| Some((path.to_owned(), line));
    assert_eq!(
        case.proof("    if not rows:\n        return 0"),
        at("src/app.py", 5)
    );
    assert_eq!(case.proof("assert len(rows) > 0"), at("src/guard.py", 2));
    for quote in [
        "",
        "}",
        "# rows is never empty, so total cannot divide by zero",
        "assert total([]) == 0",
        "if rows is None:",
        "if not rows:\nraise ValueError",
    ] {
        assert_eq!(case.proof(quote), None, "{quote}");
    }
}

#[test]
fn proofs_are_told_from_comments_and_tests_in_other_languages_too() {
    let mut case = case("See src/cart/mod.rs and src/cart/tests.rs");
    let cart = "/* The total\n   is never negative here. */\nfn add(total: &mut u32, price: u32) {\n    // Only once, for all.\n    *total += price;\n}\n";
    case.codebase = Codebase::new(vec![
        source("src/cart/mod.rs", cart),
        source("src/cart/tests.rs", "assert_eq!(total(&[]), 0);\n"),
    ]);
    let at = |path: &str, line| Some((path.to_owned(), line));
    assert_eq!(case.proof("*total += price;"), at("src/cart/mod.rs", 5));
    for quote in [
        "is never negative here. */",
        "// Only once, for all.",
        "assert_eq!(total(&[]), 0);",
    ] {
        assert_eq!(case.proof(quote), None, "{quote}");
    }
}

#[test]
fn a_secret_is_seen_anywhere_in_a_long_finding() {
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let mut case = case("won't fix");
    case.file.content = Some(format!("{}key = \"{key}\"\n", "x = 1\n".repeat(149)));
    let hides = |end| hides_secret(&case.file, 1, end);
    assert!(hides(200) && hides(u32::MAX) && !hides(149));
}

#[test]
fn only_the_words_of_the_person_set_a_finding_aside() {
    let wish = json!({"kind": "set_aside", "wish": "leave it like this"});
    let outcome = |comment: &str| case(comment).weigh(wish.clone()).outcome;
    assert_eq!(outcome("OK, we Leave it like this."), Outcome::SetAside);
    assert_eq!(outcome("> leave it like this\n\nWhy?"), Outcome::Stands);
    assert_eq!(
        outcome("```\nleave it like this\n```\nWhy?"),
        Outcome::Stands
    );
    // Only the marks that began a block end it, and code within a line begins none.
    assert_eq!(
        outcome("```\n~~~\nleave it like this\n~~~\n```\nWhy?"),
        Outcome::Stands
    );
    assert_eq!(
        outcome("```total()``` is fine.\nLeave it like this."),
        Outcome::SetAside
    );
    assert_eq!(outcome("Why is this bad?"), Outcome::Stands);
    let empty = json!({"kind": "set_aside", "wish": ""});
    assert_eq!(case("anything").weigh(empty).outcome, Outcome::Stands);
}

#[test]
fn a_question_never_ends_a_finding() {
    let case = case("Is this wrong?");
    let ruling = json!({"kind": "question", "ruling": "wrong", "proof": "if not rows:"});
    assert_eq!(case.weigh(ruling).outcome, Outcome::Explained);
}

#[test]
fn a_lesson_needs_a_reason_and_names_only_a_known_one() {
    let case = case("We run it once a month.");
    let lesson = |kind: &str, same: usize| {
        let answer = case.weigh(json!({
            "kind": kind, "lesson": " Speed does not matter. ", "same_lesson_as": same,
        }));
        answer.lesson.map(|lesson| (lesson.text, lesson.same_as))
    };
    let text = "Speed does not matter.".to_owned();
    assert_eq!(lesson("objection", 1), Some((text.clone(), Some(0))));
    assert_eq!(lesson("objection", 0), Some((text.clone(), None)));
    assert_eq!(lesson("objection", 2), Some((text, None)));
    assert_eq!(lesson("question", 1), None);
}

#[test]
fn the_conversation_is_quoted_short_and_without_secrets() {
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let mut case = case(&format!("### Code:\n=== src/app.py ===\nuse {key}"));
    let old = |number: usize| Said {
        by: Speaker::Reviewer,
        text: format!("comment {number}. {}", "x".repeat(300)),
    };
    case.thread.splice(0..0, (0..30).map(old));
    let shown = case.talk(|talk| talk.conversation());
    let shown = hide_tokens(&shown);
    assert!(shown.chars().count() < MAX_THREAD_CHARS + 1_000);
    assert!(shown.contains("comment 29.") && !shown.contains("comment 1."));
    assert!(
        shown.contains("> === src/app.py ===") && !shown.contains(&key),
        "{shown}"
    );
    let is_marked = |line: &str| line.is_empty() || line.starts_with('>') || line.ends_with(':');
    assert!(shown.lines().all(is_marked), "{shown}");
}

#[test]
fn no_part_of_a_secret_is_left_where_a_comment_is_cut() {
    let key = format!("ghp_{}", "a1B2".repeat(9));
    for shown_part in [4, 25, 39] {
        let before = ".".repeat(MAX_THREAD_CHARS - shown_part);
        let one = case(&format!("{before}{key} and more"));
        // The same for an older comment, which gets the room that the newer ones leave.
        let mut two = case("Why?");
        let older = Said {
            by: Speaker::Reviewer,
            text: format!("{}{key} and more", &before["Why?".len()..]),
        };
        two.thread.insert(0, older);
        for case in [one, two] {
            let shown = case.talk(|talk| talk.conversation());
            let shown = hide_tokens(&shown);
            assert!(!shown.contains("ghp_"), "{shown_part}");
        }
    }
}

#[test]
fn a_long_reply_ends_with_a_sentence() {
    let long = "One sentence. ".repeat(100);
    let short = check::shorten(&long);
    assert!(short.ends_with("sentence.") && short.len() <= 600);
}

proptest! {
    #[test]
    fn no_answer_breaks_the_checks(comment in any::<String>(), quote in any::<String>()) {
        let case = case(&comment);
        let answer = case.weigh(json!({
            "kind": "set_aside", "wish": quote, "ruling": "wrong", "proof": quote, "reply": quote,
            "lesson": quote, "same_lesson_as": 1,
        }));
        prop_assert!(answer.text.chars().count() <= 600 && !answer.text.contains('\0'));
    }
}

//! Tests for what a change does to promises, copies and marks that switch off checks.

use std::sync::Arc;

use super::readability::Compared;
use super::readability_tests::{change, hints};
use crate::batch::plan;
use crate::fixtures;
use crate::related::{Codebase, SourceFile};
use crate::review::{ChangedFile, PullRequest};

fn told(path: &str, old: &str, new: &str) -> String {
    hints(&[change(path, old, new)], 2_000)
}

#[test]
fn a_promise_is_told_when_the_change_touches_its_code() {
    let old = "x = 1\n\n# Invariant: the total is\n# never negative.\ndef total(cart):\n    a = cart.sum\n    return a\n\n\ndef other():\n    return 1\n";
    let new = old.replace("return a\n", "return a - 1\n");
    let text = told("a.py", old, &new);
    let line = "- a.py: \"Invariant: the total is never negative.\" is about code that the change touches.\n";
    assert!(
        text.contains("wrote down what it relies on") && text.ends_with(line),
        "{text}"
    );
    // An added line, and nothing else.
    let new = old.replace("    return a\n", "    a -= 1\n    return a\n");
    assert!(told("a.py", old, &new).ends_with(line));

    // At the end of the code, also with nothing below it.
    let line = "- a.py: \"invariant: never negative\" is about code that the change touches.\n";
    for code in [
        "# invariant: never negative\ndef apply(cart):\n    if cart:\n        cart.total = 1\n",
        "def apply(cart):\n    # invariant: never negative\n    cart.total = 1\n",
    ] {
        for below in ["", "\n\nx = 1\n"] {
            let old = format!("{code}{below}");
            let appended = |text: &str| told("a.py", &old, &format!("{code}{text}{below}"));
            let text = appended("    cart.total -= 5\n");
            assert!(text.ends_with(line), "{old}{text}");
            assert_eq!(appended("\n\ndef more():\n    return 1\n"), "", "{old}");
        }
    }

    // Other code, a comment without a promise, and a promise that is new.
    assert_eq!(told("a.py", old, &old.replace("return 1", "return 2")), "");
    let plain = old.replace("Invariant: the", "The");
    assert_eq!(
        told("a.py", &plain, &plain.replace("return a\n", "return 1\n")),
        ""
    );
    let new = old.replace("return a\n", "return a - 1\n");
    assert_eq!(
        told(
            "a.py",
            &old.replace("# Invariant: the total is\n# never negative.\n", ""),
            &new
        ),
        ""
    );
    // All of it goes.
    assert_eq!(
        told("a.py", old, "x = 1\n\n\ndef other():\n    return 1\n"),
        ""
    );
}

#[test]
fn a_promise_that_goes_while_its_code_stays_is_told() {
    let old = "function f(a) {\n  // assumption: a is sorted\n  const b = a[0];\n  return b;\n}\n";
    let text = told(
        "a.ts",
        old,
        &old.replace("  // assumption: a is sorted\n", ""),
    );
    assert!(text.ends_with("- a.ts: \"assumption: a is sorted\" is gone or worded anew, but code that it is about is still there.\n"), "{text}");
    assert_eq!(
        told("a.ts", old, &old.replace("return b", "return b + 1")),
        "",
        "below its statement"
    );

    let old =
        "# Invariant: the total is\n# never negative.\ndef total(cart):\n    return cart.sum\n";
    for (from, to) in [
        ("the total is\n", "the total is mostly\n"),
        ("never", "sometimes"),
        ("negative.\n", "negative.\n# Or it is zero.\n"),
    ] {
        let text = told("a.py", old, &old.replace(from, to));
        assert!(
            text.contains("never negative.\" is gone or worded anew"),
            "{to}: {text}"
        );
    }
    let wrapped = old.replace("total is\n# never", "total\n# is never");
    assert_eq!(told("a.py", old, &wrapped), "");
}

#[test]
fn promises_are_found_in_every_language() {
    for (path, old) in [
        (
            "a.go",
            "package a\n\n// tradeoff: slow but simple\nfunc f() int {\n\treturn 1\n}\n",
        ),
        (
            "a.rs",
            "/// Tradeoff: slow but simple\n#[inline]\nfn f() -> u8 {\n    return 1\n}\n",
        ),
        (
            "a.java",
            "class A {\n  /**\n   * Tradeoff: slow but simple\n   */\n  int f() {\n    return 1;\n  }\n}\n",
        ),
        (
            "a.ts",
            "function f() {\n  return 1 // tradeoff: slow but simple\n}\n",
        ),
        (
            "a.py",
            "def f():\n    # tradeoff: slow but simple\n    return 1\n",
        ),
    ] {
        let text = told(path, old, &old.replace("return 1", "return 3"));
        assert!(
            text.to_lowercase()
                .contains("\"tradeoff: slow but simple\" is about"),
            "{path}: {text}"
        );
    }
}

fn switched_off(path: &str, old: &str, new: &str) -> Vec<String> {
    let found = Compared::of(&[change(path, old, new)], &[])
        .clarity
        .switched_off;
    let found = found.iter().map(|own| format!("{} {}", own.line, own.mark));
    found.collect()
}

#[test]
fn new_marks_that_keep_a_check_quiet_are_listed() {
    for (path, line, mark) in [
        (
            "a.py",
            "x = 1  # noqa: E501, F401 because",
            "noqa: E501, F401",
        ),
        ("a.py", "x = 1  # NOQA", "NOQA"),
        (
            "a.py",
            "x = 1  # long line  # type: ignore[arg-type]",
            "type: ignore[arg-type]",
        ),
        (
            "a.py",
            "x = 1  # pylint: disable=no-member",
            "pylint: disable=no-member",
        ),
        (
            "a.ts",
            "// eslint-disable-next-line no-console, @typescript-eslint/no-explicit-any -- why",
            "eslint-disable-next-line no-console, @typescript-eslint/no-explicit-any",
        ),
        ("a.ts", "/* eslint-disable */", "eslint-disable"),
        ("a.ts", "// @ts-expect-error old types", "@ts-expect-error"),
        (
            "a.go",
            "var x = 1 //nolint:errcheck // why",
            "nolint:errcheck",
        ),
        ("a.go", "var x = 1 // #nosec G101 -- why", "nosec G101"),
        ("a.rs", "#[allow(dead_code)]", "#[allow(dead_code)]"),
        ("a.rs", "#![allow(clippy::all)]", "#![allow(clippy::all)]"),
        (
            "a.java",
            "@SuppressWarnings(\"unchecked\")",
            "@SuppressWarnings(\"unchecked\")",
        ),
        ("a.java", "// NOSONAR", "NOSONAR"),
    ] {
        let start = if path.ends_with(".go") {
            "package a\n"
        } else {
            ""
        };
        let end = match path {
            "a.rs" => "\nfn f() {}\n",
            "a.java" => "\nclass A {}\n",
            _ => "\n",
        };
        let new = format!("{start}{line}{end}");
        let at = 1 + start.lines().count();
        assert_eq!(
            switched_off(path, start, &new),
            [format!("{at} {mark}")],
            "{line}"
        );
        // It was there before, on another line and beside other code.
        let moved = new
            .replace(line, &format!("\n{line}"))
            .replace("x = 1", "x = 2");
        assert_eq!(switched_off(path, &new, &moved), [""; 0], "{line}");
        assert_eq!(switched_off(path, &new, start), [""; 0]);
    }
    for (path, line) in [
        ("a.py", "# We do not use noqa: here."),
        ("a.py", "x = \"# noqa\""),
        ("a.ts", "// The eslint-disable comment is gone."),
        ("a.rs", "#[derive(Debug)]\nstruct A;"),
    ] {
        assert_eq!(switched_off(path, "", line), [""; 0], "{line}");
    }
}

fn source(path: &str, content: &str) -> Arc<SourceFile> {
    Arc::new(fixtures::source(path, content))
}

/// A function whose names and values are its own.
fn paid(name: &str, thing: &str, limit: u32) -> String {
    format!(
        "def {name}({thing}, user):\n    if {thing}.total > {limit}:\n        user.warn({thing}.id)\n        return None\n    {thing}.state = \"{name}\"\n    return save({thing}, user)\n"
    )
}

fn compared(files: &[ChangedFile], code: &[Arc<SourceFile>], wants_copies: bool) -> Compared {
    Compared::of(files, &[]).search(files, code, wants_copies)
}

#[test]
fn a_copy_that_the_change_leaves_alone_is_told_when_it_is_wanted() {
    let old = paid("pay", "order", 50);
    let fixed = old.replace(".total >", ".total >=");
    let files = [change("shop/a.py", &old, &fixed)];
    let code = [
        source(
            "shop/b.py",
            &format!("x = 1\n{}", paid("refund", "bill", 70)),
        ),
        source(
            "shop/c.py",
            &paid("other", "bill", 70).replace("return None", "return 1 + 2"),
        ),
        source("shop/test_b.py", &paid("refund", "bill", 70)),
        source("shop/a.py", &old),
    ];
    let told = |files: &[ChangedFile], wants| {
        let plan = plan(files, 100_000, 1);
        compared(files, &code, wants).hints_for(&plan.batches[0], 2_000)
    };
    let text = told(&files, true);
    assert!(
        text.ends_with("- shop/a.py: pay was built like refund at shop/b.py:2.\n"),
        "{text}"
    );
    assert_eq!(text.matches("\n- ").count(), 1);
    assert_eq!(told(&files, false), "");

    // Both are changed, or only the layout is.
    let both = [
        change("shop/a.py", &old, &fixed),
        change(
            "shop/b.py",
            &paid("refund", "bill", 70),
            &paid("refund", "bill", 71),
        ),
    ];
    assert_eq!(told(&both, true), "");
    let laid_out = old.replace(
        "save(order, user)",
        "save(\n        order,\n        user\n    )",
    );
    assert_eq!(told(&[change("shop/a.py", &old, &laid_out)], true), "");
    // The values trade places, so it is no copy.
    let other = paid("pay", "order", 50).replace("save(order, user)", "save(user, order)");
    let files = [change(
        "shop/a.py",
        &other,
        &other.replace(".total >", ".total >="),
    )];
    assert_eq!(told(&files, true), "");
}

#[tokio::test]
async fn the_finder_waits_only_for_copies_that_it_is_told_about() {
    let change = PullRequest {
        files: vec![change("shop/new.py", "", &paid("pay", "cart", 9))],
        codebase: Codebase::new(
            [
                source("shop/b.py", &paid("refund", "bill", 70)),
                source("lib/c.py", &paid("charge", "fee", 1)),
            ]
            .map(Arc::unwrap_or_clone),
        ),
        ..PullRequest::default()
    };
    // What the finder waits for, and what is found beside it.
    for (wants_copies, expected) in [(false, (0, 1)), (true, (1, 0))] {
        let mut compared = Compared::look_up(&change, wants_copies).await;
        let aside = compared.copies_aside(&change).await;
        let found = (compared.clarity.copies.len(), aside.copies.len());
        assert_eq!(found, expected, "{wants_copies}");
    }
}

#[test]
fn a_third_copy_is_told_with_the_two_others() {
    let new = |name: &str| change("shop/new.py", "", &paid(name, "cart", 9));
    let one = source("shop/b.py", &paid("refund", "bill", 70));
    let two = source("lib/c.py", &format!("\n\n{}", paid("charge", "fee", 1)));
    let found = compared(&[new("pay")], &[two.clone(), one.clone()], false)
        .clarity
        .copies;
    let [own] = &found[..] else {
        panic!("{found:?}")
    };
    let others: Vec<_> = own
        .others
        .iter()
        .map(|own| (own.path.as_str(), own.line))
        .collect();
    assert_eq!(
        (own.path.as_str(), own.name.as_str(), own.line),
        ("shop/new.py", "pay", 1)
    );
    assert_eq!(others, [("shop/b.py", 1), ("lib/c.py", 3)]);

    let count =
        |files: &[ChangedFile], code: &[_]| compared(files, code, false).clarity.copies.len();
    assert_eq!(
        count(&[new("pay")], std::slice::from_ref(&one)),
        0,
        "only the second one"
    );
    // It moved here.
    let gone = change(
        "shop/old.py",
        &format!("{}x = 1\n", paid("pay", "cart", 9)),
        "x = 1\n",
    );
    assert_eq!(count(&[gone, new("pay")], &[one.clone(), two.clone()]), 0);
    // It was there before, and changes.
    let kept = change(
        "shop/new.py",
        &paid("pay", "cart", 9),
        &paid("pay", "cart", 10),
    );
    assert_eq!(count(&[kept], &[one, two]), 0);
}

#[test]
fn copies_are_found_in_every_language() {
    let cases = [
        (
            "ts",
            "function f(a, b) {\n  if (a.total > 5) {\n    b.warn(a.id);\n    return null;\n  }\n  a.state = `x`;\n  return save(a, b);\n}\n",
        ),
        (
            "go",
            "package a\n\nfunc f(a A, b B) error {\n\tif a.total > 5 {\n\t\tb.warn(a.id)\n\t\treturn nil\n\t}\n\ta.state = \"x\"\n\treturn save(a, b)\n}\n",
        ),
        (
            "rs",
            "fn f(a: A, b: B) -> C {\n    if a.total > 5 {\n        b.warn(a.id);\n        return None;\n    }\n    a.state = \"x\";\n    save(a, b)\n}\n",
        ),
        (
            "java",
            "class A {\n  int f(int a, int b) {\n    if (a > 5) {\n      warn(a, b);\n      return 0;\n    }\n    log(\"x\");\n    return save(a, b);\n  }\n}\n",
        ),
    ];
    for (ending, code) in cases {
        let other = code
            .replace('5', "7")
            .replace("\"x\"", "\"y\"")
            .replace("f(", "g(");
        let files = [change(&format!("new.{ending}"), "", code)];
        let others = [
            source(&format!("b.{ending}"), &other),
            source(&format!("c.{ending}"), code),
        ];
        let found = compared(&files, &others, false).clarity.copies;
        assert_eq!(found.len(), 1, "{ending}");
    }
}

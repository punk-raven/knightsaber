use knightsaber_core::diff::parse;

use super::*;
use crate::batch::plan;
use crate::related::Codebase;

/// Makes the change from both versions of each file. An empty version means that it is not there.
pub(super) fn change(files: &[(&str, &str, &str)], others: &[(&str, &str)]) -> PullRequest {
    let mut pull_request = PullRequest::default();
    let mut sources = Vec::new();
    for (path, old, new) in files {
        let side = |mark: char, text: &str| -> String {
            text.lines().map(|line| format!("{mark}{line}\n")).collect()
        };
        let (count_old, count_new) = (old.lines().count(), new.lines().count());
        let kind = if new.is_empty() {
            "deleted file mode 100644\n"
        } else {
            ""
        };
        let text = format!(
            "diff --git a/{path} b/{path}\n{kind}--- a/{path}\n+++ b/{path}\n@@ -1,{count_old} +1,{count_new} @@\n{}{}",
            side('-', old),
            side('+', new)
        );
        let diff = parse(&text).unwrap().remove(0);
        if new.is_empty() {
            pull_request.skipped.push(diff.into());
            continue;
        }
        sources.push((*path, *new));
        pull_request.files.push(ChangedFile {
            diff,
            content: Some((*new).to_owned()),
            already_reviewed: false,
        });
    }
    let all = sources.iter().chain(others);
    pull_request.codebase = Codebase::new(all.map(|(path, content)| SourceFile {
        path: (*path).to_owned(),
        content: (*content).to_owned(),
    }));
    pull_request
}

/// The heading of each place that is shown, in their order.
pub(super) fn shown(pull_request: &PullRequest) -> Vec<String> {
    let plan = plan(&pull_request.files, 100_000, 1);
    let text = Callers::find(pull_request).list_for(&plan.batches[0], 100_000);
    let heads = text.lines().filter_map(|line| line.strip_prefix("=== "));
    heads
        .map(|head| head.trim_end_matches(" ===").to_owned())
        .collect()
}

const OLD: &str = "def total(price):\n    return price\n";
const NEW: &str = "def total(price, tax):\n    return price * tax\n";

#[test]
fn only_what_an_import_leads_to_is_shown() {
    let others = [
        ("app.py", "from shop.cart import total as add\nadd(1)\n"),
        ("bill.py", "import shop.cart\nshop.cart.total(1)\n"),
        ("other.py", "def total(a):\n    return a\n\ntotal(1)\n"),
        ("user.py", "from other import total\ntotal(1)\n"),
        ("page.ts", "total(1);\n"),
    ];
    let found = shown(&change(&[("shop/cart.py", OLD, NEW)], &others));
    assert_eq!(found, ["app.py (uses total)", "bill.py (uses total)"]);
}

#[test]
fn names_are_followed_through_files_that_pass_them_on() {
    let old = "export function Pick() { return 1; }\nexport default Pick;\n";
    let new = "export function Pick() { return 2; }\nexport default Pick;\n";
    let others = [
        (
            "ui/index.ts",
            "export * from './pick';\nexport { default as Choose } from './pick';\n",
        ),
        (
            "app/a.tsx",
            "import { Pick } from '@acme/ui';\nconst Wide = styled(Pick)``;\nexport const A = () => <Wide />;\n",
        ),
        (
            "app/b.tsx",
            "import { Choose } from '../ui';\nexport const B = () => <Choose />;\n",
        ),
        (
            "app/c.js",
            "const { Pick: P } = require('../ui/pick');\nP();\n",
        ),
        (
            "app/d.tsx",
            "import { Pick } from 'elsewhere';\nexport const D = () => <Pick />;\n",
        ),
    ];
    let found = shown(&change(&[("ui/pick.ts", old, new)], &others));
    let expected = [
        "app/a.tsx (uses Pick in A)",
        "app/b.tsx (uses Pick in B)",
        "app/c.js (uses Pick)",
    ];
    assert_eq!(found, expected);
}

#[test]
fn another_name_is_followed_into_files_that_also_have_the_first_one() {
    let old = "export function Pick() { return 1; }\n";
    let new = "export function Pick() { return 2; }\n";
    let others = [
        ("ui/index.ts", "export { Pick as Choose } from './pick';\n"),
        (
            "app/a.tsx",
            "import { Choose } from '../ui';\n// Pick one.\nexport const A = () => <Choose />;\n",
        ),
        (
            "app/b.tsx",
            "import { Choose } from '../ui';\nimport { Pick } from '../ui/pick';\n\
             export const B = () => <Pick />;\n\n\n\n\n\n\n\n\n\
             export const C = () => <Choose />;\n",
        ),
    ];
    let found = shown(&change(&[("ui/pick.ts", old, new)], &others));
    let expected = [
        "app/a.tsx (uses Pick in A)",
        "app/b.tsx (uses Pick in B)",
        "app/b.tsx (uses Pick in C)",
    ];
    assert_eq!(found, expected);
}

#[test]
fn methods_are_told_apart_by_what_else_the_file_names() {
    let class = |body: &str| format!("class Cart:\n    def total(self):\n        return {body}\n");
    let others = [
        (
            "big.py",
            "from cart import Cart\n\nclass Big(Cart):\n    def total(self):\n        return 9\n",
        ),
        (
            "till.py",
            "from cart import Cart\n\ndef pay(own: Cart):\n    return own.total()\n",
        ),
        (
            "sum.py",
            "class Sum:\n    def total(self):\n        return 1\n\n    def show(self):\n        return self.total()\n",
        ),
        ("far.py", "def far(rows):\n    return rows.total()\n"),
    ];
    let found = shown(&change(&[("cart.py", &class("1"), &class("2"))], &others));
    let expected = [
        "big.py (overrides Cart.total in Big.total)",
        "till.py (may use Cart.total in pay)",
    ];
    assert_eq!(found, expected);
}

#[test]
fn an_overload_is_no_use_of_its_function() {
    let old = "export function total(a: string): number;\nexport function total(a: number): number;\nexport function total(a: boolean): number;\nexport function total(a: any) {\n  return 1;\n}\n\nexport function bill() {\n  return total(1);\n}\n";
    let new = old.replace("return 1;", "return 2;");
    let others = [("app.ts", "import { total } from './cart';\ntotal(1);\n")];
    let mut pull_request = change(&[], &others);
    // Only the changed line is shown anyway.
    let diff = "diff --git a/cart.ts b/cart.ts\n--- a/cart.ts\n+++ b/cart.ts\n@@ -5 +5 @@\n-  return 1;\n+  return 2;\n";
    pull_request.codebase = Codebase::new([
        crate::fixtures::source("cart.ts", &new),
        crate::fixtures::source("app.ts", others[0].1),
    ]);
    pull_request.files.push(ChangedFile {
        diff: parse(diff).unwrap().remove(0),
        content: Some(new),
        already_reviewed: false,
    });
    let found = shown(&pull_request);
    assert!(
        !found
            .iter()
            .any(|head| head.contains("uses total in total")),
        "{found:?}"
    );
    assert!(
        found.contains(&"app.ts (uses total)".to_owned()),
        "{found:?}"
    );
}

#[test]
fn the_changed_words_of_a_setter_are_known() {
    let old = "class A:\n    @property\n    def x(self):\n        return 1\n\n    @x.setter\n    def x(self, value):\n        self.old = value\n";
    let diff = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -8 +8 @@\n-        self.old = value\n+        self.fresh = value\n";
    let diff = parse(diff).unwrap().remove(0);
    let new = old.replace("old", "fresh");
    let found = altered(&diff, old, &new, Instant::now() + MAX_TIME).unwrap();
    let own = found.iter().find(|own| own.name == "x").unwrap();
    assert!(own.words.contains("fresh"), "{own:?}");
}

#[test]
fn subclasses_come_before_other_uses_of_a_class() {
    let old = "class Note:\n    id = 1\n";
    let new = "class Note:\n    id = 1\n\n    def __eq__(self, other):\n        return True\n";
    let others = [
        ("a.py", "from note import Note\nNote()\n"),
        (
            "b.py",
            "from note import Note\n\nclass Gone(Note):\n    pass\n",
        ),
    ];
    let found = shown(&change(&[("note.py", old, new)], &others));
    assert_eq!(found, ["b.py (extends Note in Gone)", "a.py (uses Note)"]);
}

#[test]
fn who_still_imports_what_is_gone_is_shown_unless_it_only_moved() {
    let moved = "export { load } from './load';\n";
    let files = [
        ("web/old.ts", "export const useOld = () => 1;\n", ""),
        (
            "web/data.ts",
            "export function load() { return 1; }\n",
            moved,
        ),
        (
            "web/load.ts",
            "export const x = 1;\n",
            "export function load() { return 1; }\nexport const x = 1;\n",
        ),
    ];
    let others = [
        (
            "web/page.tsx",
            "import { useOld } from './old';\nuseOld();\n",
        ),
        ("web/list.tsx", "import { load } from './data';\nload();\n"),
    ];
    assert_eq!(
        shown(&change(&files, &others)),
        ["web/page.tsx (uses useOld)"]
    );
}

#[test]
fn comments_and_spaces_change_nothing() {
    let new = "def total(\n    price,\n):\n    \"\"\"Adds up.\"\"\"\n    # Same as before.\n    return price\n";
    let others = [("app.py", "from cart import total\ntotal(1)\n")];
    assert_eq!(shown(&change(&[("cart.py", OLD, new)], &others)), [""; 0]);
}

#[test]
fn text_over_several_lines_is_the_same_with_windows_line_ends() {
    let load =
        "\ndef load(run):\n    text = \"\"\"\n    select 1\n    \"\"\"\n    return run(text)\n";
    let content = format!("{NEW}{load}").replace('\n', "\r\n");
    let side = |mark: char, text: &str| -> String {
        text.lines()
            .map(|line| format!("{mark}{line}\r\n"))
            .collect()
    };
    let diff = format!(
        "diff --git a/cart.py b/cart.py\n--- a/cart.py\n+++ b/cart.py\n@@ -1,2 +1,2 @@\n{}{}",
        side('-', OLD),
        side('+', NEW)
    );
    let others = [
        ("cart.py", content.as_str()),
        ("a.py", "from cart import total\ntotal(1)\n"),
        ("b.py", "from cart import load\nload(run)\n"),
    ];
    let mut pull_request = change(&[], &others);
    pull_request.files.push(ChangedFile {
        diff: parse(&diff).unwrap().remove(0),
        content: Some(content.clone()),
        already_reviewed: false,
    });
    assert_eq!(shown(&pull_request), ["a.py (uses total)"]);
}

#[test]
fn code_that_cannot_be_read_is_left_out_and_harms_nothing() {
    let deep = format!(
        "from cart import total\nx = {}1{}\ntotal(1)\n",
        "(".repeat(50_000),
        ")".repeat(50_000)
    );
    let huge = format!(
        "from cart import total\ntotal(1)\n#{}",
        "x".repeat(600 << 10)
    );
    let others = [
        (
            "broken.py",
            "from cart import total\ndef ((( \x00 class :\ntotal(1)\n",
        ),
        ("deep.py", deep.as_str()),
        ("circle.py", "from circle import total\ntotal(1)\n"),
        ("huge.py", huge.as_str()),
        ("sure.py", "from cart import total\ntotal(1)\n"),
    ];
    let found = shown(&change(&[("cart.py", OLD, NEW)], &others));
    assert!(
        found.contains(&"sure.py (uses total)".to_owned()),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|head| head.starts_with("huge") || head.starts_with("circle"))
    );
}

#[test]
fn thousands_of_uses_on_one_line_do_not_hold_up_a_review() {
    let old = "class Cart:\n    def add(self, price):\n        return price\n\ndef total(price):\n    return price\n";
    let new = old.replace("price)", "price, tax)");
    let gap = "\n".repeat(10);
    let many = |start: &str, one: &str, end: &str| {
        let uses = one.repeat(3_000);
        format!("{start}x = [{uses}]\n{gap}{end}\n")
    };
    let import = "from cart import Cart, total\n";
    let made = format!("{import}rate = total(1)\n");
    let others = [
        ("call.py", many(import, "total(1), ", "total(2)")),
        ("constant.py", many(&made, "rate, ", "y = rate")),
        ("method.py", many(import, "cart.add(1), ", "cart.add(2)")),
    ];
    let others: Vec<_> = others.iter().map(|(path, own)| (*path, &**own)).collect();
    let start = Instant::now();
    let found = shown(&change(&[("cart.py", old, &new)], &others));
    // Reading the lines around each of the uses takes minutes.
    assert!(start.elapsed() < MAX_TIME, "{:?}", start.elapsed());
    for wanted in [
        "call.py (uses total)",
        "constant.py (uses total in y)",
        "method.py (uses Cart.add)",
    ] {
        assert!(found.iter().any(|head| head == wanted), "{found:?}");
    }
}

#[test]
fn reading_stops_when_the_time_is_over() {
    let over = Instant::now();
    let long = "x = 1\n".repeat(20_000);
    assert!(read("a.py", &long, over).is_none());
}

#[test]
fn a_host_can_leave_out_files_without_the_names() {
    let pull_request = change(&[("shop/cart.py", OLD, NEW)], &[]);
    let has_use = ChangedNames::of(&pull_request.files, &pull_request.skipped).filter();
    assert!(has_use("a.py", "total(1)") && has_use("b.py", "from shop.cart import *"));
    assert!(!has_use("a.py", "print(1)") && !has_use("a.md", "total"));
    assert!(!has_use("a.py", "subtotal(1)") && !has_use("a.py", "# The cart is full."));
    assert!(has_use("a.ts", "import {\n  Any,\n} from '../shop/cart';"));
    let nothing = ChangedNames::default().filter();
    assert!(!nothing("a.py", "total(1)"));
}

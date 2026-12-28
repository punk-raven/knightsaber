use std::time::{Duration, Instant};

use knightsaber_core::diff::parse;

use super::numbers::{Numbers, measure};
use super::readability::{Compared, Crossing, HarderFunction, Measure};
use crate::batch::plan;
use crate::review::{ChangedFile, SkippedFile};

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// The numbers of the function `name`.
fn numbers(path: &str, content: &str, name: &str) -> Numbers {
    let measured = measure(path, content, later()).unwrap();
    assert!(!measured.has_errors, "{content}");
    let mut own = measured.functions.iter();
    let own = own.find(|own| own.name == name);
    own.unwrap_or_else(|| panic!("no {name} in {content}"))
        .numbers
}

/// Complexity and nesting of a function `f` with this body.
fn python(body: &str) -> (u32, u32) {
    let body = body.replace('\n', "\n    ");
    let own = numbers("a.py", &format!("def f(a, b, c, d):\n    {body}\n"), "f");
    (own.complexity, own.nesting)
}

/// The same for TypeScript and JavaScript, which have to agree.
fn script(body: &str) -> (u32, u32) {
    let all = ["a.ts", "a.tsx", "a.js", "a.jsx", "a.mjs"].map(|path| {
        let own = numbers(
            path,
            &format!("function f(a, b, c, d) {{\n{body}\n}}\n"),
            "f",
        );
        (own.complexity, own.nesting)
    });
    assert!(all.iter().all(|own| *own == all[0]), "{all:?}");
    all[0]
}

/// A change from one text to the other, with all of the file as context.
fn moved(old_path: &str, path: &str, old: &str, new: &str) -> ChangedFile {
    let (before, after): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let pairs = before.iter().zip(&after);
    let start = pairs.take_while(|(one, other)| one == other).count();
    let pairs = before[start..]
        .iter()
        .rev()
        .zip(after[start..].iter().rev());
    let end = pairs.take_while(|(one, other)| one == other).count();
    let part = |lines: &[&str], sign: &str| -> String {
        lines.iter().map(|line| format!("{sign}{line}\n")).collect()
    };
    let diff = format!(
        "diff --git a/{old_path} b/{path}\n--- a/{old_path}\n+++ b/{path}\n@@ -1,{} +1,{} @@\n{}{}{}{}",
        before.len(),
        after.len(),
        part(&before[..start], " "),
        part(&before[start..before.len() - end], "-"),
        part(&after[start..after.len() - end], "+"),
        part(&after[after.len() - end..], " "),
    );
    ChangedFile {
        diff: parse(&diff).unwrap().remove(0),
        content: Some(new.into()),
        already_reviewed: false,
    }
}

pub(super) fn change(path: &str, old: &str, new: &str) -> ChangedFile {
    moved(path, path, old, new)
}

/// Every crossing as `path name measure before after`.
fn harder(files: &[ChangedFile]) -> Vec<String> {
    let found = Compared::of(files, &[]).clarity.harder;
    let lines = found.iter().flat_map(|own| {
        own.crossings.iter().map(move |crossing| {
            let before = crossing.before.map_or("new".into(), |own| own.to_string());
            let measure = format!("{:?}", crossing.measure).to_lowercase();
            format!(
                "{} {} {measure} {before} {}",
                own.path, own.name, crossing.after
            )
        })
    });
    lines.collect()
}

pub(super) fn hints(files: &[ChangedFile], room: usize) -> String {
    let compared = Compared::of(files, &[]);
    let plan = plan(files, 100_000, 1);
    compared.hints_for(&plan.batches[0], room)
}

/// `count` conditions in a row.
fn ifs(count: usize) -> String {
    let line = |at| format!("    if a == {at}:\n        print({at})\n");
    (0..count).map(line).collect()
}

#[test]
fn each_break_in_the_flow_counts_more_when_it_is_nested() {
    assert_eq!(python("return a"), (0, 0));
    assert_eq!(python("if a:\n    b()"), (1, 1));
    assert_eq!(
        python("for x in a:\n    if x:\n        while b:\n            c()"),
        (6, 3)
    );
    assert_eq!(python("if a:\n    b()\nif b:\n    c()"), (2, 1));
    assert_eq!(python("return a if b else c"), (1, 1));
    assert_eq!(
        python("return a if (b if c else d) else c"),
        (2, 1),
        "in the condition"
    );
    assert_eq!(python("return (a if b else c) if d else c"), (3, 2));

    assert_eq!(script("return a"), (0, 0));
    assert_eq!(script("if (a) b()"), (1, 1));
    assert_eq!(
        script("for (const x of a) { if (x) { while (b) c() } }"),
        (6, 3)
    );
    assert_eq!(
        script("for (let i = 0; i < a; i++) { do { b() } while (c) }"),
        (3, 2)
    );
    assert_eq!(script("for (const x in a) b()"), (1, 1));
    assert_eq!(script("return a ? b : c"), (1, 1));
    assert_eq!(
        script("return (a ? b : c) ? c : d"),
        (2, 1),
        "in the condition"
    );
    assert_eq!(script("return a ? (b ? c : d) : c"), (3, 2));
}

#[test]
fn an_else_if_is_not_nested_deeper() {
    assert_eq!(
        python("if a:\n    b()\nelif b:\n    c()\nelif c:\n    d()\nelse:\n    a()"),
        (4, 1)
    );
    assert_eq!(
        python("if a:\n    b()\nelse:\n    if b:\n        c()"),
        (4, 2)
    );
    assert_eq!(python("for x in a:\n    b()\nelse:\n    c()"), (2, 1));

    assert_eq!(
        script("if (a) { b() } else if (b) { c() } /* x */ else if (c) { d() } else { a() }"),
        (4, 1)
    );
    assert_eq!(script("if (a) { b() } else { if (b) { c() } }"), (4, 2));
}

#[test]
fn a_run_of_the_same_logical_operator_counts_once() {
    assert_eq!(python("return a and b and c"), (1, 0));
    assert_eq!(python("return a and (b and c)"), (1, 0));
    assert_eq!(python("return a and b or c"), (2, 0));
    assert_eq!(python("return a and b or c and d"), (3, 0));
    assert_eq!(python("return a and not (b and c)"), (2, 0));
    assert_eq!(python("return a + b"), (0, 0));

    assert_eq!(script("return a && b && c"), (1, 0));
    assert_eq!(script("return a && (b && c)"), (1, 0));
    assert_eq!(script("return a && b || c"), (2, 0));
    assert_eq!(script("return a && b || c && d"), (3, 0));
    assert_eq!(script("return a && !(b && c)"), (2, 0));
    assert_eq!(
        script("return (a + b) ?? c"),
        (0, 0),
        "a value for nothing is no decision"
    );
}

#[test]
fn handlers_count_but_not_what_goes_straight_on() {
    assert_eq!(
        python(
            "try:\n    a()\nexcept A:\n    b()\nexcept (B, C) as e:\n    c()\nelse:\n    d()\nfinally:\n    e()"
        ),
        (2, 1)
    );
    assert_eq!(python("with a as x:\n    if x:\n        b()"), (1, 1));
    assert_eq!(
        script("try { a() } catch (e) { if (e) b() } finally { c() }"),
        (3, 2)
    );
    assert_eq!(
        script("for (const x of a) { if (x) break; continue }"),
        (3, 2)
    );
    assert_eq!(script("out: for (const x of a) { break out }"), (2, 1));
}

#[test]
fn a_match_or_switch_counts_once_whatever_the_number_of_cases() {
    assert_eq!(
        python(
            "match a:\n    case 1:\n        b()\n    case 2:\n        c()\n    case _:\n        d()"
        ),
        (1, 1)
    );
    assert_eq!(
        python("match a:\n    case x if x > 1:\n        if b:\n            c()"),
        (4, 2)
    );
    assert_eq!(
        script("switch (a) { case 1: b(); break; case 2: c(); default: d() }"),
        (1, 1)
    );
    assert_eq!(script("switch (a) { case 1: if (b) c() }"), (3, 2));
}

#[test]
fn a_comprehension_is_a_loop() {
    assert_eq!(python("return [x for x in a]"), (1, 1));
    assert_eq!(
        python("return {x: y for x in a for y in x if y if x}"),
        (4, 1)
    );
    assert_eq!(python("return {x for x in a}"), (1, 1));
    assert_eq!(python("return sum(x if x else 0 for x in a)"), (3, 2));
}

#[test]
fn a_function_without_a_name_counts_for_the_one_around_it() {
    assert_eq!(
        python("return sorted(a, key=lambda x: x if x else 0)"),
        (2, 2)
    );
    assert_eq!(script("return a.map(x => x ? 1 : 0)"), (2, 2));
    assert_eq!(
        script("return a.map(function (x) { return x ? 1 : 0 })"),
        (2, 2)
    );
}

#[test]
fn functions_with_a_name_are_measured_by_themselves() {
    let code = "class Cart:\n    def total(self, x):\n        def inner(y):\n            if y:\n                pass\n        return [x for x in x]\n\n    pick = lambda self, x: x if x else 0\n";
    let all = measure("a.py", code, later()).unwrap().functions;
    let mut all: Vec<_> = all
        .iter()
        .map(|own| {
            (
                own.owner,
                own.name,
                own.numbers.complexity,
                own.numbers.block,
            )
        })
        .collect();
    all.sort_unstable();
    let expected = [
        ("Cart", "pick", 1, 0),
        ("Cart", "total", 1, 1),
        ("total", "inner", 1, 1),
    ];
    assert_eq!(all, expected);

    let code = "class Cart { total(x) { const inner = (y) => { if (y) y() }; return x ? 1 : 0 } pick = (x) => x && 1; #own() {} [odd]() { if (a) b() } }
        const api = { load: async () => { if (a) b() }, save() { if (a) b() } };
        exports.old = function () { if (a) b() };
        export default function () { if (a) b() }
        const Page = memo(forwardRef((props) => { if (a) b() }));
        run(() => { if (a) b() });";
    let all = measure("a.jsx", code, later()).unwrap();
    assert!(!all.has_errors);
    let mut all: Vec<_> = all
        .functions
        .iter()
        .map(|own| (own.owner, own.name, own.numbers.complexity))
        .collect();
    all.sort_unstable();
    let expected = [
        ("", "Page", 1),
        ("", "default", 1),
        ("", "load", 1),
        ("", "old", 1),
        ("", "save", 1),
        ("Cart", "#own", 0),
        ("Cart", "pick", 1),
        ("Cart", "total", 1),
        ("total", "inner", 1),
    ];
    assert_eq!(all, expected);
}

#[test]
fn parameters_are_what_a_call_can_give() {
    let count = |path, code: &str| numbers(path, code, "f").parameters;
    assert_eq!(
        count(
            "a.py",
            "class A:\n    def f(self, a, /, b: int, *, c=1, **d):\n        pass\n"
        ),
        4
    );
    assert_eq!(
        count(
            "a.py",
            "class A:\n    def f(cls, *args: int):\n        pass\n"
        ),
        1
    );
    assert_eq!(count("a.py", "f = lambda a, b: a\n"), 2);
    assert_eq!(
        count(
            "a.ts",
            "function f(this: A, a: B, b?: C, { c, d }: D, ...e: F[]) {}"
        ),
        4
    );
    assert_eq!(count("a.js", "const f = a => a"), 1);
    assert_eq!(count("a.js", "const f = (a, b = 1) => a"), 2);
    assert_eq!(
        count("a.ts", "class A { f(private a: B, c /* d */) {} }"),
        2
    );
}

/// Complexity and nesting of a function `f` with this body, and the statements of its longest block.
fn typed(path: &str, body: &str) -> (u32, u32, u32) {
    let content = match path.rsplit_once('.').unwrap().1 {
        "go" => format!("package a\n\nfunc f() error {{\n{body}\n}}\n"),
        "rs" => format!("fn f() {{\n{body}\n}}\n"),
        _ => format!("class A {{ void f() {{\n{body}\n}} }}\n"),
    };
    let own = numbers(path, &content, "f");
    (own.complexity, own.nesting, own.block)
}

#[test]
fn go_rust_and_java_count_like_the_others() {
    for (go, rust, java, wanted) in [
        ("x()", "x();", "x();", (0, 0, 1)),
        (
            "if a { x() }",
            "if a { x(); }",
            "if (a) { x(); }",
            (1, 1, 1),
        ),
        (
            "if a { x() } else if b { y() } else { z() }",
            "if a { x(); } else if b { y(); } else { z(); }",
            "if (a) { x(); } else if (b) { y(); } else { z(); }",
            (3, 1, 1),
        ),
        (
            "if a { x() } else { if b { y() }; z() }",
            "if a { x(); } else { if b { y(); } z(); }",
            "if (a) { x(); } else { if (b) { y(); } z(); }",
            (4, 2, 2),
        ),
        (
            "for _, a := range all { for a { if b && c && d || e { x() } } }",
            "for a in all { while a { if b && c && d || e { x(); } } }",
            "for (A a : all) { while (a) { if (b && c && d || e) { x(); } } }",
            (8, 3, 1),
        ),
        (
            "switch a { case 1: if b { x() }\ncase 2: y(); z(); w() }",
            "match a { 1 => if b { x() }, _ => { y(); z(); w(); } }",
            "switch (a) { case 1: if (b) { x(); } case 2: y(); z(); w(); }",
            (3, 2, 3),
        ),
        (
            "all: for a { for { break all }; continue }",
            "'all: loop { loop { break 'all; } continue; }",
            "all: while (a) { while (b) { break all; } continue; }",
            (4, 2, 2),
        ),
        (
            "x(func() { if a { y() } })",
            "x(|| { if a { y(); } });",
            "x(() -> { if (a) { y(); } });",
            (2, 2, 1),
        ),
    ] {
        for (path, body) in [("a.go", go), ("a.rs", rust), ("A.java", java)] {
            assert_eq!(typed(path, body), wanted, "{path}: {body}");
        }
    }
    let select = "for { select { case <-a: x()\ndefault: if b { y() } } }";
    assert_eq!(typed("a.go", select), (6, 3, 1));
    let caught = "try { x(); } catch (E e) { if (a) { y(); } } finally { z(); }";
    assert_eq!(typed("A.java", caught), (3, 2, 1));
    // The value of a loop is no jump.
    assert_eq!(typed("a.rs", "let a = loop { break x; };"), (1, 1, 1));
}

#[test]
fn handing_on_an_error_in_go_costs_nothing() {
    let quiet = "a, err := x()\nif err != nil { return err }\nreturn y(a)";
    assert_eq!(typed("a.go", quiet), (0, 0, 2));
    let wrapped = "readErr := x()\nif readErr != nil {\n\treturn fmt.Errorf(\"x: %w\", readErr)\n}";
    assert_eq!(typed("a.go", wrapped), (0, 0, 1));
    for other in [
        "if err != nil { log(err); return err }",
        "if err != nil { return err } else { x() }",
        "if user != nil { return nil }",
        "if err != nil && a { return err }",
        "if err != nil { x() }",
    ] {
        assert!(typed("a.go", other).0 > 0, "{other}");
    }
}

#[test]
fn a_method_of_a_typed_language_belongs_to_its_type() {
    let owners = |path: &str, content: &str| -> Vec<String> {
        let measured = measure(path, content, later()).unwrap();
        assert!(!measured.has_errors, "{content}");
        let own = measured.functions.iter();
        let mut own: Vec<_> = own
            .map(|own| format!("{}.{} {}", own.owner, own.name, own.numbers.parameters))
            .collect();
        own.sort();
        own
    };
    let go = "package a\nfunc (c *Cart[T]) Add(a, b int, rest ...string) {}\nfunc Free(int, string) {}\n";
    assert_eq!(owners("a.go", go), [".Free 2", "Cart.Add 3"]);
    let rust = "impl<T> Show for Cart<T> { fn show(&self, a: u8) {} }\nimpl Cart { fn new() {} }\n\
                #[cfg(test)]\nmod tests { fn helper() {} }\nmod inner { fn free() {} }\n";
    let found = owners("a.rs", rust);
    assert_eq!(found, ["Cart.new 0", "Cart.show 1", "inner.free 0"]);
    let java = "class Cart { Cart(int a) {} void add(Item i, int... n) { class In { void x() {} } } }\n\
                record P(int a) { P { } }\ninterface I { void run(int a); }\n";
    let found = owners("A.java", java);
    assert_eq!(
        found,
        ["Cart.Cart 1", "Cart.add 2", "I.run 1", "In.x 0", "P.P 0"]
    );
}

#[test]
fn two_traits_of_a_rust_type_can_have_a_method_of_the_same_name() {
    let body = |ifs: usize| "if a { x(); }\n".repeat(ifs);
    let file = |one: usize, two: usize| {
        format!(
            "impl A for S {{\nfn go(&self) {{\n{}}}\n}}\nimpl B for S {{\nfn go(&self) {{\n{}}}\n}}\n",
            body(one),
            body(two)
        )
    };
    let changed = change("a.rs", &file(2, 15), &file(16, 15));
    assert_eq!(
        harder(&[changed]),
        ["a.rs S.go complexity 2 16", "a.rs S.go block 2 16"]
    );
}

#[test]
fn a_block_has_as_many_steps_as_statements_of_its_own() {
    let block = |path, code: &str| numbers(path, code, "f").block;
    let code = "def f(a):\n    \"\"\"Says it.\"\"\"\n    # Why.\n    x = {\n        1: 2,\n    }\n    def g():\n        pass\n    if a:\n        b()\n        c()\n        d()\n    return x\n";
    assert_eq!(block("a.py", code), 3);
    assert_eq!(
        block(
            "a.py",
            "def f(a):\n    match a:\n        case 1:\n            b()\n        case 2:\n            c()\n"
        ),
        1
    );
    assert_eq!(
        block(
            "a.js",
            "function f(a) { const g = () => { 1; 2; 3; 4 }; b(); /* c */ ; return a }"
        ),
        2
    );
    assert_eq!(
        block(
            "a.js",
            "function f(a) { switch (a) { case 1: b(); c(); break; default: d() } }"
        ),
        3
    );
    assert_eq!(
        block(
            "a.js",
            "function f(a) { a.map(x => { b(); c(); return x }) }"
        ),
        3
    );
    assert_eq!(block("a.js", "const f = (a) => a"), 0);
}

#[test]
fn only_a_limit_that_the_change_crosses_counts() {
    let code = |count| format!("def f(a):\n{}", ifs(count));
    let compare = |old: usize, new: usize| harder(&[change("a.py", &code(old), &code(new))]);
    assert_eq!(compare(14, 15), [""; 0]);
    assert_eq!(
        compare(15, 16),
        ["a.py f complexity 15 16", "a.py f block 15 16"]
    );
    assert_eq!(compare(16, 25), [""; 0], "it was over the limit before");
    assert_eq!(
        compare(16, 30),
        ["a.py f complexity 16 30", "a.py f block 16 30"],
        "it is now over the second limit too"
    );
    assert_eq!(compare(26, 60), [""; 0]);
    assert_eq!(compare(16, 15), [""; 0]);

    let nested = |depth: usize| {
        let open = "if (a) {".repeat(depth);
        format!("function f(a) {{ {open} b() {} }}", "}".repeat(depth))
    };
    let compare = |path, old, new| harder(&[change(path, &nested(old), &nested(new))]);
    assert_eq!(compare("a.ts", 3, 4), ["a.ts f nesting 3 4"]);
    assert_eq!(compare("a.js", 2, 3), [""; 0]);
    assert_eq!(compare("a.js", 4, 5), [""; 0]);
    assert_eq!(
        compare("a.js", 4, 6),
        ["a.js f complexity 10 21", "a.js f nesting 4 6"]
    );

    let old = "const f = (a, b, c, d, e) => 1";
    let new = "const f = (a, b, c, d, e, g) => 1";
    assert_eq!(
        harder(&[change("a.tsx", old, new)]),
        ["a.tsx f parameters 5 6"]
    );
}

#[test]
fn a_long_function_that_did_not_change_stays_silent() {
    let long = format!("def long(a, b, c, d, e, f):\n{}", ifs(40));
    let old = format!("{long}\ndef g():\n    return 1\n");
    let new = format!("{long}\ndef g():\n    return 2\n");
    assert_eq!(harder(&[change("a.py", &old, &new)]), [""; 0]);
    // The same code in another layout.
    let laid_out = new
        .replace(
            "(a, b, c, d, e, f)",
            "(\n    a,\n    b,\n    c,\n    d,\n    e,\n    f,\n)",
        )
        .replace("if a == 1:", "if (\n        a == 1\n    ):");
    assert_eq!(harder(&[change("a.py", &old, &laid_out)]), [""; 0]);
}

#[test]
fn a_new_function_over_a_limit_counts() {
    let new = format!("def f(a):\n{}", ifs(16));
    let expected = ["a.py f complexity new 16", "a.py f block new 16"];
    assert_eq!(harder(&[change("a.py", "", &new)]), expected);
    let old = "def g():\n    return 1\n";
    assert_eq!(
        harder(&[change("a.py", old, &format!("{old}\n{new}"))]),
        expected
    );
    assert_eq!(
        harder(&[change("a.py", "", &format!("def f(a):\n{}", ifs(15)))]),
        [""; 0]
    );
}

#[test]
fn a_function_with_another_name_or_place_is_not_new() {
    let long = |name: &str, count| format!("def {name}(a, b, c, d, e, f):\n{}", ifs(count));
    let rest = "\ndef rest():\n    return 1\n";
    let with = |own: String| own + rest;
    let none = [""; 0];
    let renamed = change("a.py", &with(long("f", 20)), &with(long("g", 20)));
    assert_eq!(harder(&[renamed]), none);
    let short = |name: &str| format!("const {name} = (a, b, c, d, e, g) => 1\n");
    assert_eq!(
        harder(&[change("a.js", &short("one"), &short("two"))]),
        none
    );
    let short = |name: &str| format!("function {name}(a, b, c, d, e, g) {{ return 1 }}\n");
    assert_eq!(
        harder(&[change("a.js", &short("one"), &short("two"))]),
        none
    );

    // Into another file, and into a class.
    let taken = || change("a.py", &with(long("f", 20)), rest);
    let class = "class A:\n    ".to_owned() + &long("f", 20).replace('\n', "\n    ");
    for own in [long("f", 20), class] {
        assert_eq!(harder(&[taken(), change("b.py", "", &own)]), none);
    }
    // What the change adds on the way still counts, with the numbers from before.
    let grown = [
        change("a.py", &with(long("f", 15)), rest),
        change("b.py", "", &long("g", 17)),
    ];
    assert_eq!(
        harder(&grown),
        ["b.py g complexity 15 17", "b.py g block 15 17"]
    );

    // The file it comes from was reviewed before, so its text is not there.
    let mut known = taken();
    (known.content, known.already_reviewed) = (None, true);
    assert_eq!(harder(&[known, change("b.py", "", &long("f", 20))]), none);
    // The file it comes from is gone.
    let long_file = long("f", 20);
    let removed: String = long_file.lines().map(|line| format!("-{line}\n")).collect();
    let gone = format!(
        "diff --git a/a.py b/a.py\ndeleted file mode 100644\n--- a/a.py\n+++ /dev/null\n@@ -1,{} +0,0 @@\n{removed}",
        long_file.lines().count()
    );
    let gone = SkippedFile::from(parse(&gone).unwrap().remove(0));
    assert!(gone.old.is_some());
    let files = [change("b.py", "", &long("f", 20))];
    assert_eq!(Compared::of(&files, &[gone]).clarity.harder, []);

    // A part of a longer function is no new code.
    let old = format!("def f(a):\n{}", ifs(40));
    let new = format!(
        "def f(a):\n{}    g(a)\n\ndef g(a):\n{}",
        ifs(20),
        ifs(40).split_off(ifs(20).len())
    );
    assert_eq!(harder(&[change("a.py", &old, &new)]), none);
}

#[test]
fn a_file_that_moves_is_compared_with_its_old_place() {
    let old = format!("def f(a):\n{}", ifs(15));
    let long = format!("def long(a, b, c, d, e, f):\n{}", ifs(30));
    let new = format!("def f(a):\n{}", ifs(16));
    let file = moved(
        "old/a.py",
        "new/a.py",
        &(old + "\n" + &long),
        &(new + "\n" + &long),
    );
    assert_eq!(
        harder(&[file]),
        ["new/a.py f complexity 15 16", "new/a.py f block 15 16"]
    );
}

#[test]
fn what_cannot_be_compared_is_left_out() {
    let long = format!("def f(a):\n{}", ifs(20));
    let none = [""; 0];
    for path in [
        "tests/a.py",
        "a_test.py",
        "a.test.ts",
        "generated/a.py",
        "a.go",
        "a.rs",
        "A.java",
        "a.txt",
    ] {
        assert_eq!(harder(&[change(path, "", &long)]), none, "{path}");
    }
    let generated = format!("# @generated\n{long}");
    assert_eq!(harder(&[change("a.py", "", &generated)]), none);
    let mut file = change("a.py", "", &long);
    file.content = Some("def other():\n    pass\n".into());
    assert_eq!(
        harder(&[file.clone()]),
        none,
        "the change does not fit the text"
    );
    file.content = None;
    assert_eq!(harder(&[file]), none);
    // Nobody can tell which of the two is which.
    let one = format!("def f(a):\n{}", ifs(1));
    assert_eq!(
        harder(&[change("a.py", &one, &format!("{one}\n{long}"))]),
        none
    );
}

#[test]
fn functions_with_one_name_are_compared_in_their_order() {
    let pair = |count| {
        format!(
            "class A:\n    @property\n    def f(self):\n        return 1\n\n    @f.setter\n    def f(self, a):\n    {}",
            ifs(count).replace('\n', "\n    ")
        )
    };
    let found = harder(&[change("a.py", &pair(15), &pair(16))]);
    assert_eq!(found, ["a.py A.f complexity 15 16", "a.py A.f block 15 16"]);
}

#[test]
fn a_file_that_the_change_breaks_is_named_and_the_rest_is_compared() {
    let whole = "function f(a) { return a }\nfunction g() { return 1 }\n";
    let broken = "function f(a, b, c, d, e, h) { return a }\nfunction g() { return ( }\n";
    let compared = |old: &str, new: &str| Compared::of(&[change("a.ts", old, new)], &[]).clarity;
    let found = compared(whole, broken);
    assert_eq!(found.half_read, ["a.ts"]);
    assert_eq!(found.harder.len(), 1);
    assert_eq!(compared("", broken).half_read, ["a.ts"]);
    let still = compared(broken, &format!("{broken}g()\n"));
    assert_eq!(still.half_read, [""; 0], "it was broken before");
    assert_eq!(compared(broken, whole).half_read, [""; 0]);
}

#[test]
fn the_worst_comes_first_and_there_is_an_end() {
    let one = |at: usize, count| format!("def f{at}(a):\n{}\n", ifs(count));
    let new: String = [(1, 16), (2, 40), (3, 20)]
        .map(|(at, count)| one(at, count))
        .concat();
    let found = Compared::of(&[change("a.py", "", &new)], &[])
        .clarity
        .harder;
    let names: Vec<_> = found.iter().map(|own| own.name.as_str()).collect();
    assert_eq!(names, ["f2", "f3", "f1"]);
    let many: String = (0..300)
        .map(|at| format!("def f{at}(a, b, c, d, e, f): pass\n"))
        .collect();
    assert_eq!(
        Compared::of(&[change("a.py", "", &many)], &[])
            .clarity
            .harder
            .len(),
        100
    );
}

#[test]
fn hostile_code_ends_in_time_and_takes_little_room() {
    let started = Instant::now();
    let deep = "if (a) {".repeat(20_000);
    let functions = "function a(){".repeat(20_000);
    let lambdas = format!("def f(a):\n    return {}1\n", "lambda: ".repeat(20_000));
    let logic = format!("def f(a):\n    return {}a\n", "a and ".repeat(50_000));
    let long_name = format!("function {}(a, b, c, d, e, f) {{}}", "x".repeat(400_000));
    let flat = format!("function f() {{ {} }}", "a();".repeat(100_000));
    let many: String = (0..9_000)
        .map(|at| format!("def f{at}(a, b, c, d, e, f): return {at}\n"))
        .collect();
    let files = [
        change("a.ts", "", &format!("function f() {{ {deep}")),
        change("b.js", "", &functions),
        change("c.py", "", &lambdas),
        change("d.py", "", &logic),
        change("e.ts", "", &long_name),
        change("f.ts", "", &flat),
        change("g.py", &many.replace("def f", "def g"), &many),
        change("h.py", "", &"x = 1\n".repeat(200_000)),
    ];
    let found = Compared::of(&files, &[]).clarity;
    assert!(found.harder.iter().all(|own| own.name.len() < 300));
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert!(
        measure("a.py", &many, Instant::now()).is_none(),
        "there was no time left"
    );
}

#[test]
fn a_changed_signature_says_what_calls_can_mix_up() {
    let old = "def move(source: str, amount: int):\n    pass\n";
    let new = "def move(source: str, target: str, amount: int, force: bool = False):\n    pass\n";
    let text = hints(&[change("a.py", old, new)], 8_000);
    let expected = [
        "- a.py: move: source, target stand next to each other and are all str, so a call can swap them.\n",
        "- a.py: move: force is only true or false, so a call does not show what it means.\n",
    ];
    assert!(expected.iter().all(|line| text.contains(line)), "{text}");
    assert_eq!(text.matches("\n- ").count(), 2, "{text}");

    let old = "class A { send(to: string) {} }";
    let new = "class A { send(cc: string | null, to?: string, now = true) {} }";
    let text = hints(&[change("a.ts", old, new)], 8_000);
    assert!(
        text.contains("A.send: cc, to stand next to each other and are all string"),
        "{text}"
    );
    assert!(text.contains("A.send: now is only true or false"), "{text}");

    let swapped = change(
        "a.py",
        "def f(a: int, b: int): pass\n",
        "def f(b: int, a: int): pass\n",
    );
    assert!(hints(&[swapped], 8_000).contains("b, a stand next"));
}

#[test]
fn a_check_that_gives_nothing_back_is_a_hint_too() {
    for (path, old, new) in [
        (
            "a.py",
            "def check_mail(text: str) -> Mail: pass\n",
            "def check_mail(text: str) -> bool: pass\n",
        ),
        (
            "a.py",
            "def _validate(a: Raw) -> None: pass\n",
            "def _validate(text: str) -> None: pass\n",
        ),
        (
            "a.ts",
            "function isValidMail(text: string): Mail {}",
            "function isValidMail(text: string): boolean {}",
        ),
        (
            "a.ts",
            "async function verify(): Promise<void> {}",
            "async function verify(text: string): Promise<void> {}",
        ),
    ] {
        let text = hints(&[change(path, old, new)], 8_000);
        assert!(
            text.contains("it checks text but does not return"),
            "{new}: {text}"
        );
    }
    for (path, old, new) in [
        (
            "a.ts",
            "function isValid(a: string) {}",
            "function isValid(a: string): a is Mail {}",
        ),
        (
            "a.py",
            "def checkout(a: str) -> None: pass\n",
            "def checkout(b: str) -> None: pass\n",
        ),
        (
            "a.py",
            "def check(a: str) -> bool: pass\n",
            "def check(a: str) -> Mail: pass\n",
        ),
    ] {
        assert_eq!(hints(&[change(path, old, new)], 8_000), "", "{new}");
    }
}

#[test]
fn there_is_no_hint_without_something_new_to_mix_up() {
    let old = "def f(a: str, b: str, c: bool) -> int:\n    return 1\n";
    for new in [
        // Only the body, only the layout, or a new function.
        "def f(a: str, b: str, c: bool) -> int:\n    return 2\n",
        "def f(\n    a: str,\n    b: str,\n    c: bool,\n) -> int:\n    return 1\n",
        &format!("{old}\ndef g(a: str, b: str):\n    pass\n"),
        // These have to be named in a call.
        "def f(a: str, b: str, c: bool, *, d: str, e: str, g: bool) -> int:\n    return 1\n",
        "def f(a: str, b: str, c: bool, *d: str, e: bool) -> int:\n    return 1\n",
        "def f(a: str, b: str, c: bool, d: Mail, e: Mail, g, h) -> int:\n    return 1\n",
    ] {
        assert_eq!(hints(&[change("a.py", old, new)], 8_000), "", "{new}");
    }
}

#[test]
fn hints_keep_to_their_room_and_their_line() {
    let old: String = (0..50).map(|at| format!("def f{at}(): pass\n")).collect();
    let new = old.replace("()", "(on: bool)");
    let mut file = change("a.py", &old, &new);
    file.diff.path = "a\n# b.py".into();
    let files = [file];
    let text = hints(&files, 8_000);
    assert_eq!(
        text.lines().filter(|line| line.contains("b.py")).count(),
        text.matches("\n- ").count()
    );
    assert!(
        text.len() <= 1_000 && text.matches("\n- ").count() > 3,
        "{text}"
    );
    assert_eq!(hints(&files, 100), "");
}

#[test]
fn what_is_known_about_other_files_can_be_added() {
    let own = |path: &str, after| HarderFunction {
        path: path.into(),
        name: "f".into(),
        crossings: vec![Crossing {
            measure: Measure::Nesting,
            before: None,
            after,
        }],
    };
    let clarity = |path: &str, after| super::Clarity {
        harder: vec![own(path, after)],
        half_read: vec![path.into()],
        ..super::Clarity::default()
    };
    let both = clarity("b", 4).and(clarity("a", 9));
    assert_eq!(both.harder, [own("a", 9), own("b", 4)]);
    assert_eq!(both.half_read, ["a", "b"]);
    assert_eq!(both.only(|path| path == "b"), clarity("b", 4));
}

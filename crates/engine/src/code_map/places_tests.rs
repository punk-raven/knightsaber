use super::places::{BOOLEAN, CHAIN, CHECK, GUARD, HIDDEN, INTERFACE, NUMBER, Places, STRING};
use super::readability_tests::change;
use crate::knowledge::pack;

/// The lines with a place for this rule, when all of the file is new.
fn found(rule: &str, path: &str, content: &str) -> Vec<usize> {
    let file = change(path, "", content);
    let places = Places::of([&file].into_iter());
    places.lines_of(rule, path)
}

fn check(rule: &str, cases: &[(&str, &str, &[usize])]) {
    for (path, content, expected) in cases {
        let content = if path.ends_with(".go") && !content.contains("package") {
            format!("package a; {content}")
        } else {
            (*content).to_owned()
        };
        assert_eq!(
            found(rule, path, &content),
            *expected,
            "{rule} {path}\n{content}"
        );
    }
}

#[test]
fn every_bad_example_of_the_pack_is_found_and_no_good_one() {
    let pack = pack("readable").unwrap();
    for rule in pack.rules {
        let path = "a.py";
        let content = |text: &str| {
            let file = change(path, "", text);
            Places::of([&file].into_iter()).allow(rule.id, path)
        };
        assert!(content(rule.bad), "{}", rule.id);
        let is_known = [
            NUMBER, STRING, BOOLEAN, CHAIN, HIDDEN, GUARD, CHECK, INTERFACE,
        ]
        .contains(&rule.id);
        assert_eq!(content(rule.good), !is_known, "{}", rule.id);
    }
}

#[test]
fn a_number_without_a_name_is_found() {
    check(
        NUMBER,
        &[
            (
                "a.py",
                "def f(a):\n    if a > 47:\n        return a[7] + 1 - 2\n    return a * -1",
                &[2],
            ),
            (
                "a.py",
                "LIMIT = 47\ndef f(a, b=30):\n    x = 47\n    return f(a, b=9)",
                &[3, 4],
            ),
            (
                "a.py",
                "class Kind(Enum):\n    CARD = 7\n    def f(self):\n        return 8",
                &[4],
            ),
            (
                "a.py",
                "def f(a):\n    return a + 0x01 + 0x2A + 1_000 + 2.0 + 0b10",
                &[2],
            ),
            (
                "a.ts",
                "const LIMIT = 47;\nenum A { B = 7 }\nfunction f(a, b = 9) {\n  return a[4] * 1.15;\n}",
                &[4],
            ),
            (
                "a.go",
                "\nconst limit = 47\nvar other = 48\nfunc f(a int) int {\n\treturn a * 60\n}",
                &[5],
            ),
            (
                "a.rs",
                "const LIMIT: u32 = 47;\nenum A { B = 7 }\nfn f(a: u32) -> u32 {\n    a + 0x1f32 + 1u32\n}\n#[cfg(test)]\nmod tests {\n    fn g() -> u32 { 99 }\n}",
                &[4],
            ),
            (
                "a.java",
                "class A {\n  static final int LIMIT = 47;\n  int f(int a) {\n    return a * 60;\n  }\n}",
                &[4],
            ),
        ],
    );
}

#[test]
fn a_text_is_found_when_it_decides_something_twice() {
    check(
        STRING,
        &[
            (
                "a.py",
                "def f(a):\n    if a == \"new\":\n        pass\n    return a != 'new'",
                &[2, 4],
            ),
            (
                "a.py",
                "def f(a):\n    log(\"new\")\n    print(\"new\")\n    return a == \"new\"",
                &[],
            ),
            (
                "a.py",
                "def f(a):\n    return a in (\"one\", \"two\") or a[\"one\"]",
                &[2],
            ),
            (
                "a.py",
                "def f(a, b):\n    return a.get(\"zone\"), b.get(\"zone\", 1), a.get(\"/x\"), a.get(\"/x\")",
                &[2],
            ),
            (
                "a.py",
                "def f(a, k):\n    return a[f\"{k}_x\"] + a[f\"{k}_x\"]",
                &[],
            ),
            (
                "a.py",
                "def f(a):\n    match a:\n        case \"one\":\n            return \"two\"\n        case (\"one\", _):\n            return \"two\"",
                &[3, 5],
            ),
            (
                "a.ts",
                "function f(a) {\n  switch (a) {\n    case \"one\": return \"two\";\n  }\n  return a === \"one\" ? \"two\" : \"two\";\n}",
                &[3, 5],
            ),
            (
                "a.ts",
                "function f(a) {\n  return [\"one\"].includes(a) || [\"one\"].includes(a.b);\n}",
                &[2],
            ),
            (
                "a.go",
                "\nfunc f(a string) string {\n\tswitch a {\n\tcase \"one\":\n\t\treturn \"two\"\n\t}\n\tif a == \"one\" {\n\t\treturn \"two\"\n\t}\n\treturn a\n}",
                &[4, 7],
            ),
            (
                "a.rs",
                "fn f(a: Option<&str>) -> bool {\n    if a == Some(\"one\") { return true; }\n    match a {\n        Some(\"one\") => g(\"two\"),\n        _ => g(\"two\"),\n    }\n}",
                &[2, 4],
            ),
            (
                "a.java",
                "class A {\n  boolean f(String a) {\n    if (\"one\".equals(a)) { return true; }\n    switch (a) {\n      case \"one\": return true;\n    }\n    return a.equals(\"one\");\n  }\n}",
                &[3, 5, 7],
            ),
            (
                "a.java",
                "class A {\n  boolean f(String a) {\n    if (\"one\".equalsIgnoreCase(a)) { return true; }\n    return a.equalsIgnoreCase(\"one\");\n  }\n}",
                &[3, 4],
            ),
        ],
    );
}

#[test]
fn a_bare_boolean_is_found_beside_other_values() {
    check(
        BOOLEAN,
        &[
            ("a.py", "f(a, True)\nf(a, b=True)\nf(True)\nx = True", &[1]),
            ("a.ts", "f(a, true);\nf(a, { b: true });\nf(true);", &[1]),
            ("a.go", "\nfunc f() {\n\tg(a, false)\n\tg(false)\n}", &[3]),
            (
                "a.rs",
                "fn f() {\n    g(a, false);\n    Some(false);\n}",
                &[2],
            ),
            (
                "a.java",
                "class A {\n  void f() {\n    g(a, false);\n    g(false);\n  }\n}",
                &[3],
            ),
        ],
    );
}

#[test]
fn a_chain_has_three_branches_about_the_same_value() {
    check(
        CHAIN,
        &[
            (
                "a.py",
                "if a == 1:\n    b()\nelif a == 2 or a == 3:\n    c()\nelif a in (4, 5):\n    d()\nelse:\n    e()",
                &[1],
            ),
            (
                "a.py",
                "if a == 1:\n    b()\nelif c == 2:\n    c()\nelif a == 3:\n    d()",
                &[],
            ),
            (
                "a.py",
                "if a != 1:\n    b()\nelif a != 2:\n    c()\nelif a != 3:\n    d()",
                &[],
            ),
            (
                "a.py",
                "def f(a):\n    if a == 1:\n        return b\n    if a == 2:\n        return c\n    if a == 3:\n        return d",
                &[2],
            ),
            (
                "a.ts",
                "if (a === 1) { b() } else if (a === 2) { c() } else if (a === 3) { d() }",
                &[1],
            ),
            (
                "a.ts",
                "if (a === 1) { b() } else if (a === 2) { c() } else { d() }",
                &[],
            ),
            (
                "a.go",
                "\nfunc f(a int) {\n\tif a == 1 {\n\t\tb()\n\t} else if a == 2 {\n\t\tc()\n\t} else if a == 3 {\n\t\td()\n\t}\n}",
                &[3],
            ),
            (
                "a.rs",
                "fn f(a: u8) {\n    if a == 1 { b() } else if a == 2 { c() } else if a == 3 { d() }\n}",
                &[2],
            ),
            (
                "a.java",
                "class A { void f(String a) {\n  if (a.equals(\"x\")) { b(); } else if (a.equals(\"y\")) { c(); } else if (a.equals(\"z\")) { d(); }\n} }",
                &[2],
            ),
            (
                "a.java",
                "class A { void f(String a) {\n  if (a.equalsIgnoreCase(\"x\")) { b(); } else if (a.equalsIgnoreCase(\"y\")) { c(); } else if (a.equalsIgnoreCase(\"z\")) { d(); }\n} }",
                &[2],
            ),
        ],
    );
}

#[test]
fn a_condition_that_looks_like_a_value_is_found() {
    check(
        HIDDEN,
        &[
            (
                "a.py",
                "a and b()\nc = a and b()\nif a and b:\n    c()",
                &[1],
            ),
            (
                "a.ts",
                "a && b();\na || b();\na ?? b();\nconst c = a && b();\nreturnsNothing();",
                &[1, 2, 3],
            ),
        ],
    );
}

#[test]
fn an_if_around_the_whole_rest_is_found() {
    check(
        GUARD,
        &[
            (
                "a.py",
                "def f(a):\n    if a:\n        b()\n        c()",
                &[2],
            ),
            (
                "a.py",
                "def f(a):\n    x = a.b\n    if x:\n        if a:\n            c()\n    return None",
                &[3],
            ),
            (
                "a.py",
                "def f(a):\n    if a:\n        b()\n        c()\n    d()",
                &[],
            ),
            (
                "a.py",
                "def f(a):\n    if a:\n        b()\n        c()\n    else:\n        d()",
                &[],
            ),
            ("a.py", "def f(a):\n    if a:\n        b()", &[]),
            (
                "a.py",
                "for x in a:\n    if x:\n        b()\n        c()",
                &[2],
            ),
            ("a.py", "if a:\n    b()\n    c()", &[]),
            (
                "a.ts",
                "function f(a) {\n  if (a) {\n    b();\n    c();\n  }\n}\nconst g = (a) => {\n  if (a) { b(); c(); }\n};",
                &[2, 8],
            ),
            (
                "a.go",
                "\nfunc f(a bool) error {\n\tif a {\n\t\tb()\n\t\tc()\n\t}\n\treturn nil\n}",
                &[3],
            ),
            (
                "a.rs",
                "fn f(a: bool) {\n    if a {\n        b();\n        c();\n    }\n}\nfn g(a: bool) -> Option<u8> {\n    if a {\n        b();\n        return c;\n    }\n    None\n}",
                &[2, 8],
            ),
            (
                "a.java",
                "class A {\n  void f(boolean a) {\n    if (a) {\n      b();\n      c();\n    }\n  }\n}",
                &[3],
            ),
        ],
    );
}

#[test]
fn a_check_that_gives_back_nothing_useful_is_found() {
    check(
        CHECK,
        &[
            (
                "a.py",
                "def check_email(text: str) -> None:\n    if not text:\n        raise ValueError(text)",
                &[1],
            ),
            (
                "a.py",
                "def check_email(text) -> Email:\n    return Email(text)\ndef send(text):\n    pass",
                &[],
            ),
            (
                "a.ts",
                "function isValid(a: string): boolean { return a != \"\" }\nfunction parse(a: string): boolean { return true }",
                &[1],
            ),
            (
                "a.go",
                "\nfunc validateName(a string) error {\n\treturn nil\n}\nfunc verify(a string) (Name, error) {\n\treturn a, nil\n}",
                &[2],
            ),
            (
                "a.rs",
                "fn ensure_paid(a: &Order) -> Result<(), Error> { Ok(()) }\nfn ensure_open(a: &Order) -> Result<Open, Error> { b }",
                &[1],
            ),
            (
                "a.java",
                "class A {\n  static boolean isValid(String a) { return true; }\n  static Email checkEmail(String a) { return b; }\n}",
                &[2],
            ),
        ],
    );
}

#[test]
fn the_same_step_around_two_calls_is_found() {
    check(
        INTERFACE,
        &[
            (
                "a.py",
                "a = load(x, clean(b))\nc = load(y, clean(d))\ne = other(clean(b))",
                &[1, 2],
            ),
            ("a.py", "a = load(x)\nb = load(y)", &[]),
            (
                "a.ts",
                "const a = load(x).trim();\nconst b = load(y).trim();",
                &[1, 2],
            ),
            (
                "a.rs",
                "fn f() {\n    let a = load(x).unwrap();\n    let b = load(y).unwrap();\n}",
                &[2, 3],
            ),
            (
                "a.go",
                "\nfunc f() {\n\ta := load(x) / 100\n\tb := load(y) / 100\n}",
                &[3, 4],
            ),
            (
                "a.java",
                "class A { void f() {\n  a = load(x).trim();\n  b = load(y).trim();\n} }",
                &[2, 3],
            ),
        ],
    );
}

#[test]
fn only_added_lines_count_and_a_file_that_cannot_be_read_can_hold_anything() {
    let old = "def f(a):\n    return a * 47\n\n\ndef g(a):\n    return a\n";
    let file = change("a.py", old, &old.replace("return a\n", "return a * 48\n"));
    let places = Places::of([&file].into_iter());
    assert_eq!(places.lines_of(NUMBER, "a.py"), [6]);
    assert!(places.allow_at(NUMBER, "a.py", 5, 6) && !places.allow_at(NUMBER, "a.py", 1, 5));
    assert!(!places.allow(STRING, "a.py") && places.allow("readable/mixed-file", "a.py"));

    for (path, content) in [("a.py", "def f(:\n    return 1"), ("a.kt", "fun f() = 1")] {
        let file = change(path, "", content);
        let places = Places::of([&file].into_iter());
        assert!(places.allow(STRING, path) && places.allow_at(STRING, path, 1, 1));
    }
}

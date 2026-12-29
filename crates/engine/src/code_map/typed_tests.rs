//! Small repositories in Go, Rust and Java.

use super::tests::{change, shown};
use super::*;
use crate::fixtures::{finding, source};
use crate::related::Codebase;

type Files<'a> = &'a [(&'a str, &'a str)];

/// Where each excerpt comes from, with its first line.
fn heads(text: &str) -> Vec<String> {
    let mut lines = text.lines();
    let mut heads = Vec::new();
    while let Some(line) = lines.next() {
        if let Some(path) = line.strip_prefix("=== ") {
            let path = path.trim_end_matches(" (elsewhere) ===");
            let first = lines.next().unwrap_or_default();
            let (_, first) = first.split_once(" | ").unwrap_or_default();
            heads.push(format!("{path}: {}", first.trim()));
        }
    }
    heads
}

/// The definitions that a new file at `path` gets to see.
fn used(path: &str, content: &str, others: Files<'_>) -> Vec<String> {
    let pull_request = change(&[(path, "x\n", content)], others);
    let files = pull_request.files.iter().map(|file| &file.diff);
    heads(&pull_request.codebase.used_by(files, content, 100_000))
}

/// The definitions and callers that a check of a finding gets to see.
fn around(own: &Finding, files: Files<'_>) -> Vec<String> {
    let files = files.iter().map(|(path, content)| source(path, content));
    heads(&Codebase::new(files).around(std::slice::from_ref(own), "", 100_000))
}

const GO: Files<'_> = &[
    ("go.mod", "module github.com/acme/shop\n"),
    (
        "tax/rate.go",
        "package tax\n\nconst Base = 2\n\ntype Rate struct{ Value int }\n\nfunc New() (*Rate, error) {\n\treturn nil, nil\n}\n\nfunc (r *Rate) Apply(price int) int {\n\treturn price * r.Value\n}\n",
    ),
    (
        "cart/cart.go",
        "package cart\n\nimport \"github.com/acme/shop/tax\"\n\ntype Cart struct {\n\trate *tax.Rate\n\tLog\n}\n\nfunc (c *Cart) Save() error {\n\treturn nil\n}\n",
    ),
    (
        "cart/log.go",
        "package cart\n\ntype Log struct{}\n\nfunc (l Log) Print(text string) {}\n\nfunc total(a int) int {\n\treturn a\n}\n",
    ),
    (
        "user/user.go",
        "package user\n\ntype User struct{}\n\nfunc (u *User) Save() error {\n\treturn nil\n}\n\nfunc total() {}\n",
    ),
    (
        "vendor/github.com/acme/shop/tax/rate.go",
        "package tax\n\nfunc New() {}\n\nfunc total() {}\n",
    ),
    (
        "cart/cart_test.go",
        "package cart\n\nfunc helper() {}\n\nfunc TestTotal() {\n\ttotal(3)\n}\n",
    ),
];

#[test]
fn go_definitions_follow_packages_and_types() {
    let new = "package cart\n\nimport (\n\t\"fmt\"\n\tt \"github.com/acme/shop/tax\"\n\t\"github.com/other/user\"\n)\n\nfunc (c *Cart) Pay(u *user.User) {\n\trate, err := t.New()\n\trate.Apply(t.Base)\n\ttotal(1)\n\tc.Save()\n\tc.Print(\"x\")\n\tc.rate.Apply(1)\n\tu.Save()\n\tfmt.Print(err)\n\thelper()\n}\n";
    let expected = [
        "cart/cart.go: type Cart struct {",
        "tax/rate.go: func New() (*Rate, error) {",
        "tax/rate.go: func (r *Rate) Apply(price int) int {",
        "tax/rate.go: const Base = 2",
        "cart/log.go: func total(a int) int {",
        "cart/cart.go: func (c *Cart) Save() error {",
        "cart/log.go: func (l Log) Print(text string) {}",
    ];
    assert_eq!(used("cart/pay.go", new, GO), expected);
}

#[test]
fn a_go_method_of_something_unknown_is_left_out() {
    for body in [
        "func pay(c any) { c.Save() }",
        "func pay() { for _, c := range all() { c.Save() } }",
        "func pay() { c := make(); c.Save() }",
        "func pay(c *Cart) { c := other(); c.Save() }",
        "func pay(total func()) { total() }",
        "func pay() { shared.Save() }",
        "func pay() { x := Bill{total: 1} }",
    ] {
        let new = format!("package cart\n\n{body}\n");
        let found = used("cart/pay.go", &new, GO);
        let wrong = |own: &String| own.contains("Save") || own.contains("total");
        assert!(!found.iter().any(wrong), "{body}: {found:?}");
    }
    // Without the name of the module nobody knows what the import means.
    let new = "package a\n\nimport \"github.com/acme/shop/tax\"\n\nvar x = tax.New()\n";
    assert_eq!(used("a/a.go", new, &GO[1..]), [""; 0]);
    assert_eq!(used("a/a.go", new, GO).len(), 1);
}

#[test]
fn a_go_name_with_two_definitions_is_left_out() {
    let others = [
        ("go.mod", "module shop\n"),
        ("open_linux.go", "package shop\n\nfunc open() {}\n"),
        ("open_darwin.go", "package shop\n\nfunc open() {}\n"),
    ];
    let new = "package shop\n\nfunc run() { open() }\n";
    assert_eq!(used("run.go", new, &others), [""; 0]);
}

#[test]
fn go_callers_are_those_of_the_same_function_or_method() {
    let callers = [
        (
            "app/a.go",
            "package app\n\nimport \"github.com/acme/shop/cart\"\n\ntype App struct{ cart *cart.Cart }\n\nfunc (a *App) Run(other *cart.Cart) {\n\ta.cart.Save()\n}\n",
        ),
        (
            "app/b.go",
            "package app\n\nimport \"github.com/acme/shop/user\"\n\nfunc b(u *user.User) {\n\tu.Save()\n}\n",
        ),
        (
            "cart/new.go",
            "package cart\n\nfunc renew(c Cart) {\n\t// c.Save() comes later.\n\tc.Save()\n}\n",
        ),
        (
            "cart/made.go",
            "// Code generated by a tool. DO NOT EDIT.\npackage cart\n\nfunc made(c Cart) {\n\tc.Save()\n}\n",
        ),
    ];
    let old = GO[2].1;
    let new = old.replace("Save() error", "Save(now bool) error");
    let others = GO.iter().filter(|(path, _)| *path != "cart/cart.go");
    let others: Vec<_> = others.chain(&callers).copied().collect();
    let found = shown(&change(&[("cart/cart.go", old, &new)], &others));
    let expected = [
        "app/a.go (uses Cart.Save in App.Run)",
        "cart/new.go (uses Cart.Save in renew)",
    ];
    assert_eq!(found, expected);

    let all: Vec<_> = GO.iter().chain(&callers).copied().collect();
    let found = around(&finding("cart/cart.go", 11, "return nil"), &all);
    let expected = ["cart/new.go: package cart", "app/a.go: "];
    assert_eq!(found, expected);
    // The test comes last, and the other package has a function of its own.
    let found = around(&finding("cart/log.go", 8, "return a"), &all);
    assert_eq!(found, ["cart/cart_test.go: package cart"]);
}

#[test]
fn a_go_function_that_moves_within_its_package_is_not_gone() {
    let old = "package cart\n\nfunc total(a int) int {\n\treturn a\n}\n\nfunc (c *Cart) Close() {}\n\nfunc lost() {}\n";
    let rest = "package cart\n";
    let moved = "package cart\n\nfunc total(a int) int {\n\treturn a\n}\n";
    let others = [
        GO[0],
        ("cart/cart.go", "package cart\n\ntype Cart struct{}\n"),
        (
            "cart/use.go",
            "package cart\n\nfunc use(c *Cart) {\n\ttotal(1)\n\tc.Close()\n}\n\nfunc more() {\n\tlost()\n}\n",
        ),
    ];
    let files = [
        ("cart/old.go", old, rest),
        ("cart/moved.go", "package cart\n", moved),
    ];
    let mut found = shown(&change(&files, &others));
    found.sort();
    let expected = [
        "cart/use.go (uses Cart.Close in use)",
        "cart/use.go (uses lost in more)",
    ];
    assert_eq!(found, expected);
}

const RUST: Files<'_> = &[
    ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
    (
        "crates/core/Cargo.toml",
        "[package]\nname = \"acme-core\"\n",
    ),
    ("crates/app/Cargo.toml", "[package]\nname = \"app\"\n"),
    (
        "crates/core/src/lib.rs",
        "mod cart;\npub mod tax;\npub mod user;\n\npub use cart::Cart;\npub use tax::rate as tax_rate;\n",
    ),
    (
        "crates/core/src/cart.rs",
        "use std::sync::Arc;\n\nuse crate::tax::Rate;\n\npub struct Cart {\n    pub rate: Arc<Rate>,\n}\n\nimpl Cart {\n    pub fn open(path: &str) -> Result<Self, Error> {\n        todo!()\n    }\n\n    pub fn save(&self) {\n        self.rate.apply(1);\n    }\n}\n",
    ),
    (
        "crates/core/src/tax/mod.rs",
        "pub struct Rate(u8);\n\npub fn rate() -> Rate {\n    Rate(1)\n}\n\nimpl Rate {\n    pub fn apply(&self, price: u8) -> u8 {\n        price\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    fn rate() {}\n}\n",
    ),
    (
        "crates/core/src/user.rs",
        "pub trait Save {\n    fn save(&self);\n}\n\npub struct User;\n\nimpl Save for User {\n    fn save(&self) {}\n}\n",
    ),
    ("target_like/vendor/x/src/lib.rs", "pub fn rate() {}\n"),
];

#[test]
fn rust_definitions_follow_modules_and_types() {
    let new = "use acme_core::{Cart, tax::{self, Rate}, user::User};\nuse acme_core::tax_rate;\n\npub fn run(user: &User) -> Result<(), Error> {\n    let cart = Cart::open(\"a\")?;\n    cart.save();\n    assert_eq!(cart.rate.apply(1), 2);\n    user.save();\n    tax::rate();\n    tax_rate();\n    let own: Rate = acme_core::tax::rate();\n    Ok(())\n}\n";
    let expected = [
        "crates/core/src/user.rs: pub struct User;",
        "crates/core/src/cart.rs: pub struct Cart {",
        "crates/core/src/cart.rs: pub fn open(path: &str) -> Result<Self, Error> {",
        "crates/core/src/cart.rs: pub fn save(&self) {",
        "crates/core/src/tax/mod.rs: pub fn apply(&self, price: u8) -> u8 {",
        "crates/core/src/user.rs: fn save(&self) {}",
        "crates/core/src/tax/mod.rs: pub fn rate() -> Rate {",
        "crates/core/src/tax/mod.rs: pub struct Rate(u8);",
    ];
    assert_eq!(used("crates/app/src/main.rs", new, RUST), expected);
}

#[test]
fn a_rust_module_can_be_passed_on_as_self() {
    let core = |line| {
        [
            ("core/Cargo.toml", "[package]\nname = \"core\"\n"),
            ("app/Cargo.toml", "[package]\nname = \"app\"\n"),
            ("core/src/lib.rs", line),
            ("core/src/inner/mod.rs", "pub mod tax;\n"),
            ("core/src/inner/tax.rs", "pub fn rate() {}\n"),
        ]
    };
    for (line, call) in [
        ("mod inner;\npub use crate::inner::tax::{self};\n", "tax"),
        ("mod inner;\npub use crate::inner::tax::{self as t};\n", "t"),
    ] {
        let new = format!("fn run() {{\n    core::{call}::rate();\n}}\n");
        let found = used("app/src/main.rs", &new, &core(line));
        assert_eq!(found, ["core/src/inner/tax.rs: pub fn rate() {}"], "{line}");
    }
}

#[test]
fn a_rust_name_that_can_mean_something_else_is_left_out() {
    for body in [
        "use acme_core::Cart;\nfn run(cart: Vec<Cart>) { cart.save(); }",
        "use acme_core::Cart;\nfn run(cart: &Cart) { if let Some(cart) = other() { cart.save(); } }",
        "use acme_core::Cart;\nfn run(cart: &Cart) { all.map(|cart| cart.save()); }",
        "fn run<Cart>(cart: &Cart) { cart.save(); }",
        "use serde::Cart;\nfn run(cart: &Cart) { cart.save(); }",
        "use acme_core::Cart;\nfn run(own: Cart) { println!(\"{}\", own.save); }",
        "use acme_core::tax::rate;\nfn run(rate: fn()) { rate(); }",
        "fn run() { rate!(); rate(); }",
        "mod own { use acme_core::tax::rate; fn run() { rate(); } }",
    ] {
        let found = used("crates/app/src/main.rs", &format!("{body}\n"), RUST);
        let wrong = |own: &String| own.contains("fn save") || own.contains("fn rate");
        assert!(!found.iter().any(wrong), "{body}: {found:?}");
    }
}

#[test]
fn rust_callers_are_those_of_the_same_function_or_method() {
    let callers = [
        (
            "crates/app/src/main.rs",
            "use acme_core::Cart;\n\nfn main() {\n    let cart = Cart::open(\"a\").unwrap();\n    go(&cart);\n}\n\nfn go(cart: &Cart) {\n    cart.save();\n}\n",
        ),
        (
            "crates/app/src/bill.rs",
            "use acme_core::user::{Save, User};\n\nfn bill(user: &User) {\n    user.save();\n}\n\nstruct Bill;\n\nimpl Save for Bill {\n    fn save(&self) {}\n}\n",
        ),
        (
            "crates/app/tests/cart.rs",
            "use acme_core::Cart as Basket;\n\n#[test]\nfn saves() {\n    let own: Basket = make();\n    own.save();\n}\n",
        ),
    ];
    let others = |without: &str| -> Vec<_> {
        let all = RUST.iter().chain(&callers).copied();
        all.filter(|(path, _)| *path != without).collect()
    };
    let (path, old) = RUST[4];
    let new = old.replace("save(&self)", "save(&self, now: bool)");
    let found = shown(&change(&[(path, old, &new)], &others(path)));
    let expected = [
        "crates/app/src/main.rs (uses Cart.save in go)",
        "crates/app/tests/cart.rs (uses Cart.save in saves)",
    ];
    assert_eq!(found, expected);

    // Who implements a trait has to follow it.
    let (path, old) = RUST[6];
    let new = old.replacen("save(&self);", "save(&self, now: bool);", 1);
    let found = shown(&change(&[(path, old, &new)], &others(path)));
    assert_eq!(
        found,
        ["crates/app/src/bill.rs (overrides Save.save in Bill.save)"]
    );

    // The name that a crate gives to something is followed.
    let (path, old) = RUST[5];
    let new = old.replacen("Rate(1)", "Rate(2)", 1);
    let mut all = others(path);
    let user =
        "fn f() {\n    acme_core::tax_rate();\n}\n\nfn g() {\n    acme_core::tax::rate();\n}\n";
    all.push(("crates/app/src/user.rs", user));
    let found = shown(&change(&[(path, old, &new)], &all));
    assert_eq!(found, ["crates/app/src/user.rs (uses rate in g)"]);
}

const JAVA: Files<'_> = &[
    (
        "core/src/main/java/com/acme/cart/Cart.java",
        "package com.acme.cart;\n\nimport com.acme.tax.Rate;\n\npublic class Cart extends Base {\n    private final Rate rate = new Rate();\n\n    public Cart(int size) {}\n\n    public int total(int a) {\n        return rate.apply(a);\n    }\n\n    public int total(int a, int b) {\n        return a + b;\n    }\n\n    public static class Builder {\n        public Cart make() { return null; }\n    }\n}\n",
    ),
    (
        "core/src/main/java/com/acme/cart/Base.java",
        "package com.acme.cart;\n\nabstract class Base {\n    protected Store store;\n\n    public void save() {}\n}\n",
    ),
    (
        "core/src/main/java/com/acme/cart/Store.java",
        "package com.acme.cart;\n\npublic interface Store {\n    void save();\n}\n",
    ),
    (
        "core/src/main/java/com/acme/tax/Rate.java",
        "package com.acme.tax;\n\npublic class Rate {\n    public static Rate of(int a) {\n        return null;\n    }\n\n    public int apply(int a) {\n        return a;\n    }\n}\n",
    ),
    (
        "core/src/main/java/com/other/Cart.java",
        "package com.other;\n\npublic class Cart {\n    public int total(int a) {\n        return 0;\n    }\n}\n",
    ),
];

#[test]
fn java_definitions_follow_packages_and_types() {
    let new = "package com.acme.app;\n\nimport com.acme.cart.*;\nimport static com.acme.tax.Rate.of;\n\nclass App extends Cart {\n    private Cart cart;\n\n    void run(Store store) {\n        cart.total(1);\n        this.cart.save();\n        store.save();\n        var rate = of(1);\n        rate.apply(2);\n        items.forEach(cart -> cart.total(3));\n    }\n}\n";
    let expected = [
        "core/src/main/java/com/acme/cart/Cart.java: public class Cart extends Base {",
        "core/src/main/java/com/acme/cart/Store.java: public interface Store {",
        "core/src/main/java/com/acme/cart/Cart.java: public int total(int a) {",
        "core/src/main/java/com/acme/cart/Cart.java: public int total(int a, int b) {",
        "core/src/main/java/com/acme/cart/Base.java: public void save() {}",
        "core/src/main/java/com/acme/cart/Store.java: void save();",
        "core/src/main/java/com/acme/tax/Rate.java: public static Rate of(int a) {",
        "core/src/main/java/com/acme/tax/Rate.java: public int apply(int a) {",
    ];
    assert_eq!(used("app/App.java", new, JAVA), expected);
}

#[test]
fn a_java_name_that_can_mean_something_else_is_left_out() {
    let class = |head: &str, body: &str| {
        format!("package com.acme.app;\n\n{head}\n\nclass App {{\n    {body}\n}}\n")
    };
    let both = "import com.acme.cart.*;\nimport com.other.*;";
    for new in [
        class(both, "void run(Cart cart) { cart.total(1); }"),
        class(
            "import org.else.Cart;",
            "void run(Cart cart) { cart.total(1); }",
        ),
        class(
            "import com.acme.cart.Cart;",
            "<Cart> void run(Cart cart) { cart.total(1); }",
        ),
        class(
            "import com.acme.cart.Cart;",
            "void run() { new Cart(1) { void go() { total(1); } }; cart.total(1); }",
        ),
    ] {
        let found = used("app/App.java", &new, JAVA);
        assert!(
            !found.iter().any(|own| own.contains("total")),
            "{new}{found:?}"
        );
    }
}

#[test]
fn java_callers_are_those_of_the_same_function_or_method() {
    let callers = [
        (
            "app/Big.java",
            "package com.acme.app;\n\nimport com.acme.cart.Cart;\n\nclass Big extends Cart {\n    public int total(int a) {\n        return 1;\n    }\n\n    int own() {\n        return super.total(1, 2);\n    }\n}\n",
        ),
        (
            "app/Other.java",
            "package com.acme.app;\n\nimport com.other.Cart;\n\nclass Other {\n    int own(Cart cart) {\n        return cart.total(1);\n    }\n}\n",
        ),
        (
            "app/src/test/java/CartTest.java",
            "package com.acme.cart;\n\nclass CartTest {\n    void adds() {\n        Cart cart = new Cart(1);\n        cart.total(1);\n    }\n}\n",
        ),
    ];
    let (path, old) = JAVA[0];
    let others: Vec<_> = JAVA[1..].iter().chain(&callers).copied().collect();
    let new = old.replace("return a + b;", "return a - b;");
    let found = shown(&change(&[(path, old, &new)], &others));
    let expected = [
        "app/Big.java (overrides Cart.total in Big.total)",
        "app/src/test/java/CartTest.java (uses Cart.total in CartTest.adds)",
    ];
    assert_eq!(found, expected);

    let new = old.replace("Cart(int size)", "Cart(long size)");
    let found = shown(&change(&[(path, old, &new)], &others));
    let expected = [
        "app/Big.java (extends Cart in Big)",
        "app/src/test/java/CartTest.java (uses Cart in CartTest.adds)",
    ];
    assert_eq!(found, expected);
}

#[test]
fn broken_and_huge_files_harm_nothing() {
    let deep = format!(
        "package cart\n\nfunc deep() int {{ return {}total(1){} }}\n",
        "(".repeat(5_000),
        ")".repeat(5_000)
    );
    let wide = format!(
        "package cart\n\nvar wide = []int{{{}}}\n",
        "total(1), ".repeat(4_000)
    );
    let huge = format!("package cart\n\n// {}\n", "total ".repeat(100_000));
    let broken = "package cart\n\nfunc ((( total( {{{ \x00 \"\n\nfunc fine() {\n\ttotal(2)\n}\n";
    let mistake = "package cart\n\nfunc bad() {\n\tx := \n}\n\nfunc fine() {\n\ttotal(2)\n}\n";
    let mut files = GO.to_vec();
    files.extend([
        ("cart/broken.go", broken),
        ("cart/mistake.go", mistake),
        ("cart/deep.go", &deep),
        ("cart/huge.go", &huge),
        ("cart/wide.go", &wide),
    ]);
    // However bad the files are, one question ends soon.
    let started = Instant::now();
    around(&finding("cart/log.go", 8, "return a"), &files);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );

    let (path, old) = GO[3];
    let new = old.replace("return a", "return 2");
    files.retain(|(own, _)| *own != path);
    let found = shown(&change(&[(path, old, &new)], &files));
    let has = |path: &str| found.iter().any(|head| head.starts_with(path));
    assert!(
        has("cart/mistake.go") && has("cart/cart_test.go"),
        "{found:?}"
    );
    assert!(!has("cart/huge.go") && !has("user/"), "{found:?}");
    for (path, mark) in [
        ("a.rs", "fn f() { x::"),
        ("A.java", "class A { void f() { x."),
    ] {
        for end in 0..mark.len() {
            let content = &mark[..end];
            let own = finding(path, 1, content);
            assert_eq!(around(&own, &[(path, content)]), [""; 0], "{content}");
        }
    }
}

#[test]
fn a_change_only_reads_files_of_its_own_languages() {
    let paths = [
        "a.py",
        "a.ts",
        "a.js",
        "a.go",
        "go.mod",
        "a.rs",
        "Cargo.toml",
        "A.java",
        "vendor/x/a.go",
        "vendor/x/go.mod",
    ];
    let read = |changed: &[&str], callers| -> Vec<&str> {
        let reads = Codebase::reader(changed, callers);
        paths.iter().copied().filter(|path| reads(path)).collect()
    };
    assert_eq!(read(&["b.py", "b.md"], false), ["a.py", "a.ts"]);
    assert_eq!(read(&["b.py"], true), ["a.py", "a.ts", "a.js"]);
    assert_eq!(read(&["b.go"], false), ["a.py", "a.ts", "a.go", "go.mod"]);
    let both = ["a.py", "a.ts", "a.rs", "Cargo.toml", "A.java"];
    assert_eq!(read(&["b.rs", "B.java"], false), both);
}

#[test]
fn other_languages_find_the_same_as_without_go_files() {
    let script = [
        ("tax.ts", "export function addTax() {\n  return 1;\n}\n"),
        ("till.ts", "import { addTax } from './tax';\naddTax();\n"),
    ];
    let new = "import { addTax } from './tax';\nexport const a = addTax();\n";
    let alone = used("a.ts", new, &script);
    assert_eq!(alone, ["tax.ts: export function addTax() {"]);
    let go = "package tax\n\nfunc addTax() {}\n";
    let names = ["a.go", "b.go", "c.go", "d.go"].map(|path| (path, go));
    let mixed: Vec<_> = script.iter().chain(&names).copied().collect();
    assert_eq!(used("a.ts", new, &mixed), alone);
    let go = "package till\n\nfunc run() { addTax() }\n";
    assert_eq!(used("till/run.go", go, &script), [""; 0]);
}

#[test]
fn a_host_keeps_what_says_where_imports_lead() {
    let (path, old) = RUST[5];
    let new = old.replacen("Rate(1)", "Rate(2)", 1);
    let pull_request = change(&[(path, old, &new)], &[]);
    let has_use = ChangedNames::of(&pull_request.files, &pull_request.skipped).filter();
    assert!(has_use("crates/core/Cargo.toml", "[package]") && has_use("go.mod", "module a"));
    assert!(has_use("a.rs", "pub use tax::*;") && has_use("a.rs", "tax::rate()"));
    assert!(!has_use("a.rs", "// The tax is high.") && !has_use("a.rs", "separate()"));
}

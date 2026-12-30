//! What people see when a change makes code harder to follow.

use axum::http::Method;
use knightsaber_server::Mode;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::fake::{Trouble, file, findings};
use crate::faults::Site;
use crate::tickets::panel;

const LINE: &str = "**Harder to follow:** `Cart.total` in `cart.py` (complexity 16, was 15; longest block 16, was 15).";

/// `cart.py` with a method that had 15 conditions and now has `count`.
fn cart(count: usize) -> Value {
    let lines = |range: std::ops::Range<usize>, sign: &str| -> String {
        range
            .map(|at| format!("{sign}        if a == {at}: print({at})\n"))
            .collect()
    };
    let start = "class Cart:\n    def total(self, a):\n";
    let shown: String = start.lines().map(|line| format!(" {line}\n")).collect();
    let patch = format!(
        "@@ -1,17 +1,{} @@\n{shown}{}{}{}",
        count + 2,
        lines(0..count.min(15), " "),
        lines(count.min(15)..15, "-"),
        lines(15.min(count)..count, "+"),
    );
    json!({
        "filename": "cart.py", "status": "modified", "changes": 1, "sha": format!("cart-{count}"),
        "patch": patch.trim_end(), "blob": format!("{start}{}", lines(0..count, "")),
    })
}

async fn review(site: &Site, head: &str, files: Vec<Value>) -> String {
    site.fake.world().open(7, head, files);
    site.review(head).await
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_function_that_crosses_a_limit_is_one_line_and_changes_nothing_else(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    let other = || file("b.py", "b = 1");
    assert_eq!(
        review(&site, "aaa", vec![cart(14), other()]).await,
        "posted"
    );
    let without = site.summary();
    assert!(!without.contains("Harder to follow"), "{without}");
    let (check, calls) = (site.last_check(), site.fake.world().model_calls.len());

    assert_eq!(
        review(&site, "bbb", vec![cart(16), other()]).await,
        "posted"
    );
    let with = site.summary();
    assert_eq!(with.matches("Harder to follow").count(), 1, "{with}");
    let rest = with
        .replace(&format!("\n\n{LINE}"), "")
        .replace("bbb", "aaa");
    assert_eq!(rest, without, "the score and all other text are the same");
    assert_eq!(site.last_check(), check);
    let world = site.fake.world();
    assert!(world.inline.is_empty());
    assert_eq!(world.model_calls.len(), 2 * calls, "it asks no model");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_line_stays_until_its_file_changes_or_leaves(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    let other = |line| file("b.py", line);
    review(&site, "aaa", vec![cart(16), other("b = 1")]).await;
    assert!(site.summary().contains(LINE));
    // Only the other file is read again.
    assert_eq!(
        review(&site, "bbb", vec![cart(16), other("b = 2")]).await,
        "posted"
    );
    assert!(site.summary().contains(LINE));
    assert_eq!(
        review(&site, "ccc", vec![cart(14), other("b = 2")]).await,
        "posted"
    );
    assert!(!site.summary().contains("Harder to follow"));

    review(&site, "ddd", vec![cart(17), other("b = 2")]).await;
    assert!(site.summary().contains("complexity 17, was 15"));
    assert_eq!(review(&site, "eee", vec![other("b = 2")]).await, "skipped");
    assert!(!site.summary().contains("Harder to follow"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_panel_shows_it_in_silent_mode_too(pool: PgPool) {
    let site = Site::start(pool, Mode::Silent).await;
    let other = |line| file("b.py", line);
    let crossed = "complexity 16, was 15; longest block 16, was 15";
    let first = review(&site, "aaa", vec![cart(16), other("b = 1")]).await;
    assert_eq!(first, "saved");
    // Only the other file is read again.
    let second = review(&site, "bbb", vec![cart(16), other("total=(1")]).await;
    assert_eq!(second, "saved");
    assert!(site.fake.world().summaries.is_empty());
    for (head, is_broken) in [("aaa", false), ("bbb", true)] {
        let page = panel(&site, head).await;
        assert!(page.contains("Harder to follow"), "{page}");
        assert!(page.contains("Cart.total") && page.contains(crossed));
        assert_eq!(page.contains("Not read fully"), is_broken, "{page}");
    }
    review(&site, "ccc", vec![cart(14), other("b = 3")]).await;
    let page = panel(&site, "ccc").await;
    assert!(!page.contains("Harder to follow") && !page.contains("Not read fully"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_file_with_syntax_errors_is_named_and_reviewed_all_the_same(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    let line = "total=(1";
    site.fake.world().findings = findings(&[("a.py", line)]);
    // The answer gets lost once, so that the summary is written from what was stored.
    let trouble = Trouble::LoseReply;
    site.fake
        .world()
        .go_wrong(Method::POST, "/issues/7/comments", 1, trouble);
    assert_eq!(
        review(&site, "aaa", vec![file("a.py", line)]).await,
        "posted"
    );
    let shown = site.summary();
    let named = "Not read fully, because of syntax errors or syntax that knightsaber does not know: `a.py`.";
    assert!(shown.contains(named), "{shown}");
    assert!(!shown.contains("Not reviewed"), "{shown}");
    assert_eq!(site.fake.world().inline.len(), 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn code_that_nothing_uses_is_named_as_long_as_everything_was_read(pool: PgPool) {
    let site = Site::start(pool, Mode::Live).await;
    let script = "export function lonely() { return 1; }";
    let change = || vec![file("src/a.ts", script)];
    let tree = |head: &str, others: &[(&str, &str)]| {
        let mut world = site.fake.world();
        for (path, text) in [&[("src/a.ts", script)], others].concat() {
            world
                .tree
                .insert((head.to_owned(), path.to_owned()), text.to_owned());
        }
    };
    let title = "**No other code uses:** ";
    tree("aaa", &[]);
    review(&site, "aaa", change()).await;
    let summary = site.summary();
    assert!(
        summary.contains(title) && summary.contains("lonely"),
        "{summary}"
    );

    // Plain scripts are not read, so one of them can use it. The settings of a tool cannot.
    for (head, other, is_told) in [
        ("bbb", "src/old.js", false),
        ("ccc", "src/App.vue", false),
        ("ddd", "jest.config.js", true),
    ] {
        tree(head, &[(other, "import { lonely } from './a';\n")]);
        let own = vec![
            file("src/a.ts", script),
            file("b.py", &format!("b = '{head}'")),
        ];
        review(&site, head, own).await;
        assert_eq!(site.summary().contains(title), is_told, "{other}");
    }
    let page = panel(&site, "ddd").await;
    assert!(page.contains("No other code uses this"), "{page}");
}

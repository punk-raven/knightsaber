//! Pull requests whose rules or comments do not fit the code, from the webhook to the comment.

use axum::http::StatusCode;
use knightsaber_server::SettingsStore;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, sign_in};
use crate::calls::StoredCall;
use crate::fake::{archive_of_zeros, file, findings};
use crate::faults::Site;

const RULE: &str = "- Handlers call a service.";

/// Opens a pull request that adds a rule and a comment, in a repository with three handlers.
pub fn open(site: &Site, head: &str, in_archive: bool) {
    let mut world = site.fake.world();
    let comment = "wait(6)  # five seconds";
    let own = if in_archive { "AGENTS.md" } else { "OTHER.txt" };
    for (path, line) in [
        (own, RULE),
        ("src/a.py", "service.get()"),
        ("src/b.py", "db.get()"),
        ("src/c.py", "db.put()"),
    ] {
        let place = (head.to_owned(), path.to_owned());
        world.tree.insert(place, format!("{line}\n"));
    }
    let files = vec![file("AGENTS.md", RULE), file("src/d.py", comment)];
    world.open(7, head, files);
    world.findings = json!([]);
    world.rules = json!([{
        "file": 1, "quote": "Handlers call a service.", "rule": "Handlers call a service.",
        "question": "Is it so?", "topic": "architecture", "applies_to": ["src/**"],
        "kind": "review", "enforced_by": null,
    }]);
    world.searches = json!([{"rule": 1, "patterns": [r"service\.", r"^db\."], "is_ban": false}]);
    let verdicts = (1..).zip(["follows", "breaks", "breaks"]);
    let places = verdicts.map(
        |(place, verdict)| json!({"place": place, "reason": "", "line": 0, "verdict": verdict}),
    );
    let places: Vec<_> = places.collect();
    world.judgement = json!([{"rule": 1, "places": places, "outdated": false, "summary": ""}]);
    world.mismatches = json!([{
        "text": 1, "words": "five seconds", "proof": "wait(6)", "kind": "unit",
        "title": "The wait is longer", "explanation": "The code waits for 6.",
        "example": "A caller gives up too early.", "harm": "other",
    }]);
    let decisions = [1, 2].map(
        |number| json!({"finding": number, "reason": "", "tier": "comment", "same_cause_as": null}),
    );
    world.triage = json!({"ranking": [], "decisions": decisions});
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn rules_and_comments_that_do_not_fit_the_code_get_a_comment(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    open(&site, "aaa", true);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    {
        let world = site.fake.world();
        let text = |path: &str| {
            let mut comments = world.inline.iter();
            let comment = comments.find(|comment| comment["path"] == path);
            let comment =
                comment.unwrap_or_else(|| panic!("{:?} {:?}", world.inline, world.summaries));
            comment["body"].as_str().unwrap().to_owned()
        };
        let rule = text("AGENTS.md");
        for part in ["1 of 3 places", "src/b.py:1", "src/c.py:1"] {
            assert!(rule.contains(part), "{rule}");
        }
        assert!(text("src/d.py").contains("The wait is longer"));
    }
    let calls = StoredCall::all(&site.pool).await;
    for step in [
        "extract_rules",
        "weigh_rules",
        "check_comments",
        "doubt_comments",
    ] {
        assert!(calls.iter().any(|call| call.step == step), "{step}");
    }
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM rules")
        .fetch_one(&site.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0, "a rule of a pull request is not learned");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_rule_file_that_could_not_be_compared_is_named(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    open(&site, "aaa", false);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let note = "AGENTS.md was not compared with the code: its rules could not be read.";
    assert_eq!(site.notes("aaa").await, [note]);
    let world = site.fake.world();
    let summary = &world.summaries.last().unwrap().1;
    let line = "not compared with the code: `AGENTS.md` (its rules could not be read).";
    assert!(summary.contains(line), "{summary}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_check_that_is_switched_off_says_nothing(pool: PgPool) {
    let site = Site::with_finding(pool.clone()).await;
    let cookie = sign_in(&site.router).await;
    for body in ["rules=false", "comments=false", "comments=true"] {
        let switch = form("/settings/checks", &cookie, "same-origin", body);
        let response = site.router.clone().oneshot(switch).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{body}");
    }
    let stored = SettingsStore::new(pool).load().await.unwrap().docs;
    assert!(!stored.rules && stored.comments);

    open(&site, "aaa", true);
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let world = site.fake.world();
    let paths: Vec<_> = world.inline.iter().map(|own| &own["path"]).collect();
    assert_eq!(paths, ["src/d.py"]);
}

/// Switches the look at callers on, and reviews a change of `total`, which app.py uses.
async fn review_with_callers(site: &Site, cookie: &str, is_on: bool, more: &[(String, String)]) {
    let body = format!("callers={is_on}");
    let switch = form("/settings/checks", cookie, "same-origin", &body);
    let response = site.router.clone().oneshot(switch).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let shop = "def total(price):\n    return price\n";
    let mut change = file("shop.py", shop);
    change["status"] = json!("modified");
    let head = if is_on { "bbb" } else { "aaa" };
    change["sha"] = json!(format!("shop-{head}"));
    // A patch that was reviewed before is not reviewed again.
    change["patch"] = json!(format!(
        "@@ -1,2 +1,2 @@\n def total(price):\n-    return {head}\n+    return price"
    ));
    {
        let mut world = site.fake.world();
        let user = "from shop import total\n\nprint(total(1))\n";
        let own = [("app.py", user), ("shop.py", shop)];
        let own = own.map(|(path, text)| (path.to_owned(), text.to_owned()));
        for (path, text) in own.iter().chain(more) {
            let place = (head.to_owned(), path.clone());
            world.tree.insert(place, text.clone());
        }
        world.prompts.clear();
        world.open(7, head, vec![change]);
    }
    site.push(head).await;
    site.outcome(head).await;
    let world = site.fake.world();
    let mut prompts = world.prompts.iter();
    let sees = prompts.any(|text| text.contains("=== app.py (uses total) ==="));
    assert_eq!(sees, is_on, "{:?}", world.prompts);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_finder_sees_callers_once_it_is_switched_on(pool: PgPool) {
    let site = Site::with_finding(pool.clone()).await;
    let cookie = sign_in(&site.router).await;
    for is_on in [false, true] {
        review_with_callers(&site, &cookie, is_on, &[]).await;
    }
    let stored = SettingsStore::new(pool).load().await.unwrap();
    assert!(stored.shows_callers && stored.docs.rules);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn callers_are_found_in_a_repository_over_the_size_limit(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    let cookie = sign_in(&site.router).await;
    let text = "x = 1\n".repeat(160_000);
    let more: Vec<_> = (0..36)
        .map(|number| (format!("big/{number}.py"), text.clone()))
        .collect();
    review_with_callers(&site, &cookie, true, &more).await;
    assert_eq!(downloads(&site), 2);
}

/// How often the archive of the repository was downloaded.
fn downloads(site: &Site) -> usize {
    let world = site.fake.world();
    let asked = world.asked.iter();
    asked.filter(|path| path.contains("/tarball/")).count()
}

/// No choice of files makes the archive itself smaller, so asking for it again is of no use.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_archive_over_the_size_limit_is_downloaded_once(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    let cookie = sign_in(&site.router).await;
    site.fake.world().archive = Some(archive_of_zeros(513 << 20));
    let go = ("till.go", "package till\n");
    for (switch, head, change) in [
        ("", "aaa", go),
        ("", "bbb", ("README.md", "# Till\n")),
        ("callers=true", "ccc", go),
        ("lookups=true", "ddd", go),
    ] {
        if !switch.is_empty() {
            let switch = form("/settings/checks", &cookie, "same-origin", switch);
            let response = site.router.clone().oneshot(switch).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
        }
        site.fake.world().asked.clear();
        seen_for(&site, head, &[change], &[]).await;
        assert_eq!(downloads(&site), 1, "{head}");
        let note = "Reviewed without the rest of the repository: the repository is over the size \
                    limit.";
        assert_eq!(site.notes(head).await, [note]);
    }
}

/// A fix in one of two equal functions, once with the search for copies and once without.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_finder_hears_about_copies_once_it_is_switched_on(pool: PgPool) {
    let site = Site::with_finding(pool.clone()).await;
    let cookie = sign_in(&site.router).await;
    let function = |name: &str, start: &str| {
        format!(
            "def {name}(items, rate):\n    result = {start}\n    for item in items:\n        \
             if item.price > rate:\n            result = result + item.price * rate\n    \
             return result - rate\n"
        )
    };
    for (is_on, head) in [(false, "aaa"), (true, "bbb")] {
        let body = format!("copies={is_on}");
        let switch = form("/settings/checks", &cookie, "same-origin", &body);
        let response = site.router.clone().oneshot(switch).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let new = function("total", "first(items)");
        let mut change = file("shop.py", &new);
        change["status"] = json!("modified");
        change["sha"] = json!(format!("shop-{head}"));
        change["blob"] = json!(new);
        // A patch that was reviewed before is not reviewed again.
        change["patch"] = json!(format!(
            "@@ -1,3 +1,3 @@ {head}\n def total(items, rate):\n-    result = len(items)\n\
             +    result = first(items)\n     for item in items:"
        ));
        {
            let mut world = site.fake.world();
            let copy = function("total_of_order", "len(items)");
            for (path, text) in [("shop.py", new), ("order.py", copy)] {
                world.tree.insert((head.to_owned(), path.to_owned()), text);
            }
            world.prompts.clear();
            world.open(7, head, vec![change]);
        }
        site.push(head).await;
        assert_eq!(site.outcome(head).await, "posted");
        let seen = site.fake.world().prompts.join("\n");
        assert_eq!(seen.contains("order.py:1"), is_on, "{seen}");
    }
    let stored = SettingsStore::new(pool).load().await.unwrap();
    assert!(stored.finds_copies && !stored.shows_callers);
}

/// Whatever goes wrong with the guides, the bugs are told, and also what was not looked at.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn files_that_were_not_compared_with_the_guides_are_counted(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    site.fake.world().guide_findings = json!("an answer in the wrong shape");
    site.push("aaa").await;
    assert_eq!(site.outcome("aaa").await, "posted");
    let world = site.fake.world();
    assert_eq!(world.inline.len(), 1);
    let summary = &world.summaries.last().unwrap().1;
    let line = "1 file not compared with the guides: the model gave no usable answer.";
    assert!(summary.contains(line), "{summary}");
}

type Texts = [(String, String)];

/// Reviews new files in a repository with Go and Python, and returns what the finder saw.
async fn seen_for(site: &Site, head: &str, new: &[(&str, &str)], more: &Texts) -> String {
    let known = [
        ("go.mod", "module github.com/acme/shop\n"),
        ("tax/rate.go", "package tax\n\nfunc AddRate() {}\n"),
        ("tax.py", "def add_tax():\n    pass\n"),
    ];
    let change = |(path, text): &(&str, &str)| {
        let mut change = file(path, text);
        let added: String = text.lines().map(|line| format!("\n+{line}")).collect();
        change["patch"] = json!(format!("@@ -0,0 +1,{} @@{added}", text.lines().count()));
        change["sha"] = json!(path.replace(['/', '.'], "-") + head);
        change["blob"] = json!(text);
        change
    };
    {
        let mut world = site.fake.world();
        let own = known.iter().chain(new);
        let own = own.map(|(path, text)| ((*path).to_owned(), (*text).to_owned()));
        for (path, text) in own.chain(more.iter().cloned()) {
            world.tree.insert((head.to_owned(), path), text);
        }
        world.prompts.clear();
        world.open(7, head, new.iter().map(change).collect());
    }
    site.push(head).await;
    site.outcome(head).await;
    site.fake.world().prompts.join("\n")
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_finder_sees_definitions_in_go_when_go_changes(pool: PgPool) {
    let site = Site::with_finding(pool).await;
    let go = "package till\n\nimport \"github.com/acme/shop/tax\"\n\nvar x = tax.AddRate()\n";
    let (go, python) = (("till/till.go", go), ("till.py", "x = add_tax()\n"));
    let seen = seen_for(&site, "aaa", &[go, python], &[]).await;
    assert!(seen.contains("func AddRate() {}"), "{seen}");
    assert!(seen.contains("def add_tax()"), "{seen}");
    // More Go than fits takes nothing from Python.
    let text = "// x\n".repeat(200_000);
    let more = (0..36).map(|number| (format!("big/{number}.go"), text.clone()));
    let more: Vec<_> = more.collect();
    let seen = seen_for(&site, "bbb", &[go, python], &more).await;
    assert!(!seen.contains("func AddRate() {}") && seen.contains("def add_tax()"));
}

/// The verifier would leave the finding out, unless it sees a file in another language.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_check_looks_up_what_is_unclear_once_it_is_switched_on(pool: PgPool) {
    let site = Site::with_finding(pool.clone()).await;
    let cookie = sign_in(&site.router).await;
    let verdict = |ruling: &str, proof: &str| {
        json!([{"finding": 1, "proof": proof, "reason": "Seen.", "ruling": ruling,
                "impact": "low", "repeats": null}])
    };
    for (is_on, head) in [(false, "aaa"), (true, "bbb")] {
        let body = format!("lookups={is_on}");
        let switch = form("/settings/checks", &cookie, "same-origin", &body);
        let response = site.router.clone().oneshot(switch).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let line = format!("total({head})");
        {
            let mut world = site.fake.world();
            world.open(7, head, vec![file("a.py", &line)]);
            let store = (head.to_owned(), "shop/store.go".to_owned());
            world
                .tree
                .insert(store, "func total() int {\n\treturn 0\n}\n".into());
            world.findings = findings(&[("a.py", &line)]);
            world.verdicts = verdict("unclear", "");
            world.lookups =
                json!([{"finding": 1, "path": "shop", "line": null, "text": "func total"}]);
            world.later_verdicts = verdict("confirmed", "return 0");
            world.verifier_prompts.clear();
        }
        site.push(head).await;
        assert_eq!(site.outcome(head).await, "posted");
        let world = site.fake.world();
        assert_eq!(world.inline.len(), usize::from(is_on), "{:?}", world.inline);
        assert_eq!(world.verifier_prompts.len(), 1 + usize::from(is_on));
        let last = world.verifier_prompts.last().unwrap();
        assert_eq!(last.contains("=== shop/store.go ==="), is_on, "{last}");
    }
    let stored = SettingsStore::new(pool).load().await.unwrap();
    assert!(stored.looks_up && !stored.shows_callers);
}

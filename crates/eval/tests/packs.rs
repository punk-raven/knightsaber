//! The rule packs on small samples. `packs/<key>` has a file with planted mistakes, whose lines end in
//! `<<< <rule>`, and one that does similar things right.

#![expect(clippy::unwrap_used, reason = "a panic is how a test helper fails")]

use std::collections::BTreeSet;
use std::sync::Arc;

use clap::Parser;
use futures_util::{StreamExt, stream};
use knightsaber::budget::RunBudget;
use knightsaber::models::ModelArgs;
use knightsaber_core::diff::parse;
use knightsaber_core::finding::Finding;
use knightsaber_engine::knowledge::{PACKS, RuleBook, pack, pack_rule, pack_rules};
use knightsaber_engine::{
    ChangedFile, Crew, FinderMemory, Prompts, PullRequest, ReviewOptions, guide_requests, review,
};

/// The most that a try of all packs with real models may cost.
const MAX_USD: f64 = 3.0;
/// How far from the planted line a finding may begin. Mistakes often span a few lines.
const NEAR: u32 = 4;
const PARALLEL_SAMPLES: usize = 4;

struct Sample {
    pack: &'static str,
    /// Other packs that are for the same file.
    also: &'static [&'static str],
    path: &'static str,
    planted: &'static str,
    clean: &'static str,
}

const SAMPLES: &[Sample] = &[
    Sample {
        pack: "go",
        also: &["go-style", "readable", "go-google"],
        path: "store/store.go",
        planted: include_str!("packs/go/planted.go"),
        clean: include_str!("packs/go/clean.go"),
    },
    Sample {
        pack: "go-style",
        also: &["go-google"],
        path: "store/pages_test.go",
        planted: include_str!("packs/go-style/planted_test.go"),
        clean: include_str!("packs/go-style/clean_test.go"),
    },
    Sample {
        pack: "readable",
        also: &[],
        path: "shop/Shop.kt",
        planted: include_str!("packs/readable/planted.kt"),
        clean: include_str!("packs/readable/clean.kt"),
    },
    Sample {
        pack: "sql",
        also: &["sql-style"],
        path: "db/migrations/0042_billing.sql",
        planted: include_str!("packs/sql/planted.sql"),
        clean: include_str!("packs/sql/clean.sql"),
    },
    Sample {
        pack: "github-workflows",
        also: &[],
        path: ".github/workflows/preview.yml",
        planted: include_str!("packs/github-workflows/planted.yml"),
        clean: include_str!("packs/github-workflows/clean.yml"),
    },
    Sample {
        pack: "ai-apps",
        also: &["readable", "python", "python-style"],
        path: "desk/assistant.py",
        planted: include_str!("packs/ai-apps/planted.py"),
        clean: include_str!("packs/ai-apps/clean.py"),
    },
    Sample {
        pack: "typescript",
        also: &["readable", "typescript-style"],
        path: "src/order.tsx",
        planted: include_str!("packs/typescript/planted.tsx"),
        clean: include_str!("packs/typescript/clean.tsx"),
    },
    Sample {
        pack: "python",
        also: &["readable", "python-style"],
        path: "shop/orders.py",
        planted: include_str!("packs/python/planted.py"),
        clean: include_str!("packs/python/clean.py"),
    },
    Sample {
        pack: "rust",
        also: &["readable", "rust-style"],
        path: "src/shop.rs",
        planted: include_str!("packs/rust/planted.rs"),
        clean: include_str!("packs/rust/clean.rs"),
    },
    Sample {
        pack: "java",
        also: &["readable", "java-style"],
        path: "src/com/example/depot/Depot.java",
        planted: include_str!("packs/java/planted.java"),
        clean: include_str!("packs/java/clean.java"),
    },
    Sample {
        pack: "shell",
        also: &["shell-style"],
        path: "bin/backup.sh",
        planted: include_str!("packs/shell/planted.sh"),
        clean: include_str!("packs/shell/clean.sh"),
    },
    Sample {
        pack: "sql-style",
        also: &["sql"],
        path: "reports/shipments.sql",
        planted: include_str!("packs/sql-style/planted.sql"),
        clean: include_str!("packs/sql-style/clean.sql"),
    },
    Sample {
        pack: "python-style",
        also: &["readable", "python"],
        path: "tours/planner.py",
        planted: include_str!("packs/python-style/planted.py"),
        clean: include_str!("packs/python-style/clean.py"),
    },
    Sample {
        pack: "typescript-style",
        also: &["readable", "typescript"],
        path: "src/booking.ts",
        planted: include_str!("packs/typescript-style/planted.ts"),
        clean: include_str!("packs/typescript-style/clean.ts"),
    },
    Sample {
        pack: "java-style",
        also: &["readable", "java"],
        path: "src/com/example/library/Shelf.java",
        planted: include_str!("packs/java-style/planted.java"),
        clean: include_str!("packs/java-style/clean.java"),
    },
    Sample {
        pack: "shell-style",
        also: &["shell"],
        path: "bin/publish.sh",
        planted: include_str!("packs/shell-style/planted.sh"),
        clean: include_str!("packs/shell-style/clean.sh"),
    },
    Sample {
        pack: "go-google",
        also: &["go", "go-style", "readable"],
        path: "ferrytest/ferrytest.go",
        planted: include_str!("packs/go-google/planted.go"),
        clean: include_str!("packs/go-google/clean.go"),
    },
    Sample {
        pack: "rust-style",
        also: &["readable", "rust"],
        path: "src/kitchen.rs",
        planted: include_str!("packs/rust-style/planted.rs"),
        clean: include_str!("packs/rust-style/clean.rs"),
    },
    Sample {
        pack: "javascript-style",
        also: &["readable", "typescript"],
        path: "src/trip.js",
        planted: include_str!("packs/javascript-style/planted.js"),
        clean: include_str!("packs/javascript-style/clean.js"),
    },
];

impl Sample {
    /// The file without the marks, and the line of each planted mistake with its rule.
    fn planted(&self) -> (String, Vec<(u32, &'static str)>) {
        let mut code = String::new();
        let mut mistakes = Vec::new();
        for (number, line) in (1..).zip(self.planted.lines()) {
            let (line, rule) = match line.split_once(" <<< ") {
                Some((line, rule)) => (line, Some(rule)),
                None => (line, None),
            };
            mistakes.extend(rule.map(|rule| (number, rule)));
            code.push_str(line);
            code.push('\n');
        }
        (code, mistakes)
    }
}

/// A pull request that adds one file.
fn adds(path: &str, content: &str) -> PullRequest {
    let count = content.lines().count();
    let lines: String = content.lines().map(|line| format!("+{line}\n")).collect();
    let diff = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{count} @@\n{lines}"
    );
    PullRequest {
        title: "Add a file".into(),
        files: vec![ChangedFile {
            diff: parse(&diff).unwrap().remove(0),
            content: Some(content.into()),
            already_reviewed: false,
        }],
        ..PullRequest::default()
    }
}

/// The options with these packs on, and the id of each rule by its number less one.
fn with_packs(keys: &[&str]) -> (ReviewOptions, Vec<&'static str>) {
    let keys: BTreeSet<String> = keys.iter().map(|&key| key.to_owned()).collect();
    let off = BTreeSet::new();
    let ids = pack_rules(&keys, &off)
        .iter()
        .map(|rule| rule.pack.unwrap().id)
        .collect();
    let options = ReviewOptions {
        rules: RuleBook::of_packs(&keys, &off),
        summarize: false,
        ..ReviewOptions::default()
    };
    (options, ids)
}

/// All that is asked about the guides, one request after the other.
fn asked(options: &ReviewOptions, change: &PullRequest) -> String {
    let requests = guide_requests(&Prompts::default(), options, change);
    let requests = requests.into_iter().map(|own| own.user);
    requests.collect()
}

#[test]
fn every_rule_of_every_pack_has_a_planted_mistake() {
    let sampled: Vec<&str> = SAMPLES.iter().map(|sample| sample.pack).collect();
    let packs: Vec<&str> = PACKS.iter().map(|pack| pack.key).collect();
    assert_eq!(sampled, packs);
    for sample in SAMPLES {
        let (code, mistakes) = sample.planted();
        assert!(!code.contains("<<<") && !sample.clean.contains("<<<"));
        let planted: BTreeSet<&str> = mistakes.iter().map(|(_, rule)| *rule).collect();
        let rules = pack(sample.pack).unwrap().rules.iter();
        let rules: BTreeSet<&str> = rules.map(|rule| rule.id).collect();
        assert_eq!(planted, rules, "{}", sample.pack);
    }
}

#[test]
fn the_rules_of_a_pack_reach_the_request_for_its_files_and_no_other() {
    let every: Vec<&str> = PACKS.iter().map(|pack| pack.key).collect();
    let (every, _) = with_packs(&every);
    for sample in SAMPLES {
        let change = adds(sample.path, &sample.planted().0);
        let sent = asked(&every, &change);
        for pack in PACKS {
            let is_own = pack.key == sample.pack;
            let heading = format!("\n{} (for ", pack.name);
            let is_for_it = is_own || sample.also.contains(&pack.key);
            assert_eq!(sent.contains(&heading), is_for_it, "{}", sample.path);
            if is_for_it && !is_own {
                continue;
            }
            for rule in pack.rules {
                assert_eq!(sent.contains(rule.text), is_own, "{}", rule.id);
                // Two guides can have the same reason for a rule.
                assert!(!is_own || sent.contains(rule.reason), "{}", rule.id);
            }
        }
        let own = pack(sample.pack).unwrap();
        // A pack of mistakes has room for all of its examples, and none looks like a secret that has
        // to be hidden. Those of a guide only go to the check of a finding.
        let (own_only, _) = with_packs(&[sample.pack]);
        let alone = asked(&own_only, &change);
        let added = |text: &str| alone.matches(text).count();
        let examples = if own.is_style { 0 } else { own.rules.len() };
        assert_eq!(added(". Bad example: "), examples, "{}", sample.pack);
        assert_eq!(added(". Good example: "), examples, "{}", sample.pack);
        assert_eq!(added("[REDACTED SECRET]"), 0, "{}", sample.pack);
    }
    // Nothing is asked about a file that no pack is for.
    let change = adds("notes/plan.txt", "Buy milk.\n");
    assert_eq!(asked(&every, &change), "");
}

/// Everything else would only cost money and draw the attention away from what matters.
#[test]
fn a_small_change_gets_only_the_rules_that_it_can_break() {
    let (options, _) = with_packs(&["go", "go-style", "readable"]);
    let sent = asked(
        &options,
        &adds("a.go", "package a\n\nfunc f() { total += price }\n"),
    );
    let has = |id: &str| {
        let text = pack_rule(id).unwrap().1.text;
        sent.contains(text)
    };
    assert!(has("go/ignored-error") && has("readable/primitive-obsession"));
    for id in [
        "go/day-as-24-hours",
        "go-style/import-order",
        "readable/magic-number",
        "readable/missing-guard-clause",
        "readable/awkward-interface",
    ] {
        assert!(!has(id), "{id}");
    }
    let sent = asked(
        &options,
        &adds("b.go", "package a\n\nfunc f() { total += price * 47 }\n"),
    );
    assert!(sent.contains(pack_rule("readable/magic-number").unwrap().1.text));
}

#[derive(Parser)]
struct Models {
    #[command(flatten)]
    models: ModelArgs,
}

/// Reviews both files of a sample, prints what came out and counts what is wrong.
async fn try_out(crew: &Crew, sample: &Sample) -> usize {
    let (mut options, ids) = with_packs(&[sample.pack]);
    // Everything that is kept counts, and not only what would be posted.
    options.max_findings = 50;
    options.max_minor = 50;
    let (planted, mistakes) = sample.planted();
    let mut wrong = 0;
    for (code, mistakes) in [(planted.as_str(), &mistakes[..]), (sample.clean, &[])] {
        let change = adds(sample.path, code);
        let memory = FinderMemory::default();
        let review = review(crew, &options, &change, &memory).await.unwrap();
        assert!(review.not_reviewed.is_empty(), "{:?}", review.not_reviewed);
        assert!(review.guide_gaps.is_empty(), "{:?}", review.guide_gaps);
        let named = |finding: &Finding| {
            let number = usize::try_from(finding.rule?.0).unwrap();
            Some((finding.start_line, ids[number - 1]))
        };
        let hits = |(line, rule): &(u32, &str), (at, other): &(u32, &str)| {
            rule == other && line.abs_diff(*at) <= NEAR
        };
        let placed = review.findings.iter().chain(&review.minor);
        let kept: Vec<_> = placed.filter_map(|own| named(&own.finding)).collect();
        for own in mistakes {
            let is_found = kept.iter().any(|other| hits(own, other));
            let mut dropped = review.dropped.iter();
            let dropped = dropped.find(|other| {
                !is_found && named(&other.finding).is_some_and(|other| hits(own, &other))
            });
            let why = dropped.map_or(String::new(), |other| {
                format!(", dropped as {:?}: {}", other.cause, other.reason)
            });
            println!("{} line {}: found={is_found}{why}", own.1, own.0);
            wrong += usize::from(!is_found);
        }
        for own in &kept {
            if !mistakes.iter().any(|other| hits(own, other)) {
                println!("{} line {}: reported without a mistake", own.1, own.0);
                wrong += 1;
            }
        }
    }
    wrong
}

/// Run it with the models and the key in the environment, as docs/development.md says.
#[tokio::test]
#[ignore = "asks real models, which costs money"]
async fn packs_find_what_was_planted_and_are_silent_on_clean_code() {
    let budget = Arc::new(RunBudget::new(MAX_USD));
    let Models { models } = Models::parse_from(["packs"]);
    let crew = models.connect_within(&budget).unwrap();
    let tries = SAMPLES.iter().map(|sample| try_out(&crew, sample));
    let mut tries = stream::iter(tries).buffered(PARALLEL_SAMPLES);
    let mut wrong = 0;
    while let Some(own) = tries.next().await {
        wrong += own;
    }
    let spent = budget.spent();
    println!("wrong={wrong} calls={} usd={:.3}", spent.calls, spent.usd);
    assert_eq!(wrong, 0);
}

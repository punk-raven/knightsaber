//! The rule packs on small samples. `packs/<key>` has a file with planted mistakes, whose lines end in
//! `<<< <rule>`, and one that does similar things right.

#![expect(clippy::unwrap_used, reason = "a panic is how a test helper fails")]

use std::collections::BTreeSet;
use std::sync::Arc;

use clap::Parser;
use knightsaber::budget::RunBudget;
use knightsaber::models::ModelArgs;
use knightsaber_core::diff::parse;
use knightsaber_core::finding::RuleId;
use knightsaber_engine::knowledge::{PACKS, RuleBook, pack, pack_rules};
use knightsaber_engine::{
    ChangedFile, FinderMemory, FinderRequest, Prompts, PullRequest, ReviewOptions, finder_requests,
    review,
};

/// The most that a try of all packs with real models may cost.
const MAX_USD: f64 = 3.0;
/// How far from the planted line a finding may begin. Mistakes often span a few lines.
const NEAR: u32 = 4;

struct Sample {
    pack: &'static str,
    path: &'static str,
    planted: &'static str,
    clean: &'static str,
}

const SAMPLES: &[Sample] = &[
    Sample {
        pack: "go",
        path: "store/store.go",
        planted: include_str!("packs/go/planted.go"),
        clean: include_str!("packs/go/clean.go"),
    },
    Sample {
        pack: "sql",
        path: "db/migrations/0042_billing.sql",
        planted: include_str!("packs/sql/planted.sql"),
        clean: include_str!("packs/sql/clean.sql"),
    },
    Sample {
        pack: "github-workflows",
        path: ".github/workflows/preview.yml",
        planted: include_str!("packs/github-workflows/planted.yml"),
        clean: include_str!("packs/github-workflows/clean.yml"),
    },
    Sample {
        pack: "typescript",
        path: "src/order.tsx",
        planted: include_str!("packs/typescript/planted.tsx"),
        clean: include_str!("packs/typescript/clean.tsx"),
    },
    Sample {
        pack: "python",
        path: "shop/orders.py",
        planted: include_str!("packs/python/planted.py"),
        clean: include_str!("packs/python/clean.py"),
    },
    Sample {
        pack: "rust",
        path: "src/shop.rs",
        planted: include_str!("packs/rust/planted.rs"),
        clean: include_str!("packs/rust/clean.rs"),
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
    let mut rules = pack_rules(&keys, &BTreeSet::new());
    for (number, rule) in (1..).zip(&mut rules) {
        rule.id = RuleId(number);
    }
    let ids = rules.iter().map(|rule| rule.pack.unwrap().id).collect();
    let options = ReviewOptions {
        rules: RuleBook::new(rules),
        summarize: false,
        ..ReviewOptions::default()
    };
    (options, ids)
}

fn request(options: &ReviewOptions, change: &PullRequest) -> FinderRequest {
    let mut requests = finder_requests(&Prompts::default(), options, change);
    assert_eq!(requests.len(), 1);
    requests.remove(0)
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
    let (none, _) = with_packs(&[]);
    for sample in SAMPLES {
        let change = adds(sample.path, &sample.planted().0);
        let sent = request(&every, &change);
        for pack in PACKS {
            let is_own = pack.key == sample.pack;
            let heading = format!("\n{} (for ", pack.name);
            assert_eq!(sent.user.contains(&heading), is_own, "{}", sample.path);
            for rule in pack.rules {
                assert_eq!(sent.user.contains(rule.text), is_own, "{}", rule.id);
                assert_eq!(sent.user.contains(rule.reason), is_own, "{}", rule.id);
            }
        }
        assert!(sent.system.contains("under Rule packs"));
        // A pack has room for all of its examples, and none looks like a secret that has to be hidden.
        let without = request(&none, &change);
        let added =
            |text: &str| sent.user.matches(text).count() - without.user.matches(text).count();
        assert_eq!(added(". Bad example: "), 10, "{}", sample.pack);
        assert_eq!(added(". Good example: "), 10, "{}", sample.pack);
        assert_eq!(added("[REDACTED SECRET]"), 0, "{}", sample.pack);
    }
    // To the byte, for a file that no pack is for.
    let change = adds("notes/plan.txt", "Buy milk.\n");
    let (with, without) = (request(&every, &change), request(&none, &change));
    assert_eq!((with.system, with.user), (without.system, without.user));
}

#[derive(Parser)]
struct Models {
    #[command(flatten)]
    models: ModelArgs,
}

/// Run it with the models and the key in the environment, as docs/development.md says.
#[tokio::test]
#[ignore = "asks real models, which costs money"]
async fn packs_find_what_was_planted_and_are_silent_on_clean_code() {
    let budget = Arc::new(RunBudget::new(MAX_USD));
    let Models { models } = Models::parse_from(["packs"]);
    let crew = models.connect_within(&budget).unwrap();
    let mut wrong = 0;
    for sample in SAMPLES {
        let (mut options, ids) = with_packs(&[sample.pack]);
        // Everything that is kept counts, and not only what would be posted.
        options.max_findings = 50;
        options.max_minor = 50;
        let (planted, mistakes) = sample.planted();
        for (code, mistakes) in [(planted.as_str(), &mistakes[..]), (sample.clean, &[])] {
            let change = adds(sample.path, code);
            let memory = FinderMemory::default();
            let review = review(&crew, &options, &change, &memory).await.unwrap();
            assert!(review.not_reviewed.is_empty(), "{:?}", review.not_reviewed);
            let placed = review.findings.iter().chain(&review.minor);
            let named: Vec<(u32, &str)> = placed
                .filter_map(|placed| {
                    let number = usize::try_from(placed.finding.rule?.0).unwrap();
                    Some((placed.finding.start_line, ids[number - 1]))
                })
                .collect();
            let hits = |(line, rule): &(u32, &str), (at, other): &(u32, &str)| {
                rule == other && line.abs_diff(*at) <= NEAR
            };
            for own in mistakes {
                let is_found = named.iter().any(|other| hits(own, other));
                println!("{} line {}: found={is_found}", own.1, own.0);
                wrong += u32::from(!is_found);
            }
            for own in &named {
                if !mistakes.iter().any(|other| hits(own, other)) {
                    println!("{} line {}: reported without a mistake", own.1, own.0);
                    wrong += 1;
                }
            }
        }
    }
    let spent = budget.spent();
    println!("wrong={wrong} calls={} usd={:.3}", spent.calls, spent.usd);
    assert_eq!(wrong, 0);
}

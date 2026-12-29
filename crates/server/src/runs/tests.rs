use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use knightsaber_engine::FindingCalls;
use knightsaber_llm::{CallLog, CallRecord, CallShare, GatewayKind, HttpClient, Purpose, Usage};

use super::*;
use crate::MIGRATIONS;
use crate::calls::{AttemptLog, Payer};
use crate::prompts::PromptsUsed;
use crate::providers::{EnvKeys, Providers};
use crate::record::test_util::stored;
use crate::settings::{ModelChoice, Settings, StepModels};

/// Adds a review of repository 9 and returns its number.
async fn review(pool: &PgPool, number: i64, status: &str, days_ago: i32) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                              created_at)
         VALUES (5, 9, 'acme/web', $1, 'aaa', 'main', $2::review_status,
                 now() - make_interval(days => $3))
         RETURNING id",
    )
    .bind(number)
    .bind(status)
    .bind(days_ago)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn reading(pool: &PgPool, repo_id: i64, status: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO rule_readings (installation_id, repo_id, repo, status, limit_usd, rule_count)
         VALUES (5, $1, 'acme/billing', $2::reading_status, 1, 12) RETURNING id",
    )
    .bind(repo_id)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn change(pool: &PgPool, sql: &'static str, id: i64) {
    sqlx::query(sql).bind(id).execute(pool).await.unwrap();
}

fn call(step: CallStep, thinking_tokens: Option<u64>) -> CallRecord {
    CallRecord {
        purpose: Purpose::of(step),
        shares: vec![CallShare {
            gateway: GatewayKind::OpenRouter,
            model: "vendor/model".into(),
            turns: 1,
            usage: Usage {
                input_tokens: 100,
                output_tokens: 30,
                thinking_tokens,
                ..Usage::default()
            },
            cost_usd: 0.25,
            estimated_usd: 0.0,
            problem: None,
        }],
        took: Duration::from_millis(5),
        problem: None,
    }
}

fn log(pool: &PgPool, work: Work, claim: i32) -> Arc<dyn CallLog> {
    AttemptLog::start(
        pool.clone(),
        providers(pool),
        Vec::new(),
        Payer::Work(work),
        claim,
        PromptsUsed::default(),
    )
}

fn providers(pool: &PgPool) -> Providers {
    let http = HttpClient::new().unwrap();
    let env = EnvKeys::default().with(GatewayKind::OpenRouter, "key", None);
    Providers::new(pool.clone(), http, env, None)
}

async fn works(runs: &Runs, filter: RunFilter) -> Vec<Work> {
    let list = runs.list(&filter, None, 50).await.unwrap();
    let totals = runs.totals(&filter).await.unwrap();
    assert_eq!(totals.runs, list.len() as i64, "{filter:?}");
    list.iter().map(Run::work).collect()
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_run_adds_up_all_its_attempts_and_says_what_it_does_not_know(pool: PgPool) {
    let id = review(&pool, 7, "posted", 0).await;
    let work = Work::Review(id);
    let first = log(&pool, work, 1);
    let mut cut_off = call(CallStep::Find, Some(20));
    cut_off.problem = Some(CallProblem::CutOff);
    cut_off.shares[0].turns = 3;
    // Far longer than a slow machine needs to record them.
    cut_off.took = Duration::from_secs(1_000);
    first.record(cut_off).await.unwrap();
    let second = log(&pool, work, 2);
    let mut again = call(CallStep::Find, None);
    again.purpose = again.purpose.in_part(2).after(Some(CallProblem::CutOff));
    again.took = Duration::from_secs(2_000);
    second.record(again).await.unwrap();
    change(
        &pool,
        "UPDATE reviews SET spent_usd = 0.75 WHERE id = $1",
        id,
    )
    .await;

    let runs = Runs::new(pool.clone());
    let (run, calls) = runs.run(work).await.unwrap().unwrap();
    assert_eq!(
        run.spent,
        Spent {
            calls: 2,
            turns: 4,
            input_tokens: Some(200),
            output_tokens: Some(60),
            thinking_tokens: Some(20),
            hides_thinking: true,
            cost_usd: 0.75,
            worked_ms: 3_000_000,
        }
    );
    let [first, second] = &calls[..] else {
        panic!("{calls:?}");
    };
    assert_eq!((first.claim, first.thinking_tokens), (1, Some(20)));
    assert_eq!(first.problem.as_deref(), Some(&CallProblem::CutOff));
    assert_eq!((second.part, second.thinking_tokens), (Some(2), None));
    assert_eq!(second.asked_again.as_deref(), Some(&CallProblem::CutOff));
    assert_eq!(second.offset_ms, 0);

    // A review and a reading can have the same number.
    let same = reading(&pool, 9, "done").await;
    assert_eq!(same, id);
    let (run, calls) = runs.run(Work::Reading(same)).await.unwrap().unwrap();
    assert_eq!((run.spent.calls, run.rule_count), (0, Some(12)));
    assert_eq!(run.spent.input_tokens, None);
    assert!(calls.is_empty());
    assert!(runs.run(Work::Review(99)).await.unwrap().is_none());

    change(&pool, "DELETE FROM reviews WHERE id = $1", id).await;
    let left = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls");
    assert_eq!(left.fetch_one(&pool).await.unwrap(), 0);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn runs_are_filtered_and_added_up(pool: PgPool) {
    let old = review(&pool, 1, "posted", 9).await;
    let failed = review(&pool, 2, "failed", 3).await;
    let partial = review(&pool, 3, "saved", 2).await;
    let skipped = review(&pool, 4, "superseded", 1).await;
    let read = reading(&pool, 8, "done").await;
    change(
        &pool,
        "UPDATE reviews SET input_tokens = 1000, output_tokens = 500, spent_usd = 2 WHERE id = $1",
        old,
    )
    .await;
    change(
        &pool,
        "UPDATE reviews SET title = '50% Off_sale', author = 'kim', is_partial = true WHERE id = $1",
        partial,
    )
    .await;
    let mut findings = [stored(), stored(), stored(), stored()];
    findings[0].severity = knightsaber_core::finding::Severity::ShouldFix;
    findings[1].severity = knightsaber_core::finding::Severity::ShouldFix;
    findings[1].mark = Some(crate::record::Mark::Useful);
    findings[2].kind = crate::record::FindingKind::Minor;
    findings[3].severity = knightsaber_core::finding::Severity::MustFix;
    findings[3].carried = true;
    sqlx::query("UPDATE reviews SET findings = $1 WHERE id = $2")
        .bind(Json(&findings))
        .bind(partial)
        .execute(&pool)
        .await
        .unwrap();
    let called = log(&pool, Work::Review(failed), 1);
    called.record(call(CallStep::Find, Some(0))).await.unwrap();
    let called = log(&pool, Work::Reading(read), 1);
    called
        .record(call(CallStep::ExtractRules, Some(0)))
        .await
        .unwrap();

    let runs = Runs::new(pool.clone());
    let all = RunFilter::default();
    let [old, failed, partial, skipped] = [old, failed, partial, skipped].map(Work::Review);
    let read = Work::Reading(read);
    let newest_first = [read, skipped, partial, failed, old];
    assert_eq!(works(&runs, all.clone()).await, newest_first);
    let filtered = |change: fn(&mut RunFilter)| {
        let mut filter = RunFilter::default();
        change(&mut filter);
        works(&runs, filter)
    };
    let kind = filtered(|filter| filter.kind = Some(RunKind::Reading));
    assert_eq!(kind.await, [read]);
    let reviews = filtered(|filter| filter.kind = Some(RunKind::Review));
    assert_eq!(reviews.await, newest_first[1..]);
    let repo = filtered(|filter| filter.repo_ids = vec![8]);
    assert_eq!(repo.await, [read]);
    let both = filtered(|filter| filter.repo_ids = vec![8, 9]);
    assert_eq!(both.await, newest_first);
    let week = filtered(|filter| filter.days = Some(7));
    assert_eq!(week.await, newest_first[..4]);
    for (result, expected) in [
        (RunResult::Done, vec![read, old]),
        (RunResult::Partial, vec![partial]),
        (RunResult::Failed, vec![failed]),
        (RunResult::Skipped, vec![skipped]),
        (RunResult::Running, vec![]),
    ] {
        let filter = RunFilter {
            result: Some(result),
            ..RunFilter::default()
        };
        assert_eq!(works(&runs, filter).await, expected, "{result:?}");
    }
    for (search, expected) in [
        (" off_SALE ", vec![partial]),
        ("50% o", vec![partial]),
        ("5_%", vec![]),
        ("#4", vec![skipped]),
        ("2", vec![failed]),
        ("\0", newest_first[2..3].to_vec()),
    ] {
        let filter = RunFilter {
            search: search.into(),
            ..RunFilter::default()
        };
        assert_eq!(works(&runs, filter).await, expected, "{search:?}");
    }
    let author = filtered(|filter| filter.author = Some("kim".into()));
    assert_eq!(author.await, [partial]);
    for (weight, expected) in [
        (Weight::ShouldFix, vec![partial]),
        (Weight::Minor, vec![partial]),
        // An earlier review reported it.
        (Weight::MustFix, vec![]),
    ] {
        let filter = RunFilter {
            weight: Some(weight),
            ..RunFilter::default()
        };
        assert_eq!(works(&runs, filter).await, expected, "{weight:?}");
    }

    let (run, _) = runs.run(partial).await.unwrap().unwrap();
    let counts = (run.must_fix, run.should_fix, run.minor, run.marked);
    assert_eq!(counts, (0, 2, 1, 1));
    assert_eq!(run.still_open, 1);
    // The totals of a review from before calls were recorded count too.
    let totals = Totals {
        runs: 5,
        failed: 1,
        tokens: 1_500 + 2 * 130,
        cost_usd: 2.0,
    };
    assert_eq!(runs.totals(&all).await.unwrap(), totals);
    let repos = runs.repos(&all).await.unwrap();
    let repos: Vec<_> = repos
        .iter()
        .map(|repo| (repo.repo_id, repo.repo.as_str(), repo.runs))
        .collect();
    assert_eq!(repos, [(8, "acme/billing", 1), (9, "acme/web", 4)]);
    assert_eq!(runs.authors(&all).await.unwrap(), ["kim"]);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn pages_of_a_list_leave_out_and_repeat_nothing(pool: PgPool) {
    for number in 1..=4 {
        review(&pool, number, "posted", 1).await;
        reading(&pool, number, "done").await;
    }
    // The hardest case is that all came at once.
    for sql in [
        "UPDATE reviews SET created_at = '2026-01-02 03:04:05.123456Z'",
        "UPDATE rule_readings SET created_at = '2026-01-02 03:04:05.123456Z'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let runs = Runs::new(pool);
    let all = RunFilter::default();
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = runs.list(&all, after, 3).await.unwrap();
        let Some(last) = page.last() else { break };
        // As it stands in the link to the next page.
        after = Some(last.position().to_string().parse().unwrap());
        seen.extend(page.iter().map(Run::work));
    }
    assert_eq!(seen.len(), 8);
    assert_eq!(seen, works(&runs, all).await);
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_review_shows_which_calls_its_findings_share(pool: PgPool) {
    let earlier = review(&pool, 7, "posted", 1).await;
    let id = review(&pool, 8, "posted", 0).await;
    let before = log(&pool, Work::Review(earlier), 1);
    let before = before.record(call(CallStep::Find, None)).await;
    let now = log(&pool, Work::Review(id), 1);
    let find = now.record(call(CallStep::Find, None)).await;
    let verify = now.record(call(CallStep::Verify, None)).await;
    let gone = CallId(9_999);

    let with = |found_by, verified_by| {
        let mut finding = stored();
        finding.calls = FindingCalls {
            found_by,
            verified_by,
            ..FindingCalls::default()
        };
        finding
    };
    let mut carried = with(before, Some(gone));
    carried.carried = true;
    let findings = [carried, with(find, verify), with(find, None)];
    let dropped = serde_json::json!([{
        "path": "a.py", "start_line": 1, "title": "x", "reason": "y",
        "calls": {"found_by": find, "verified_by": verify},
    }]);
    sqlx::query("UPDATE reviews SET findings = $1, dropped = $2 WHERE id = $3")
        .bind(Json(findings))
        .bind(dropped)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();

    let runs = Runs::new(pool);
    let page = runs.review(id).await.unwrap().unwrap();
    assert_eq!(page.calls.len(), 3);
    let shared = |call: Option<CallId>| page.shared_by(page.call(call.unwrap()).unwrap());
    assert_eq!(shared(find), Some(3));
    assert_eq!(shared(verify), Some(2));
    assert_eq!(
        shared(before),
        None,
        "its other findings are not listed here"
    );
    assert!(page.call(gone).is_none());
    // The calls of the earlier review do not count here.
    assert_eq!(page.run.spent.calls, 2);
    assert!(runs.review(9_999).await.unwrap().is_none());
}

/// A review can end with totals before any of its calls was recorded.
#[sqlx::test(migrator = "MIGRATIONS")]
async fn a_run_without_recorded_calls_shows_its_own_totals(pool: PgPool) {
    for old in [
        r#"INSERT INTO reviews (installation_id, repo_id, repo, number, head_sha, base_ref, status,
                                findings, dropped, summary, input_tokens, output_tokens, spent_usd,
                                finished_at)
           VALUES (5, 9, 'acme/web', 7, 'aaa', 'main', 'posted',
                   '[{"fingerprint": "f", "kind": "bug", "uncertain": false, "path": "a.py",
                      "start_line": 1, "end_line": 1, "severity": "must_fix",
                      "category": "security", "title": "t", "explanation": "e", "example": "",
                      "carried": false, "calls": {}, "advisories": []}]',
                   '[{"path": "a.py", "start_line": 1, "title": "x", "reason": "y", "calls": {}}]',
                   '{"overview": "Old.", "focus": [],
                     "walkthrough": [{"label": "", "files": [], "summary": "Totals"}]}',
                   700, 70, 0.5, now())"#,
        "INSERT INTO rule_readings (installation_id, repo_id, repo, status, limit_usd, finished_at)
         VALUES (5, 9, 'acme/web', 'done', 1, now())",
    ] {
        sqlx::query(old).execute(&pool).await.unwrap();
    }

    let runs = Runs::new(pool);
    assert_eq!(works(&runs, RunFilter::default()).await.len(), 2);
    let page = runs.review(1).await.unwrap().unwrap();
    let (run, review) = (&page.run, &page.review);
    assert_eq!(run.result, RunResult::Done);
    assert_eq!(
        (&run.title, &run.author, &review.head_ref),
        (&None, &None, &None)
    );
    assert_eq!((run.must_fix, run.spent.calls), (1, 0));
    assert_eq!(run.spent.input_tokens, Some(700));
    assert_eq!((run.spent.thinking_tokens, run.spent.cost_usd), (None, 0.5));
    assert_eq!(review.findings[0].example, "");
    assert_eq!(review.findings[0].calls, FindingCalls::default());
    assert_eq!(review.dropped[0].calls, FindingCalls::default());
    assert_eq!(review.summary.as_ref().unwrap().overview, "Old.");
    assert!(page.calls.is_empty());
    let (read, _) = runs.run(Work::Reading(1)).await.unwrap().unwrap();
    assert_eq!((read.result, read.rule_count), (RunResult::Done, None));
}

#[sqlx::test(migrator = "MIGRATIONS")]
async fn every_provider_of_a_call_is_recorded_and_judged_by_its_own_answer(pool: PgPool) {
    use GatewayKind::{Gemini, OpenRouter};

    let providers = Providers::new(
        pool.clone(),
        HttpClient::new().unwrap(),
        EnvKeys::default()
            .with(OpenRouter, "key", None)
            .with(Gemini, "key", None),
        None,
    );
    let first = ModelChoice::new(Gemini, "gemini-x").unwrap();
    let backup = ModelChoice::new(OpenRouter, "vendor/model").unwrap();
    let settings = Settings {
        models: BTreeMap::from([(
            CallStep::Find,
            StepModels::try_from((first, Some(backup))).unwrap(),
        )]),
        ..Settings::default()
    };
    providers.take_over(&settings).await.unwrap();
    let id = review(&pool, 7, "running", 0).await;
    let list = providers.list().await.unwrap();
    let asked = list.into_iter().filter_map(|provider| provider.connection);
    let log = AttemptLog::start(
        pool.clone(),
        providers.clone(),
        asked.collect(),
        Payer::Work(Work::Review(id)),
        1,
        PromptsUsed::default(),
    );
    let mut both = call(CallStep::Find, None);
    both.shares.insert(
        0,
        CallShare {
            gateway: Gemini,
            model: "gemini-x".into(),
            turns: 2,
            cost_usd: 1.5,
            problem: Some(CallProblem::ModelUnavailable),
            ..both.shares[0].clone()
        },
    );
    log.record(both.clone()).await.unwrap();
    let shares: Vec<(String, i64, f64)> = sqlx::query_as(
        "SELECT gateway, input_tokens, cost_usd FROM model_call_shares ORDER BY place",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected = [("gemini", 100, 1.5), ("open_router", 100, 0.25)];
    assert_eq!(
        shares,
        expected.map(|(name, tokens, usd)| (name.into(), tokens, usd))
    );
    let calls = Runs::new(pool.clone()).run(Work::Review(id)).await.unwrap();
    let call = &calls.unwrap().1[0];
    assert_eq!(
        (call.gateway.as_str(), call.cost_usd),
        ("open_router", 1.75)
    );

    let is_refused = async |kind| {
        let provider = providers.find(kind).await.unwrap().unwrap();
        provider.models.iter().any(|model| model.is_refused)
    };
    assert!(is_refused(Gemini).await && !is_refused(OpenRouter).await);
    // It works again.
    both.shares[0].problem = None;
    both.shares[1].problem = Some(CallProblem::KeyRefused);
    log.record(both).await.unwrap();
    assert!(!is_refused(Gemini).await);
    let problem = |provider: Option<crate::providers::Provider>| provider.unwrap().problem;
    let refused = providers.find(OpenRouter).await.unwrap();
    assert_eq!(problem(refused), Some(CallProblem::KeyRefused));
    assert_eq!(problem(providers.find(Gemini).await.unwrap()), None);
}

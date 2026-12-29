//! Runs the real program, so that it can be killed, stopped and cut off from its database.

use std::fs;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::Method;
use knightsaber_github::test_util::private_key;
use knightsaber_server::Mode;
use reqwest::Client;
use secrecy::ExposeSecret;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, Executor, PgConnection, PgPool};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::fake::{Fake, Trouble, file, findings};
use crate::faults::wait_for;
use crate::knowledge::number;
use crate::support::{PASSWORD, WEBHOOK_SECRET, opened, outcome, save_settings, signature};

const EXIT_LIMIT: Duration = Duration::from_secs(60);

/// How long the ignored load test keeps opening pull requests.
const LOAD_TIME: Duration = Duration::from_secs(60);

struct Stage {
    fake: Fake,
    pool: PgPool,
    database_url: String,
    key_path: String,
}

struct Program {
    child: Child,
    address: String,
    log: Arc<Mutex<String>>,
}

fn keep(log: &Mutex<String>, line: &str) {
    let mut log = log.lock().unwrap();
    log.push_str(line);
    log.push('\n');
}

async fn keep_all(mut lines: Lines<BufReader<impl AsyncRead + Unpin>>, log: Arc<Mutex<String>>) {
    while let Ok(Some(line)) = lines.next_line().await {
        keep(&log, &line);
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.key_path);
    }
}

impl Stage {
    /// Prepares live mode with pull request 7 open and one finding waiting in it.
    async fn set(pool: PgPool) -> Self {
        let options = pool.connect_options();
        let database = options.get_database().unwrap();
        let server = std::env::var("DATABASE_URL").unwrap();
        let (server, _) = server.rsplit_once('/').unwrap();
        let key_path = format!("{}/{database}.pem", env!("CARGO_TARGET_TMPDIR"));
        fs::write(&key_path, private_key().unwrap().expose_secret()).unwrap();
        save_settings(&pool, Mode::Live).await;
        let fake = Fake::start().await;
        fake.world().open(7, "aaa", vec![file("a.py", "wrong()")]);
        fake.world().findings = findings(&[("a.py", "wrong()")]);
        Self {
            fake,
            database_url: format!("{server}/{database}"),
            pool,
            key_path,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_knightsaber-server"));
        command
            .env_clear()
            .env("LISTEN_ADDR", "127.0.0.1:0")
            .env("DATABASE_URL", &self.database_url)
            .env("DATABASE_CONNECTIONS", "3")
            .env("GITHUB_API_URL", &self.fake.url)
            .env("GITHUB_CLIENT_ID", "client")
            .env("GITHUB_PRIVATE_KEY_PATH", &self.key_path)
            .env("GITHUB_WEBHOOK_SECRET", WEBHOOK_SECRET.as_str())
            .env("ADMIN_PASSWORD", PASSWORD.as_str())
            .env("ALLOWED_ACCOUNTS", "acme")
            .env("MESHAPI_API_KEY", "gateway-key")
            .env("MESHAPI_URL", &self.fake.url)
            .env("PRICE_CATALOG_URL", "")
            .env("RUST_LOG", "debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    async fn launch(&self) -> Program {
        self.launch_with(self.command()).await
    }

    async fn launch_with(&self, mut command: Command) -> Program {
        let mut child = command.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let log = Arc::new(Mutex::new(String::new()));
        let mut address = None;
        while address.is_none() {
            let line = lines.next_line().await.unwrap().expect("the program ended");
            address = line
                .split_once("listening address=")
                .map(|(_, address)| address.to_owned());
            keep(&log, &line);
        }
        tokio::spawn(keep_all(lines, Arc::clone(&log)));
        let errors = BufReader::new(child.stderr.take().unwrap()).lines();
        tokio::spawn(keep_all(errors, Arc::clone(&log)));
        Program {
            child,
            address: address.unwrap(),
            log,
        }
    }

    /// Moves every deadline into the past, as if minutes had gone by.
    async fn let_time_pass(&self) {
        sqlx::query(
            "UPDATE reviews SET leased_until = leased_until - interval '1 hour',
                 finished_at = finished_at - interval '1 hour',
                 available_at = available_at - interval '1 hour'",
        )
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn checks_are_closed(&self, titles: &[&str]) {
        wait_for("every check is closed", async || {
            let world = self.fake.world();
            world.checks.iter().all(|check| check.status == "completed")
        })
        .await;
        let world = self.fake.world();
        let shown: Vec<&str> = world.checks.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(shown, titles);
    }

    fn slow(&self, verb: Method, path: &'static str, times: usize) {
        let slow = Trouble::Slow(Duration::from_secs(60));
        self.fake.world().go_wrong(verb, path, times, slow);
    }
}

impl Program {
    async fn send(&self, event: &Value) -> u16 {
        let body = event.to_string();
        let response = Client::new()
            .post(format!("http://{}/webhooks/github", self.address))
            .header("x-github-event", "pull_request")
            .header(
                "x-hub-signature-256",
                signature(body.as_bytes(), &WEBHOOK_SECRET),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        response.status().as_u16()
    }

    /// Reads the memory in use, in MiB, and the number of open files and connections.
    async fn footprint(&self) -> (usize, usize) {
        let id = self.child.id().unwrap().to_string();
        let run = async |program: &str, args: &[&str]| {
            let output = Command::new(program).args(args).output().await.unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        let memory = run("ps", &["-o", "rss=", "-p", &id]).await;
        let files = run("lsof", &["-p", &id]).await;
        (
            memory.trim().parse::<usize>().unwrap() / 1024,
            files.lines().count(),
        )
    }

    async fn kill(mut self) {
        self.child.kill().await.unwrap();
    }

    /// Asks the program to stop, as Docker does.
    async fn stop(mut self) {
        let id = self.child.id().unwrap().to_string();
        let sent = Command::new("kill").args(["-TERM", &id]).status().await;
        assert!(sent.unwrap().success());
        let ended = timeout(EXIT_LIMIT, self.child.wait()).await;
        let status = ended.expect("the program did not stop in time").unwrap();
        assert!(status.success(), "{status}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_killed_while_the_model_answers_is_finished_later(pool: PgPool) {
    let stage = Stage::set(pool).await;
    stage.slow(Method::POST, "/chat/completions", 3);
    let first = stage.launch().await;
    assert_eq!(first.send(&opened("aaa")).await, 202);
    wait_for("the model is asked", async || {
        !stage.fake.world().prompts.is_empty()
    })
    .await;
    first.kill().await;
    // The second question may not have been sent yet. The next process must not wait for it.
    stage.fake.world().recover();

    stage.let_time_pass().await;
    let _second = stage.launch().await;
    assert_eq!(outcome(&stage.pool, "aaa").await, "posted");
    assert_eq!(stage.fake.world().reviews.len(), 1);
    stage.checks_are_closed(&["Reviewed"]).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_killed_after_github_accepted_it_is_not_repeated(pool: PgPool) {
    let stage = Stage::set(pool).await;
    stage.slow(Method::POST, "/pulls/7/reviews", 1);
    let first = stage.launch().await;
    first.send(&opened("aaa")).await;
    wait_for("the review is accepted", async || {
        stage.fake.world().reviews.len() == 1
    })
    .await;
    first.kill().await;

    stage.let_time_pass().await;
    let second = stage.launch().await;
    outcome(&stage.pool, "aaa").await;
    let files = vec![file("a.py", "wrong()"), file("b.py", "fine()")];
    stage.fake.world().open(7, "bbb", files);
    second.send(&opened("bbb")).await;
    assert_eq!(outcome(&stage.pool, "bbb").await, "posted");
    assert_eq!(stage.fake.world().reviews.len(), 1, "repeated a finding");
    stage.let_time_pass().await;
    stage.checks_are_closed(&["Reviewed", "Reviewed"]).await;
    assert_eq!(outcome(&stage.pool, "aaa").await, "posted");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_killed_before_github_got_it_is_posted_later(pool: PgPool) {
    let stage = Stage::set(pool).await;
    stage.slow(Method::POST, "/issues/7/comments", 1);
    let first = stage.launch().await;
    first.send(&opened("aaa")).await;
    wait_for("the summary is accepted", async || {
        stage.fake.world().summaries.len() == 1
    })
    .await;
    first.kill().await;

    stage.let_time_pass().await;
    let _second = stage.launch().await;
    assert_eq!(outcome(&stage.pool, "aaa").await, "posted");
    stage.checks_are_closed(&["Reviewed"]).await;
    let world = stage.fake.world();
    assert_eq!((world.reviews.len(), world.summaries.len()), (1, 1));
    assert_eq!(world.prompts.len(), 1, "the model was paid twice");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_restart_hands_the_review_over_without_using_up_an_attempt(pool: PgPool) {
    let stage = Stage::set(pool).await;
    for restart in 0..4 {
        stage.slow(Method::POST, "/chat/completions", 3);
        let program = stage.launch().await;
        if restart == 0 {
            program.send(&opened("aaa")).await;
        }
        wait_for("the model is asked", async || {
            stage.fake.world().prompts.len() == restart + 1
        })
        .await;
        program.stop().await;
        stage.fake.world().recover();
    }
    let _last = stage.launch().await;
    assert_eq!(outcome(&stage.pool, "aaa").await, "posted");
    stage.checks_are_closed(&["Reviewed"]).await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_client_that_never_finishes_its_request_does_not_block_a_stop(pool: PgPool) {
    let stage = Stage::set(pool).await;
    let program = stage.launch().await;
    let mut client = TcpStream::connect(&program.address).await.unwrap();
    client
        .write_all(b"POST /webhooks/github HTTP/1.1\r\nhost: x\r\ncontent-length: 9\r\n\r\n{")
        .await
        .unwrap();
    // A finished request on another connection shows that the first one was accepted.
    program.send(&json!({})).await;
    program.stop().await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn two_servers_share_the_work_without_repeating_any(pool: PgPool) {
    const PULLS: i64 = 40;
    let stage = Stage::set(pool).await;
    for number in 1..=PULLS {
        let files = vec![file("a.py", "wrong()")];
        stage.fake.world().open(number, "aaa", files);
    }
    let servers = [stage.launch().await, stage.launch().await];
    for number in 1..=PULLS {
        let mut event = opened("aaa");
        event["number"] = json!(number);
        // Both hear about every event, as with a redelivery through a load balancer.
        let first = usize::from(number % 2 == 0);
        for server in [&servers[first], &servers[1 - first]] {
            assert_eq!(server.send(&event).await, 202);
        }
    }
    wait_for("every review has ended", async || {
        let left = "SELECT count(*) FROM reviews WHERE finished_at IS NULL";
        number(&stage.pool, left).await == 0
    })
    .await;
    let world = stage.fake.world();
    let mut numbers: Vec<i64> = world.reviews.iter().map(|(number, _)| *number).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=PULLS).collect::<Vec<_>>());
    assert_eq!(world.checks.len(), numbers.len());
    for server in &servers {
        let log = server.log.lock().unwrap();
        assert!(log.contains("review started"), "one server did nothing");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_survives_losing_the_database(_: PgPoolOptions, options: PgConnectOptions) {
    let pool = PgPoolOptions::new()
        .connect_with(options.clone())
        .await
        .unwrap();
    let stage = Stage::set(pool).await;
    let slow = Trouble::Slow(Duration::from_secs(2));
    stage
        .fake
        .world()
        .go_wrong(Method::POST, "/chat/completions", 1, slow);
    let program = stage.launch().await;
    program.send(&opened("aaa")).await;
    wait_for("the model is asked", async || {
        !stage.fake.world().prompts.is_empty()
    })
    .await;

    let name = options.get_database().unwrap();
    let mut outside = PgConnection::connect_with(&options.clone().database("postgres"))
        .await
        .unwrap();
    let mut allow = async |allowed: bool| {
        let change = format!("ALTER DATABASE \"{name}\" ALLOW_CONNECTIONS {allowed}");
        outside.execute(sqlx::AssertSqlSafe(change)).await.unwrap();
        sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1")
            .bind(name)
            .execute(&mut outside)
            .await
            .unwrap();
    };
    allow(false).await;
    let health = format!("http://{}/health", program.address);
    let during = Client::new().get(&health).send().await.unwrap().status();
    tokio::time::sleep(Duration::from_secs(3)).await;
    allow(true).await;
    assert_eq!(during.as_u16(), 503);

    // The attempt that could not store its result is given up once its lease has run out.
    wait_for("the review is posted", async || {
        stage.let_time_pass().await;
        stage.fake.world().reviews.len() == 1
    })
    .await;
    assert_eq!(outcome(&stage.pool, "aaa").await, "posted");
    wait_for("the server is healthy", async || {
        let response = Client::new().get(&health).send().await.unwrap();
        response.status().is_success()
    })
    .await;
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_log_explains_a_failure_without_code_or_keys(pool: PgPool) {
    let stage = Stage::set(pool).await;
    stage.fake.world().findings = json!("wrong() as an answer in the wrong shape");
    let program = stage.launch().await;
    program.send(&opened("aaa")).await;
    wait_for("the failure is logged", async || {
        program.log.lock().unwrap().contains("review failed")
    })
    .await;
    let log = program.log.lock().unwrap();
    assert!(log.contains("did not match the expected structure"));
    assert!(log.contains("repo=\"acme/web\" number=7"));
    let never_logged = [
        "wrong()",
        "Add totals",
        "gateway-key",
        &WEBHOOK_SECRET,
        &PASSWORD,
        "Bearer",
        "local-only",
    ];
    // Tells the place in the list and not the text, which would be in the log of the test then.
    let logged = never_logged.iter().position(|text| log.contains(text));
    assert_eq!(logged, None);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_wrong_setting_is_named_when_the_program_starts(pool: PgPool) {
    let stage = Stage::set(pool).await;
    let not_a_key = format!("{}.bad", stage.key_path);
    fs::write(&not_a_key, "not a key").unwrap();
    let nowhere = "postgres://reviewer:pass-word@127.0.0.1:1/x";
    let cases = [
        ("DATABASE_URL", None, "database"),
        (
            "DATABASE_URL",
            Some(nowhere),
            "could not connect to the database",
        ),
        (
            "DATABASE_URL",
            Some("pass-word"),
            "could not connect to the database",
        ),
        ("DATABASE_CONNECTIONS", Some("0"), "database-connections"),
        ("PARALLEL_REVIEWS", Some("0"), "parallel-reviews"),
        ("REVIEW_RETENTION_DAYS", Some("0"), "review-retention-days"),
        ("LISTEN_ADDR", Some("nowhere"), "listen-addr"),
        (
            "LISTEN_ADDR",
            Some("192.0.2.1:1"),
            "could not listen on 192.0.2.1:1",
        ),
        ("GITHUB_CLIENT_ID", None, "GITHUB_CLIENT_ID is missing"),
        ("GITHUB_CLIENT_ID", Some(""), "GITHUB_CLIENT_ID is missing"),
        (
            "GITHUB_PRIVATE_KEY_PATH",
            None,
            "GITHUB_PRIVATE_KEY_PATH is missing",
        ),
        (
            "GITHUB_PRIVATE_KEY_PATH",
            Some("/nowhere.pem"),
            "/nowhere.pem",
        ),
        (
            "GITHUB_PRIVATE_KEY_PATH",
            Some(&not_a_key),
            "private key is not valid",
        ),
        (
            "GITHUB_WEBHOOK_SECRET",
            None,
            "GITHUB_WEBHOOK_SECRET is missing",
        ),
        (
            "GITHUB_WEBHOOK_SECRET",
            Some(""),
            "GITHUB_WEBHOOK_SECRET is missing",
        ),
        ("GITHUB_WEB_URL", Some("https://a.test/x"), "GITHUB_WEB_URL"),
        ("ALLOWED_ACCOUNTS", None, "ALLOWED_ACCOUNTS is empty"),
        ("PUBLIC_URL", Some("http://a.test/x"), "PUBLIC_URL: \"http"),
        ("ALLOWED_ACCOUNTS", Some(" , "), "ALLOWED_ACCOUNTS is empty"),
        ("ALLOWED_ACCOUNTS", Some("*"), "not a GitHub account name"),
        ("TRUSTED_PROXIES", Some("my-proxy"), "TRUSTED_PROXIES"),
        ("REVIEW_BOTS", Some("perhaps"), "review-bots"),
        ("ADMIN_PASSWORD", None, "admin-password"),
        ("ADMIN_PASSWORD", Some("pass-word"), "ADMIN_PASSWORD"),
        (
            "ADMIN_PASSWORD",
            Some("password12345678"),
            "too easy to guess",
        ),
    ];
    let mut problems = Vec::new();
    for (name, value, expected) in cases {
        let mut command = stage.command();
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
        let Ok(output) = timeout(EXIT_LIMIT, command.output()).await else {
            problems.push(format!("{name}={value:?} started anyway"));
            continue;
        };
        let text = String::from_utf8(output.unwrap().stderr).unwrap();
        if !text.contains(expected) || text.contains("pass-word") {
            problems.push(format!("{name}={value:?}: {text}"));
        }
    }
    fs::remove_file(not_a_key).unwrap();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Run with `cargo test --release -p knightsaber-server -- --ignored --nocapture minute`.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
#[ignore = "takes about ten minutes and measures speed, so it needs a release build"]
async fn a_minute_of_reviews_with_a_flaky_github_loses_and_repeats_nothing(pool: PgPool) {
    let stage = Stage::set(pool).await;
    stage.fake.world().is_flaky = true;
    let mut command = stage.command();
    command
        .env("RUST_LOG", "error,knightsaber_server=info")
        .env("DATABASE_CONNECTIONS", "20")
        .env("PARALLEL_REVIEWS", "32");
    let program = stage.launch_with(command).await;
    let before = program.footprint().await;

    let started = Instant::now();
    let mut waits = Vec::new();
    let mut number = 0;
    let mut peak = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    while started.elapsed() < LOAD_TIME {
        tick.tick().await;
        number += 1;
        let files = vec![file("a.py", "wrong()"), file("b.py", "fine()")];
        stage.fake.world().open(number, "aaa", files);
        let mut event = opened("aaa");
        event["number"] = json!(number);
        let sent = Instant::now();
        assert_eq!(program.send(&event).await, 202);
        waits.push(sent.elapsed());
        if number % 250 == 0 {
            peak = peak.max(program.footprint().await.0);
        }
    }
    let count = async |condition: &str| -> i64 {
        let query = format!("SELECT count(*) FROM reviews WHERE {condition}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&stage.pool)
            .await
            .unwrap()
    };
    let in_time = count("status = 'posted'").await;
    while count("finished_at IS NULL OR check_open OR posting").await > 0 {
        // A review that is unlucky again and again waits longer each time.
        assert!(started.elapsed() < Duration::from_secs(1_200), "still busy");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let settled_in = started.elapsed();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let reasons: Vec<(String, i64)> = sqlx::query_as(
        "SELECT error, count(*) FROM reviews WHERE status = 'failed' GROUP BY 1 ORDER BY 2 DESC",
    )
    .fetch_all(&stage.pool)
    .await
    .unwrap();
    println!("not reviewed: {reasons:?}");

    waits.sort_unstable();
    let after = program.footprint().await;
    let (posted, failed) = (
        count("status = 'posted'").await,
        count("status = 'failed'").await,
    );
    println!(
        "{number} pull requests in {LOAD_TIME:?}, webhook p50 {:?}, p99 {:?}; {in_time} posted by \
         then; settled after {settled_in:?}: {posted} posted, {failed} not reviewed; {} requests to \
         GitHub; memory {} MiB before, {peak} peak, {} after; open files {} before, {} after",
        waits[waits.len() / 2],
        waits[waits.len() * 99 / 100],
        stage.fake.world().requests,
        before.0,
        after.0,
        before.1,
        after.1,
    );
    let world = stage.fake.world();
    let mut reviewed: Vec<i64> = world.reviews.iter().map(|(number, _)| *number).collect();
    reviewed.sort_unstable();
    let total = reviewed.len();
    reviewed.dedup();
    assert_eq!(reviewed.len(), total, "a review was posted twice");
    assert_eq!(i64::try_from(total).unwrap(), posted);
    assert!(world.checks.iter().all(|check| check.status == "completed"));
}

/// Run with `cargo test --release -p knightsaber-server -- --ignored --nocapture eight_large`.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
#[ignore = "measures memory, so it needs a release build"]
async fn eight_large_reviews_at_once_stay_within_bounds(pool: PgPool) {
    const REVIEWS: i64 = 8;
    let stage = Stage::set(pool).await;
    let source = |bytes: usize, seed: usize| -> String {
        let functions = (0..).map(|n| {
            format!("def step_{seed}_{n}(order, tax):\n    total = order.price * tax\n    return round(total, {n})\n\n")
        });
        let mut text = String::new();
        for function in functions {
            if text.len() + function.len() > bytes {
                break;
            }
            text.push_str(&function);
        }
        text
    };
    {
        let mut world = stage.fake.world();
        for number in 0..1_000 {
            let place = ("aaa".to_owned(), format!("src/module_{number}.py"));
            world.tree.insert(place, source(32_000, number));
        }
        let changed = source(900_000, 5_000);
        let files = (0..20).map(|number| {
            let mut file = file(&format!("changed_{number}.py"), "wrong()");
            file["blob"] = json!(changed);
            file
        });
        let files: Vec<Value> = files.collect();
        for number in 1..=REVIEWS {
            world.open(number, "aaa", files.clone());
        }
    }
    let program = stage.launch().await;
    let before = program.footprint().await.0;
    for number in 1..=REVIEWS {
        let mut event = opened("aaa");
        event["number"] = json!(number);
        assert_eq!(program.send(&event).await, 202);
    }
    let mut peak = 0;
    let started = Instant::now();
    loop {
        peak = peak.max(program.footprint().await.0);
        let posted: i64 =
            sqlx::query_scalar("SELECT count(*) FROM reviews WHERE status = 'posted'")
                .fetch_one(&stage.pool)
                .await
                .unwrap();
        if posted == REVIEWS {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "still busy");
    }
    let after = program.footprint().await.0;
    println!(
        "memory {before} MiB before, {peak} peak, {after} after, in {:?}",
        started.elapsed()
    );
    assert!(peak < 750, "{peak} MiB");
    program.stop().await;
}

/// The next program takes over a reading that was cut off after its first part, and does not pay for
/// that part again.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_reading_of_the_rules_survives_a_crash(pool: PgPool) {
    let stage = Stage::set(pool).await;
    {
        let mut world = stage.fake.world();
        world.installed_at = Some("2026-06-01T00:00:00Z".into());
        world.rules = json!([]);
        // Each fits into one request, but not both together.
        let more = "This is how the team works.\n\n".repeat(140);
        for (path, rule) in [("AGENTS.md", "Use tabs."), ("CLAUDE.md", "Commit often.")] {
            let place = ("main".to_owned(), path.to_owned());
            world.tree.insert(place, format!("- {rule}\n\n{more}"));
        }
    }
    sqlx::query(
        "INSERT INTO rule_readings (installation_id, repo_id, repo, limit_usd)
         VALUES (5, 9, 'acme/web', 100)",
    )
    .execute(&stage.pool)
    .await
    .unwrap();
    stage.slow(Method::POST, "/chat/completions", 1);
    let first = stage.launch().await;
    let asked = async || {
        let saved = number(&stage.pool, "SELECT count(*) FROM rule_blocks").await;
        saved > 0 && stage.fake.world().rule_prompts.len() == 2
    };
    wait_for("one part is saved", asked).await;
    first.kill().await;

    sqlx::query("UPDATE rule_readings SET leased_until = now() - interval '1 second'")
        .execute(&stage.pool)
        .await
        .unwrap();
    let second = stage.launch().await;
    let ended = async || {
        let reading: (String, i32) =
            sqlx::query_as("SELECT status::text, attempts FROM rule_readings")
                .fetch_one(&stage.pool)
                .await
                .unwrap();
        reading == ("done".into(), 2)
    };
    wait_for("the reading ends", ended).await;
    let asked = stage.fake.world().rule_prompts.len();
    assert_eq!(asked, 3, "the part that was saved is read again");
    let log = second.log.lock().unwrap().clone();
    assert!(!log.contains("Use tabs"), "{log}");
}

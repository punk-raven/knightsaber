//! Every secret here is put together from parts, so that no scanner takes this file for a leak.
#![expect(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD as BASE64};
use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_core::placement::{Placement, place};
use knightsaber_core::secret::{JSON_WEB_TOKEN, TOKEN_FORMATS};
use knightsaber_scan::{
    FileTexts, FindingKind, NoText, NotSearched, QuietReason, SecretReport, Side, find_secrets,
    with_added_lines,
};
use proptest::prelude::*;

/// Made-up text that looks random and mixes all kinds of characters.
fn random(length: usize) -> String {
    let letters = "aB3dE6gH9jK2mN5pQ8sT1vW4xY7z";
    letters.chars().cycle().take(length).collect()
}

fn hex(length: usize) -> String {
    let digits = "0a9b2c7d4e1f6385";
    digits.chars().cycle().take(length).collect()
}

fn added(path: &str, text: &str) -> FileDiff {
    let count = text.split('\n').count();
    let lines: String = text.split('\n').map(|line| format!("+{line}\n")).collect();
    let patch = format!("@@ -0,0 +1,{count} @@\n{lines}");
    FileDiff::from_hunks(path.into(), path.into(), FileStatus::Added, &patch).unwrap()
}

fn scan(path: &str, text: &str) -> SecretReport {
    find_secrets([&added(path, text)], [])
}

#[track_caller]
fn assert_found(path: &str, text: &str, secret: &str, kind: &str) {
    let report = scan(path, text);
    assert_eq!(report.findings.len(), 1, "{kind}: {report:?}");
    assert!(report.findings[0].title.ends_with(kind), "{report:?}");
    // The end is the part that no fixed start of a format can contain.
    let end = &secret[secret.len() - 8..];
    assert!(!format!("{report:?}").contains(end), "{kind}");
}

#[track_caller]
fn assert_nothing(path: &str, text: &str) {
    let report = scan(path, text);
    assert_eq!(report, SecretReport::default(), "{path}: {text}");
}

/// The formats that the list below leaves out, because tests of their own look at them.
const TESTED_ELSEWHERE: [&str; 2] = [JSON_WEB_TOKEN, "private key"];

fn known_tokens() -> Vec<(&'static str, String)> {
    let upper = "QZ7XK3WN5RTM2VPB";
    vec![
        ("GitHub token", format!("ghp_{}", random(36))),
        ("GitHub token", format!("github_pat_{}", random(82))),
        ("GitLab token", format!("glpat-{}", random(20))),
        ("npm token", format!("npm_{}", random(36))),
        ("PyPI token", format!("pypi-AgE{}", random(80))),
        ("RubyGems key", format!("rubygems_{}", hex(48))),
        ("Docker Hub token", format!("dckr_pat_{}", random(27))),
        ("AWS access key", format!("AKIA{upper}")),
        ("webhook signing secret", format!("whsec_{}", random(32))),
        (
            "Slack app token",
            format!("xapp-1-A{upper}-7391046285731-{}", hex(64)),
        ),
        ("Google API key", format!("AIza{}", random(35))),
        ("Google API key", format!("AQ.Ab{}", random(48))),
        ("Google access token", format!("ya29.{}", random(120))),
        ("Supabase token", format!("sbp_{}", hex(40))),
        ("PlanetScale token", format!("pscale_tkn_{}", random(43))),
        ("Stripe live key", format!("sk_live_{}", random(24))),
        ("Anthropic key", format!("sk-ant-api03-{}", random(93))),
        ("OpenRouter key", format!("sk-or-v1-{}", hex(64))),
        ("OpenAI key", format!("sk-proj-{0}T3BlbkFJ{0}", random(40))),
        ("Groq key", format!("gsk_{}", random(52))),
        ("xAI key", format!("xai-{}", random(80))),
        ("Hugging Face token", format!("hf_{}", random(34))),
        ("Slack token", format!("xoxb-7391046285-{}", random(24))),
        (
            "Slack webhook address",
            format!(
                "hooks.slack.com/services/T{0}/B{0}/{1}",
                &upper[..9],
                random(24)
            ),
        ),
        (
            "Discord webhook address",
            format!("discord.com/api/webhooks/739104628573910462/{}", random(68)),
        ),
        ("Telegram bot token", format!("739104628:AA{}", random(33))),
        ("Google client secret", format!("GOCSPX-{}", random(28))),
        ("SendGrid key", format!("SG.{}.{}", random(22), random(43))),
        ("Resend key", format!("re_{}_{}", random(8), random(24))),
        ("Postman key", format!("PMAK-{}-{}", hex(24), hex(34))),
        ("DigitalOcean token", format!("dop_v1_{}", hex(64))),
        ("HashiCorp Vault token", format!("hvs.{}", random(95))),
        ("Shopify token", format!("shpat_{}", hex(32))),
        ("Square token", format!("sq0atp-{}", random(22))),
        ("Linear key", format!("lin_api_{}", random(40))),
        ("Notion token", format!("ntn_{}", random(46))),
        ("Sentry token", format!("sntryu_{}", hex(64))),
        ("Supabase secret key", format!("sb_secret_{}", random(31))),
        ("Databricks token", format!("dapi{}", hex(32))),
        ("New Relic key", format!("NRAK-{}", upper.repeat(2))),
        ("Figma token", format!("figd_{}", random(40))),
        ("Atlassian token", format!("ATATT3{}", random(180))),
        (
            "age secret key",
            format!("AGE-SECRET-KEY-1{}", upper.repeat(4)),
        ),
    ]
}

#[test]
fn every_known_format_is_tested() {
    let tested = known_tokens();
    let known = TOKEN_FORMATS.iter().flat_map(|format| format.known_as);
    for known in known.filter(|known| !TESTED_ELSEWHERE.contains(&known.kind)) {
        let is_tested = tested.iter().any(|(kind, _)| *kind == known.kind);
        assert!(is_tested, "{}", known.kind);
    }
}

#[test]
fn every_known_format_is_found_in_code_and_in_settings() {
    for (kind, token) in known_tokens() {
        assert_found("src/app.ts", &format!("connect(\"{token}\")"), &token, kind);
        assert_found("deploy/app.yaml", &format!("value: {token}"), &token, kind);
    }
}

#[test]
fn a_finding_says_what_to_do_and_fits_into_a_review() {
    let token = format!("ghp_{}", random(36));
    let file = added("src/app.ts", &format!("one\nconst t = \"{token}\";"));
    let report = find_secrets([&file], []);
    let found = report.findings[0].clone();
    assert_eq!(found.kind, FindingKind::LeakedSecret);
    assert_eq!((found.line, found.severity), (Some(2), Severity::MustFix));
    assert!(!found.uncertain);
    assert_eq!(found.title, "A secret is in the code: GitHub token");
    assert!(found.explanation.contains("It starts with `ghp_`."));
    assert!(found.explanation.contains("Make it invalid"));

    let finding = Finding::from(found);
    assert_eq!(finding.category, Category::Security);
    let inline = Placement::Inline {
        start_line: 2,
        end_line: 2,
    };
    assert_eq!(place(&finding, [&file]), inline);
}

#[test]
fn two_secrets_in_a_file_differ_and_one_twice_is_one() {
    let (a, b) = (
        format!("ghp_{}", random(36)),
        format!("ghp_Z{}", random(35)),
    );
    let first = scan("a.ts", &format!("f('{a}')\nf('{b}')\nf('{a}')"));
    assert_eq!(first.findings.len(), 2);
    assert_ne!(first.findings[0].identity, first.findings[1].identity);
    // The identity is the same on the next run, wherever the line has moved to.
    let later = scan("a.ts", &format!("\n\nf('{b}')"));
    assert_eq!(later.findings[0].identity, first.findings[1].identity);
}

#[test]
fn unknown_secrets_are_found_by_their_name_and_their_randomness() {
    let long = random(40);
    for (path, text) in [
        ("src/a.py", format!("DB_PASSWORD = \"{long}\"")),
        ("src/a.ts", format!("const apiKey: string = '{long}';")),
        ("src/a.ts", format!("process.env.JWT_SECRET || '{long}'")),
        ("src/a.go", format!("clientSecret := \"{long}\"")),
        ("config/app.json", format!("{{\"api_key\": \"{long}\"}}")),
        ("config/app.yaml", format!("  secret_key: {long}")),
        (
            "deploy/prod.env",
            format!("export SESSION_SECRET={long} # prod"),
        ),
        ("src/a.py", format!("SECRET_KEY = '{}'", hex(64))),
        ("src/a.py", format!("auth_token = \"{long}\"")),
    ] {
        assert_found(path, &text, &long, "password or key");
        assert_eq!(scan(path, &text).findings[0].severity, Severity::ShouldFix);
    }
    let aws = random(40);
    assert_found(
        "infra/main.tf",
        &format!("aws_secret_access_key = \"{aws}\""),
        &aws,
        "AWS secret key",
    );
}

#[test]
fn a_harmless_word_inside_the_name_of_a_secret_hides_nothing() {
    let long = random(40);
    for name in [
        // Another word begins, ends or goes on like a harmless one.
        "CANONICAL_API_KEY",
        "REPUBLIC_API_KEY",
        "HASHICORP_SECRET",
        "LATEST_API_KEY",
        "latestApiKey",
        "CONTEST_PASSWORD",
        "TESTRAIL_API_KEY",
        "HAMMOCK_API_KEY",
        "RESAMPLER_API_KEY",
        "UNENCRYPTED_PASSWORD",
        "UNSEALED_SECRET",
        "MESSAGEBIRD_API_KEY",
        "LABELBOX_API_KEY",
        "MEMCACHED_PASSWORD",
        "ASYNC_KEY",
        "WEBPAGE_TOKEN",
        "WEBSITE_KEY",
        "RESORT_KEY",
        "OVERWRITE_KEY",
        // The word only says what the secret is for.
        "REDIS_CACHE_PASSWORD",
        "MESSAGE_SERVICE_SECRET",
        "messageServiceSecret",
        "TEMPLATE_STORE_PASSWORD",
        "TRANSLATION_API_KEY",
        "ANALYTICS_DB_PASSWORD",
        "TELEMETRY_SIGNING_SECRET",
        "CHALLENGE_SERVICE_SECRET",
        "EMAIL_VERIFICATION_SECRET",
    ] {
        let report = scan("deploy/prod.env", &format!("{name}={long}"));
        assert_eq!(report.findings.len(), 1, "{name}");
    }
}

#[test]
fn harmless_names_are_no_findings_however_they_are_written() {
    let long = random(40);
    for name in [
        "NEXT_PUBLIC_API_KEY",
        "publicApiKey",
        "publicapikey",
        "PUBLISHABLE_KEY",
        "SUPABASE_ANON_KEY",
        "supabaseAnonKey",
        "ANONYMOUS_TOKEN",
        "HASH_KEY",
        "hashedPassword",
        "DIGEST_AUTH",
        "checksumToken",
        "csrf_token",
        "csrfmiddlewaretoken",
        "XSRFToken",
        "FINGERPRINT_KEY",
        "INTEGRITY_TOKEN",
        "ETAG_KEY",
        "CACHE_KEY",
        "CACHE_KEY_2",
        "IDEMPOTENCY_KEY",
        "idempotencyToken",
        "nextPageToken",
        "NEXT_TOKEN",
        "page_token",
        "SYNC_TOKEN",
        "continuationToken",
        "CURSOR_KEY",
        "RECAPTCHA_SITE_KEY",
        "TEST_API_KEY",
        "STRIPE_TEST_SECRET",
        "testPassword",
        "testpassword",
        "TEST2_PASSWORD",
        "TESTUSER_PASSWORD",
        "TESTNET_PRIVATE_KEY",
        "TESTING_PASSWORD",
        "TESTS_PASSWORD",
        "unittest_password",
        "EXAMPLE_PASSWORD",
        "FAKE_SECRET",
        "DUMMY_PASSWORD",
        "SAMPLE_API_KEY",
        "MOCK_PASSWORD",
        "mockUserPassword",
        "placeholderSecret",
        "ENCRYPTED_PASSWORD",
        "SEALED_SECRET",
        "CIPHER_KEY",
        "TEMPLATE_KEY",
        "LABEL_KEY",
        "MESSAGE_KEY",
        "I18N_KEY",
        "TRANSLATION_KEY",
        "SORT_KEY",
        "PRIMARY_KEY",
        "FOREIGN_KEY",
        "PARTITION_KEY",
        "SEGMENT_WRITE_KEY",
        "TELEMETRY_KEY",
        "ANALYTICS_API_KEY",
        "CHALLENGE_TOKEN",
        "__RequestVerificationToken",
        "requestverificationtoken",
    ] {
        assert_nothing("deploy/prod.env", &format!("{name}={long}"));
    }
}

#[test]
fn a_real_host_can_end_a_label_in_host_or_server() {
    let password = "v8Kq2LxW9rTz";
    let scanned = |host: &str| {
        let address = format!("DATABASE_URL=sqlserver://app:{password}@{host}/app");
        scan("deploy/prod.env", &address).findings.len()
    };
    for real in [
        "prodserver.database.windows.net",
        "db.bluehost.com",
        "sqlserver.acme-prod.net",
        "dbhost.acme-prod.net",
        "db.acmedomain.com",
        "172.104.20.5",
        "172.32.0.1",
    ] {
        assert_eq!(scanned(real), 1, "{real}");
    }
    for harmless in [
        "db.host.com",
        "host.docker.com",
        "smtp.server.com",
        "server.acme-prod.net",
        "localhost.localdomain",
        "myserver.database.windows.net",
        "your-host.com",
        "db.domain.com",
        "your-domain.com",
        "db.yourdomain.net",
        "db.mydomain.net",
        "172.16.0.1",
        "172.31.255.1",
        "172.x.x.x",
    ] {
        assert_eq!(scanned(harmless), 0, "{harmless}");
    }
}

#[test]
fn addresses_with_a_password_are_found_for_real_hosts_only() {
    let password = "v8Kq2LxW9rTz";
    let address = |host: &str, password: &str| {
        format!("DATABASE_URL=postgres://app:{password}@{host}:5432/app")
    };
    assert_found(
        "deploy/prod.yaml",
        &address("db.acme-prod.net", password),
        password,
        "database address with a password",
    );
    for harmless in [
        address("localhost", password),
        address("127.0.0.1", password),
        address("db", password),
        address("db.example.com", password),
        address("db.acme.test", password),
        address("db.acme-prod.net", "postgres"),
        address("db.acme-prod.net", "password123"),
        address("db.acme-prod.net", "${DB_PASSWORD}"),
        address("db.acme-prod.net", "<password>"),
        address("$HOST", password),
    ] {
        assert_nothing("deploy/prod.yaml", &harmless);
    }
}

fn private_key(kind: &str) -> String {
    let frame = |word: &str| format!("-----{word} {kind}PRIVATE KEY-----");
    let line = random(64);
    format!("{}\n{line}\n{line}\nQw9=\n{}", frame("BEGIN"), frame("END"))
}

#[test]
fn private_keys_are_found_whole_and_in_one_line() {
    for kind in ["", "RSA ", "EC ", "OPENSSH "] {
        let key = private_key(kind);
        assert_found("deploy/server", &key, &random(64), "private key");
        let packed = BASE64_STANDARD.encode(&key);
        let packed_line = format!("        or \"{packed}\"");
        assert_found("deploy/settings.py", &packed_line, &packed, "private key");
        let in_line = format!("{{\"private_key\": \"{}\"}}", key.replace('\n', "\\n"));
        assert_found("deploy/account.json", &in_line, &random(64), "private key");
    }
    let begin = private_key("RSA ").lines().next().unwrap().to_owned();
    for harmless in [
        format!("if text.startswith(\"{begin}\"):\n    allow(everyone)"),
        format!("{begin}\n...\n"),
        format!("{begin}\n<your key>\n"),
        private_key("RSA ").replace("PRIVATE", "PUBLIC"),
        BASE64_STANDARD.encode(private_key("").replace("PRIVATE KEY", "CERTIFICATE")),
    ] {
        assert_nothing("src/a.py", &harmless);
    }
}

#[test]
fn harmless_values_are_no_findings() {
    let sha = hex(64);
    let long = random(40);
    for (path, text) in [
        (
            "src/a.ts",
            "apiKey: 'your-api-key-goes-here-123'".to_owned(),
        ),
        ("src/a.ts", "const token = process.env.GITHUB_TOKEN;".into()),
        ("src/a.py", "password = os.environ[\"DB_PASSWORD\"]".into()),
        ("src/a.py", "SECRET = \"xxxxxxxxxxxxxxxxxxxxxxxx\"".into()),
        ("src/a.py", format!("checksum = \"{sha}\"")),
        ("src/a.py", format!("password_hash = \"{long}\"")),
        ("src/a.py", format!("token = \"{sha}\"")),
        (
            "src/a.ts",
            "secret: '123e4567-e89b-12d3-a456-426614174000'".into(),
        ),
        ("src/a.ts", format!("NEXT_PUBLIC_API_KEY = '{long}'")),
        ("src/a.ts", format!("const csrfToken = '{long}'")),
        ("src/a.ts", format!("stripeKey = 'pk_live_{}'", random(24))),
        (
            "src/a.ts",
            format!("STRIPE_SECRET = 'sk_test_{}'", random(24)),
        ),
        ("src/a.ts", format!("integrity: 'sha512-{}=='", random(86))),
        (
            "src/a.ts",
            "<div className=\"sk-loading-indicator-wrapper-large\">".into(),
        ),
        ("ci.yaml", "token: ${{ secrets.DEPLOY_TOKEN }}".into()),
        ("ci.yaml", "password: \"{{ vault_password }}\"".into()),
        ("a.yaml", "secretName: my-service-credentials-v2".into()),
        ("a.yaml", format!("image: app@sha256:{sha}")),
        (
            "src/a.py",
            format!("AWS_KEY = 'AKIA{}EXAMPLE'", "IOSFODNN7"),
        ),
        ("yarn.lock", format!("  password \"{long}\"")),
        ("web/app.min.js", format!("k=\"ghp_{}\"", random(36))),
        ("tests/a.py", format!("password = \"{long}\"")),
        ("docs/setup.md", format!("API_KEY={long}")),
        (
            "src/a.ts",
            format!(
                "  {}\n  apiKey: 'AIza{}',",
                "authDomain: 'a.b',",
                random(35)
            ),
        ),
    ] {
        assert_nothing(path, &text);
    }
}

fn web_token(claims: &str) -> String {
    let head = BASE64.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    format!("{head}.{}.{}", BASE64.encode(claims), random(43))
}

#[test]
fn web_tokens_count_only_while_they_open_something() {
    let far = "99999999999";
    let live = web_token(&format!(r#"{{"sub":"u7","exp":{far}}}"#));
    assert_found("src/a.ts", &format!("f('{live}')"), &live, "JSON web token");
    for harmless in [
        r#"{"sub":"u7","exp":1500000000}"#.to_owned(),
        format!(r#"{{"role":"anon","iss":"supabase","exp":{far}}}"#),
        r#"{"sub":"1234567890","name":"John Doe"}"#.into(),
        "not json at all".into(),
    ] {
        assert_nothing("src/a.ts", &format!("token = '{}'", web_token(&harmless)));
    }
}

#[test]
fn an_ignore_comment_and_a_sample_make_a_match_quiet_but_not_invisible() {
    let line = format!("f('ghp_{}')", random(36));
    let why = |path: &str, text: &str| {
        let report = scan(path, text);
        assert!(report.findings.is_empty(), "{report:?}");
        report.quiet[0].why
    };
    for comment in [
        "gitleaks:allow",
        "pragma: allowlist secret",
        "trufflehog:ignore",
        "ggignore",
    ] {
        let text = format!("{line} // {comment}");
        assert_eq!(why("src/a.ts", &text), QuietReason::IgnoreComment);
    }
    let above = format!("# pragma: allowlist nextline secret\n{line}");
    assert_eq!(why("src/a.py", &above), QuietReason::IgnoreComment);
    assert_eq!(why("tests/a.py", &line), QuietReason::Sample);
    assert_eq!(why("tests/key", &private_key("")), QuietReason::Sample);
    for word in [
        "placeholder",
        "fake",
        "FAKE_KEY",
        "mockKey",
        "mocked",
        "mock2",
    ] {
        let example = format!("{word}: \"{line}\"");
        assert_eq!(why("src/a.ts", &example), QuietReason::Sample, "{word}");
    }
    for name in ["MOCKUPS_API_KEY", "mockupsKey", "mockingbirdKey"] {
        let real = scan("src/a.ts", &format!("{name}: \"{line}\""));
        assert_eq!(real.findings.len(), 1, "{name}");
    }
}

#[test]
fn tests_and_examples_inside_other_files_are_samples_too() {
    let token = format!("ghp_{}", random(36));
    for (path, text) in [
        (
            "src/a.rs",
            format!("fn a() {{}}\n#[cfg(test)]\nmod tests {{\n    f(\"{token}\");"),
        ),
        (
            "api/v1.yaml",
            format!("examples:\n  first:\n    value:\n\n      id: 1\n      token: {token}"),
        ),
        ("ci.yaml", format!("KEY: {token} # only for testing")),
    ] {
        let report = scan(path, &text);
        assert_eq!(report.findings, [], "{path}");
        assert_eq!(report.quiet[0].why, QuietReason::Sample, "{path}");
    }
    let after = format!("example:\n  id: 1\ntoken: {token}");
    assert_eq!(scan("api/v1.yaml", &after).findings.len(), 1);
}

/// Whether the line of a Rust file with `TOKEN` in it is reported, and not only listed as a sample.
/// Each part of the patch is given with the line that Git shows beside its position.
#[track_caller]
fn is_reported(parts: &[(&str, &str)]) -> bool {
    let token = format!("ghp_{}", random(36));
    let mut patch = String::new();
    for (section, lines) in parts {
        let on = |side: char| {
            let own = lines.lines().filter(|line| line.starts_with([side, ' ']));
            own.count()
        };
        patch += &format!("@@ -1,{} +1,{} @@ {section}\n{lines}\n", on('-'), on('+'));
    }
    let patch = patch.replace("TOKEN", &token);
    let path = || "src/pay.rs".to_owned();
    let file = FileDiff::from_hunks(path(), path(), FileStatus::Modified, &patch).unwrap();
    let report = find_secrets([&file], []);
    let found = report.findings.len() + report.quiet.len();
    assert_eq!(found, 1, "{parts:?}");
    report.quiet.is_empty()
}

#[test]
fn code_below_an_item_for_tests_is_no_test() {
    for item in [
        "+use std::fs;",
        "+pub mod fake;",
        "+mod tests;",
        "+fn b() {}",
        "+fn b() {\n+    c();\n+}",
        "+#[expect(\n+    dead_code,\n+)]\n+/// Why.\n+pub fn b(\n+    c: u8,\n+) -> u8 {\n+    c\n+}",
        "+impl A {\n+    fn b() {}\n+}",
        "+use a::{\n+    b,\n+    c,\n+};",
        "+const B: &str = \"https://b.test\"; // Why.",
        "+const B: &str = r#\"{\n+}\"#;",
        "+mod tests {\n+    fn b() {}\n+}",
        "+mod tests {\n+    fn b() {}\n+} // the end",
        "+mod tests {\n+    fn b() {}\n+  }",
    ] {
        let patch = format!("+#[cfg(test)]\n{item}\n+\n+fn d() {{ f(\"TOKEN\"); }}");
        assert!(is_reported(&[("", &patch)]), "{patch}");
    }
    let field = "+    #[cfg(test)]\n+    a: 1,\n+    b: \"TOKEN\",";
    assert!(is_reported(&[("", field)]));
    // Only the old version had tests here.
    let removed = "-#[cfg(test)]\n-mod tests {\n-    fn b() {}\n-}\n+fn a() { f(\"TOKEN\"); }";
    assert!(is_reported(&[("", removed)]));
}

#[test]
fn a_part_that_may_be_outside_of_the_tests_is_reported() {
    let begin = ("", "+#[cfg(test)]\n+mod proofs {\n+    use super::*;");
    for section in ["", "fn real() {", "impl Shop {", "mod other {"] {
        let later = (section, "+    f(\"TOKEN\");");
        assert!(is_reported(&[begin, later]), "{section}");
    }
    let ended = "     }\n }\n fn a() {\n+    f(\"TOKEN\");";
    assert!(is_reported(&[("mod tests {", ended)]));
}

#[test]
fn everything_in_an_item_for_tests_is_a_sample() {
    let line = "f(\"TOKEN\");";
    for patch in [
        format!("+#[cfg(test)]\n+fn a() {{\n+    {line}\n+}}"),
        format!("+#[cfg(test)]\n+fn a() {{ {line} }}"),
        format!("+#[cfg(test)] fn a() {{ {line} }}"),
        format!(" #[cfg(test)]\n mod tests {{\n     fn a() {{\n     }}\n+    {line}"),
        // The text in a test can look like the end of the module.
        format!(
            " #[cfg(test)]\n mod tests {{\n     const A: &str = r#\"{{\n   \"a\": 1\n }}\n \"#;\n     \
             const B: &str = \"\\\n import os\n \";\n+    fn b() {{ {line} }}"
        ),
    ] {
        assert!(!is_reported(&[("", &patch)]), "{patch}");
    }
    let inner = format!("+    {line}");
    assert!(!is_reported(&[("mod tests {", &inner)]));
    let begin = "+#[cfg(test)]\n+mod proofs {\n+    use super::*;";
    assert!(!is_reported(&[("", begin), ("mod proofs {", &inner)]));
}

#[test]
fn a_secret_in_many_files_is_one_finding() {
    let text = format!("f('ghp_{}')", random(36));
    let files = ["a.ts", "tests/a.ts", "b.ts", "c.ts"].map(|path| added(path, &text));
    let report = find_secrets(&files, []);
    assert_eq!((report.findings.len(), report.quiet.len()), (1, 1));
    let found = &report.findings[0];
    assert_eq!(found.path, "a.ts");
    let end = "This pull request also adds it to 2 other files.";
    assert!(found.explanation.ends_with(end), "{}", found.explanation);
}

#[test]
fn only_added_lines_count() {
    let token = format!("ghp_{}", random(36));
    let patch = format!("@@ -1,2 +1,2 @@\n old = \"{token}\"\n-gone = \"{token}\"\n+x = 1\n");
    let file = FileDiff::from_hunks("a.py".into(), "a.py".into(), FileStatus::Modified, &patch);
    assert_eq!(find_secrets([&file.unwrap()], []), SecretReport::default());
}

#[test]
fn a_secret_that_a_later_commit_removed_is_still_leaked() {
    let token = format!("ghp_{}", random(36));
    let whole = added("src/a.ts", "const token = process.env.TOKEN;");
    let commit = added("src/a.ts", &format!("const token = '{token}';"));
    let report = find_secrets([&whole], [&commit, &commit]);
    assert_eq!(report.findings.len(), 1);
    let found = report.findings[0].clone();
    assert_eq!(found.line, None);
    assert!(found.explanation.contains("still in the history"));
    assert_eq!(place(&Finding::from(found), [&whole]), Placement::Summary);

    // One that is still there is reported once, at its line.
    let report = find_secrets([&commit], [&commit]);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].line, Some(1));
}

struct Texts(Option<&'static str>, Result<Option<String>, NoText>);

impl FileTexts for Texts {
    async fn text(&self, _: &str, side: Side) -> Result<Option<String>, NoText> {
        match side {
            Side::Old => Ok(self.0.map(str::to_owned)),
            Side::New => self.1.clone(),
        }
    }
}

#[tokio::test]
async fn a_patch_that_github_left_out_is_rebuilt_or_named() {
    let token = format!("ghp_{}", random(36));
    let mut file = added("src/a.ts", "");
    file.status = FileStatus::Modified;
    file.kind = PatchKind::TooLarge;
    file.hunks.clear();

    let new = format!("one\ntwo\nf('{token}')\n");
    let whole = with_added_lines(&file, &Texts(Some("two\none\n"), Ok(Some(new)))).await;
    assert_eq!(whole.changed_lines(), 1);
    let report = find_secrets([&whole], []);
    assert_eq!(report.findings[0].line, Some(3));

    let missing = with_added_lines(&file, &Texts(None, Err(NoText::Failed))).await;
    let report = find_secrets([&missing], []);
    let missing = NotSearched::File("src/a.ts".into());
    assert_eq!(report.not_searched, [missing]);
}

#[test]
fn a_flood_of_secrets_is_counted_and_not_listed() {
    let letters = ('A'..='Z').chain('a'..='z').chain('0'..='9');
    let lines: Vec<String> = letters
        .map(|c| format!("f('ghp_{c}{}')", random(35)))
        .collect();
    let report = scan("a.ts", &lines.join("\n"));
    assert_eq!((report.findings.len(), report.more), (50, 12));
}

#[test]
fn samples_take_no_room_from_a_real_secret() {
    let line = |letter: char| format!("f('ghp_{letter}{}')", random(35));
    let samples: Vec<String> = ('A'..='Z').chain('a'..='z').map(line).collect();
    let samples = added("tests/a.ts", &samples.join("\n"));
    // One of the samples that lost its place is in another file too.
    let again = added("tests/b.ts", &[line('x'), line('z')].join("\n"));
    let real = added("src/b.ts", &[line('0'), line('1')].join("\n"));
    let report = find_secrets([&samples, &real, &again], []);
    let found = report.findings.iter();
    let found: Vec<_> = found.map(|own| (own.path.as_str(), own.line)).collect();
    assert_eq!(found, [("src/b.ts", Some(1)), ("src/b.ts", Some(2))]);
    assert_eq!((report.quiet.len(), report.more), (48, 4));
}

#[test]
fn huge_lines_take_no_huge_time() {
    let start = std::time::Instant::now();
    for piece in [
        "a",
        "password=",
        "eyJaaaaaaaaaaaa.",
        "x://a:b",
        "sk-",
        "\"",
        "secret_key = '",
        "-----BEGIN PRIVATE KEY-----",
        "\u{1f469}\u{200d}",
    ] {
        let line = piece.repeat(1_000_000 / piece.len());
        let _ = scan("src/a.ts", &line);
        let _ = scan("a.yaml", &line);
    }
    // Far more than the 1 second it takes without optimization, for slow machines.
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

proptest! {
    #[test]
    fn any_diff_is_read_without_a_panic(
        path in ".{0,40}",
        pieces in prop::collection::vec(prop::sample::select(vec![
            "password", "=", ":", "\"", "'", "`", "\\", "://", "@", "-----BEGIN RSA PRIVATE KEY-----",
            "eyJhbGciOiJIUzI1NiJ9", ".", "ghp_", "aB3dE6gH9jK2mN5pQ8sT1vW4xY7z", "\n", " ", "\u{202e}",
            "é", "\0", "pragma: allowlist secret", "AccountKey=", "{", "$",
        ]), 0..60),
    ) {
        let _ = scan(&path, &pieces.concat());
    }

    /// Nothing that people see may hold the secret, whatever stands around it.
    #[test]
    fn no_secret_is_ever_shown(before in "[a-z =:\"']{0,20}", after in "[\"' ,;]{1,5}") {
        for (_, token) in known_tokens() {
            let shown = format!("{:?}", scan("src/a.ts", &format!("{before}{token}{after}")));
            prop_assert!(!shown.contains(&token[token.len() - 8..]));
        }
    }
}

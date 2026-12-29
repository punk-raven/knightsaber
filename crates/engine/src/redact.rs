//! Makes text safe to send to a model: hides secrets and keeps one line looking like one line.

use std::borrow::Cow;
use std::fmt::Write;
use std::sync::LazyLock;

use knightsaber_core::secret::{
    IS, MAYBE_NAME, PRIVATE_KEY_BEGIN, PRIVATE_KEY_END, QUOTED, SECRET_NAME, TOKEN_FORMATS,
};
use regex::{Captures, Regex};

pub use knightsaber_core::secret::Syntax;

pub const HIDDEN: &str = "[REDACTED SECRET]";

/// Formats that give a secret away wherever they stand.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    let shapes: Vec<&str> = TOKEN_FORMATS.iter().map(|format| format.shape).collect();
    pattern(&shapes.join("|"))
});

/// Shapes in which a value stands next to a name or in a known place, for every kind of file.
static VALUES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let name = format!("(?:{SECRET_NAME}|{MAYBE_NAME})");
    let wrap =
        r"(?:(?:SecretStr|SecretString|String::from|Buffer\.from|bytes|str)\()?[rbfuRBFU]{0,2}";
    [
        format!("(?i){name}{IS}{wrap}{QUOTED}"),
        format!(r#"(?i)\b(?:getenv|env|get|config)\(\s*["']{name}["']\s*,\s*{QUOTED}"#),
        format!(r"(?i)<{name}>(?P<a>[^<\s]+)</"),
        format!(r#"(?i)--{name}(?:=|\s+)["']?(?P<a>[^\s"'\[{{(<-][^\s"']*)"#),
        r#"(?i)\baws_?secret_?(?:access_?)?key\W{1,6}(?P<sure>[A-Za-z0-9/+]{40})"#.into(),
        r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s/:@"'`]*:(?P<sure>[^\s/"'`]+)@"#.into(),
        r#"[A-Za-z][A-Za-z0-9+.-]*://(?P<random>[^\s/:@"'`]{16,})@"#.into(),
        r"(?i)\b(?:bearer|basic|token)\s+(?P<random>[A-Za-z0-9._~+/=-]{12,})".into(),
        r"(?i)\bAccountKey=(?P<sure>[A-Za-z0-9+/=]{40,})".into(),
        r#"(?:\s-u|--user)[\s=]["']?[^\s:"']+:(?P<sure>\d*[^\s"'\d\[{(<$][^\s"']*)"#.into(),
    ]
    .iter()
    .map(|shape| pattern(shape))
    .collect()
});

/// `DB_PASSWORD=value` without spaces is a shell or .env line even inside a comment.
static CODE_ENV: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"\b(?P<name>[A-Z0-9_]*(?:PASSWORD|PASSWD|SECRET|TOKEN|API_KEY|ACCESS_KEY|PRIVATE_KEY|SECRET_KEY))=(?P<env>[^\s"'`(),;]+)"#,
    )
});

/// Values without quotes, as in .env, YAML and INI files.
static BARE_VALUES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let name = format!("(?:{SECRET_NAME}|{MAYBE_NAME})");
    let bare = r#"(?P<bare>[^\s"'`\[{(<|][^\s"'`]*)"#;
    [
        format!(
            r#"(?i)^\s*(?:[-*>]\s+)*(?:export\s+|set\s+)?["']?{name}["']?\s*[:=]\s*{bare}\s*(?:[#;].*)?$"#
        ),
        format!(r"(?i)(?:^|[^\w.$-]){name}={bare}"),
        format!(r"(?i)^\s*(?:ENV|ARG)\s+{name}\s+{bare}"),
        // In a sentence, only a value with a digit is told apart from the next word.
        format!(r#"(?i)(?:^|[^\w.$-]){name}(?::|\s+is:?)\s+(?P<env>[^\s"'`\[{{(<]+)"#),
        format!(r"(?i)\bmachine\s+\S+\s+login\s+\S+\s+{SECRET_NAME}\s+{bare}"),
    ]
    .iter()
    .map(|shape| pattern(shape))
    .collect()
});

/// Stands for a value that is filled in elsewhere.
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?ix)^(?:
            \$+[\w({].* | \.\*.* | \{+[^{}]*\}+ | <[^<>]*> | %\(?\w*\)?s? | [*x.\u{2022}_-]+
            | !(?:vault|secret|ref|sub) | \[REDACTED\ SECRET\]
        )$",
    )
});
static CALL_OR_FIELD: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z_][\w.]*\(.*\)$|^[A-Za-z_]+(?:\.[A-Za-z_]+)+$"));
static ENV_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Z]+(?:_[A-Z]+)+$"));

static KEY_BEGIN: LazyLock<Regex> = LazyLock::new(|| pattern(PRIVATE_KEY_BEGIN));
static KEY_END: LazyLock<Regex> = LazyLock::new(|| pattern(PRIVATE_KEY_END));
/// A whole key on one line, usually with `\n` written out.
static KEY_IN_LINE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----)(?:(?:\\+[nr]|\s)*[A-Za-z0-9+/=]{16,})+(?:(?:\\+[nr]|\s)*[A-Za-z0-9+/=]+(?:\\+[nr]|\s)*-----END)?",
    )
});
static KEY_HEADER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\W*(?:Proc-Type|DEK-Info|Version|Comment):"));
/// The only thing on a line, apart from what a string literal or a quote needs around it.
static KEY_BODY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"^[\s>"'`+(]*(?:[rbfu]{1,2}["'])?(?P<body>[A-Za-z0-9+/]+={0,2})(?:\\+[nr])*["'`,;+)\\\s]*$"#,
    )
});

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the patterns for secrets are valid")
}

/// Prepares consecutive lines of one file or text. The number of lines stays the same.
pub fn show_lines<'a>(lines: impl IntoIterator<Item = &'a str>, syntax: Syntax) -> Vec<String> {
    let mut lines: Vec<String> = lines
        .into_iter()
        .map(|line| escape(line.strip_suffix('\r').unwrap_or(line)).into_owned())
        .collect();
    hide_private_keys(&mut lines);
    for line in &mut lines {
        *line = hide_values(line, syntax);
    }
    lines
}

/// Prepares text that may have several lines.
pub fn show_text(text: &str, syntax: Syntax) -> String {
    show_lines(text.split('\n'), syntax).join("\n")
}

/// Prepares a path, a title or another field that must stay on its line.
pub fn show_line(text: &str) -> String {
    hide_values(&escape(text), Syntax::Code)
}

/// The last check of a whole request, whose parts were prepared one by one.
pub fn hide_tokens(text: &str) -> Cow<'_, str> {
    TOKEN.replace_all(text, |found: &Captures<'_>| {
        // Class names such as sk-loading-indicator-wrapper look the same but for the digits.
        if found[0].starts_with("sk-") && !found[0].contains(|c: char| c.is_ascii_digit()) {
            found[0].to_owned()
        } else {
            HIDDEN.to_owned()
        }
    })
}

/// Shows characters that could start a new line or reorder the text as their escape.
fn escape(text: &str) -> Cow<'_, str> {
    let is_unsafe = |c: char| {
        (c.is_control() && c != '\t')
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !text.contains(is_unsafe) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if is_unsafe(c) {
            let _ = write!(out, "{}", c.escape_default());
        } else {
            out.push(c);
        }
    }
    out.into()
}

/// A key can miss its first line, because a diff shows only part of a file.
fn hide_private_keys(lines: &mut [String]) {
    let mut in_key = false;
    for index in 0..lines.len() {
        if KEY_BEGIN.is_match(&lines[index]) {
            let hidden = KEY_IN_LINE.replace_all(&lines[index], |found: &Captures<'_>| {
                let end = if found[0].ends_with("-----END") {
                    "-----END"
                } else {
                    ""
                };
                format!("{}{HIDDEN}{end}", &found[1])
            });
            in_key = !KEY_END.is_match(&hidden);
            lines[index] = hidden.into_owned();
            continue;
        }
        let before_end = lines
            .get(index + 1)
            .is_some_and(|next| KEY_END.is_match(next));
        let line = &lines[index];
        let Some(body) = KEY_BODY.captures(line).and_then(|found| found.name("body")) else {
            in_key &= line.trim().is_empty() || KEY_HEADER.is_match(line);
            continue;
        };
        let text = body.as_str();
        let continues = in_key && (text.len() >= 16 || text.ends_with('='));
        in_key = before_end || continues || is_key_line(text);
        if in_key {
            lines[index].replace_range(body.range(), HIDDEN);
        }
    }
}

/// Real words and hashes in hexadecimal do not mix all three kinds of characters at this length.
fn is_key_line(text: &str) -> bool {
    let has = |kind: fn(&u8) -> bool| text.as_bytes().iter().any(kind);
    text.len() >= 40
        && has(u8::is_ascii_digit)
        && has(u8::is_ascii_uppercase)
        && has(u8::is_ascii_lowercase)
}

fn hide_values(line: &str, syntax: Syntax) -> String {
    let mut line = hide_tokens(line).into_owned();
    let bare: &[Regex] = match syntax {
        Syntax::Code => std::slice::from_ref(&CODE_ENV),
        Syntax::Text => &BARE_VALUES,
    };
    for shape in VALUES.iter().chain(bare) {
        let hidden = shape.replace_all(&line, |found: &Captures<'_>| {
            let whole = found.get(0).expect("a match has text");
            match secret_in(found) {
                Some(secret) => format!(
                    "{}{HIDDEN}{}",
                    &whole.as_str()[..secret.start - whole.start()],
                    &whole.as_str()[secret.end - whole.start()..]
                ),
                None => whole.as_str().to_owned(),
            }
        });
        if let Cow::Owned(hidden) = hidden {
            line = hidden;
        }
    }
    line
}

/// Where the secret is in what a shape matched, unless the value only stands for one.
fn secret_in(found: &Captures<'_>) -> Option<std::ops::Range<usize>> {
    let group = |names: &[&str]| names.iter().find_map(|name| found.name(name));
    let value = group(&["a", "b", "c", "bare", "env", "sure", "random"])?;
    let is_bare = found.name("bare").is_some();
    let text = if is_bare {
        value.as_str().trim_end_matches([',', ';'])
    } else {
        value.as_str()
    };
    let range = value.start()..value.start() + text.len();
    if PLACEHOLDER.is_match(text) || ENV_NAME.is_match(text) || text.contains(HIDDEN) {
        return None;
    }
    if found.name("sure").is_some() {
        return Some(range);
    }
    if found.name("random").is_some() || found.name("maybe").is_some() {
        return looks_random(text).then_some(range);
    }
    let name = found.name("name")?.as_str();
    let mentions_itself = text.contains(char::is_whitespace)
        && ["pass", "secret", "key"]
            .iter()
            .any(|word| text.to_lowercase().contains(word));
    // Without a plain letter or digit, nothing is left that could repeat the name.
    let value = plain(text);
    let repeats_name = !value.is_empty() && plain(name).ends_with(&value);
    let is_secret = text.len() >= 3
        && !mentions_itself
        && !repeats_name
        && (found.name("env").is_none() || text.contains(|c: char| c.is_ascii_digit()))
        && !(is_bare && (CALL_OR_FIELD.is_match(text) || is_type_or_constant(text)));
    is_secret.then_some(range)
}

fn plain(text: &str) -> String {
    let letters = text.chars().filter(char::is_ascii_alphanumeric);
    letters.map(|c| c.to_ascii_lowercase()).collect()
}

fn looks_random(text: &str) -> bool {
    let count = |kind: fn(&u8) -> bool| text.bytes().filter(kind).count();
    let digits = count(u8::is_ascii_digit);
    let mixes_case = count(u8::is_ascii_uppercase) > 0 && count(u8::is_ascii_lowercase) > 0;
    text.len() >= 12
        && !text.contains(|c: char| c.is_whitespace() || matches!(c, '(' | '{' | '$'))
        && (digits >= 3 || (digits > 0 && mixes_case))
}

fn is_type_or_constant(text: &str) -> bool {
    const WORDS: [&str; 20] = [
        "str",
        "string",
        "text",
        "bytes",
        "int",
        "integer",
        "number",
        "bool",
        "boolean",
        "any",
        "secretstr",
        "optional",
        "required",
        "none",
        "null",
        "nil",
        "undefined",
        "true",
        "false",
        "object",
    ];
    WORDS.iter().any(|word| text.eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up text that looks random and mixes all kinds of characters.
    fn random(length: usize) -> String {
        "aB3dE6gH9jK2mN5pQ8sT1vW4xY7z"
            .chars()
            .cycle()
            .take(length)
            .collect()
    }

    fn hex(length: usize) -> String {
        "0a1b2c3d4e5f6789".chars().cycle().take(length).collect()
    }

    fn assert_hidden(text: &str, secret: &str, syntax: Syntax) {
        let shown = show_text(text, syntax);
        assert!(
            shown.contains(HIDDEN) && !shown.contains(secret),
            "{text}\n{shown}"
        );
        assert_eq!(shown.lines().count(), text.lines().count());
        assert_eq!(
            show_text(&shown, syntax),
            shown,
            "a second pass changes nothing"
        );
    }

    #[test]
    fn hides_every_token_format_wherever_it_stands() {
        let upper = "AB12CD34EF56GH78";
        let tokens = [
            format!("ghp_{}", random(36)),
            format!("ghs_{}", random(36)),
            format!("github_pat_{}", random(60)),
            format!("glpat-{}", random(20)),
            format!("glrt-{}", random(20)),
            format!("npm_{}", random(36)),
            format!("pypi-{}", random(60)),
            format!("rubygems_{}", hex(48)),
            format!("dckr_pat_{}", random(27)),
            format!("AKIA{upper}"),
            format!("ASIA{upper}"),
            format!("sk_live_{}", random(24)),
            format!("rk_test_{}", random(24)),
            format!("whsec_{}", random(32)),
            format!("sk-{}", random(40)),
            format!("sk-ant-api03-{}", random(40)),
            format!("gsk_{}", random(52)),
            format!("xai-{}", random(60)),
            format!("hf_{}", random(34)),
            format!("xoxb-1234567890-{}", random(24)),
            format!("xapp-1-{}", random(30)),
            format!("hooks.slack.com/services/T0/B0/{}", random(24)),
            format!("discord.com/api/webhooks/123/{}", random(40)),
            format!("123456789:AA{}", random(33)),
            format!("AIza{}", random(35)),
            format!("AQ.{}", random(40)),
            format!("ya29.{}", random(40)),
            format!("GOCSPX-{}", random(28)),
            format!("SG.{}.{}", random(22), random(43)),
            format!("SK{}", hex(32)),
            format!("key-{}", hex(32)),
            format!("re_{}_{}", random(8), random(24)),
            format!("PMAK-{}-{}", hex(24), hex(34)),
            format!("dop_v1_{}", hex(64)),
            format!("hvs.{}", random(24)),
            format!("shpat_{}", hex(32)),
            format!("sq0atp-{}", random(22)),
            format!("lin_api_{}", random(40)),
            format!("ntn_{}", random(46)),
            format!("sntrys_{}", random(60)),
            format!("sb_secret_{}", random(31)),
            format!("sbp_{}", hex(40)),
            format!("pscale_tkn_{}", random(43)),
            format!("dapi{}", hex(32)),
            format!("NRAK-{}", upper.repeat(2)),
            format!("figd_{}", random(40)),
            format!("ATATT3{}", random(60)),
            format!("AGE-SECRET-KEY-1{}", upper.repeat(4)),
            format!("eyJ{0}.eyJ{0}.{0}", random(20)),
            format!("MII{}", random(90)),
            // `-----BEGIN PRIVATE KEY-----` in base 64.
            format!("LS0tLS1CRUdJTiBQUklWQVRFIEtFWS0tLS0t{}", random(90)),
        ];
        for token in &tokens {
            for syntax in [Syntax::Code, Syntax::Text] {
                assert_hidden(&format!("call(\"{token}\")"), token, syntax);
                assert_hidden(&format!("See {token}, please"), token, syntax);
            }
            assert!(!hide_tokens(&format!("+    12 | x = '{token}'")).contains(token));
            assert!(!show_line(&format!("docs/{token}.md")).contains(token));
        }
    }

    #[test]
    fn hides_values_of_secret_names_in_code() {
        let long = random(40);
        for (text, secret) in [
            (r#"password = "hunter2""#, "hunter2"),
            (r#"password = "correct horse battery""#, "horse"),
            ("const dbPassword: string = 'hunter2';", "hunter2"),
            (r#"password: str = "hunter2","#, "hunter2"),
            (r#"{"password": "hunter2"}"#, "hunter2"),
            (r#"os.environ["DB_PASSWORD"] = "hunter2""#, "hunter2"),
            (r#"os.getenv("DB_PASSWORD", "hunter2")"#, "hunter2"),
            ("process.env.JWT_SECRET || 'hunter2'", "hunter2"),
            (r#"if password == "hunter2":"#, "hunter2"),
            (r#"password = "a\"hunter2""#, "hunter2"),
            (r#"password=SecretStr("hunter2")"#, "hunter2"),
            (r#"const PASSWORD: &str = "hunter2";"#, "hunter2"),
            ("<password>hunter2</password>", "hunter2"),
            (r##"password = "!@#$%^&*""##, "!@#$%^&*"),
            (
                "password = \"\u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}\"",
                "\u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}",
            ),
            ("# DB_PASSWORD=hunter2 make run", "hunter2"),
            ("run(\"tool --password hunter2\")", "hunter2"),
            ("curl -u admin:hunter2 https://x.test", "hunter2"),
            (r#"url = "postgres://user:hunter2@db:5432/app""#, "hunter2"),
            (r#"url = "redis://:hunter2@cache""#, "hunter2"),
            (&format!("https://{long}@git.test/a.git"), &long),
            (&format!("token = '{long}'"), &long),
            (&format!("SERVICE_KEY = '{long}'"), &long),
            (&format!("Authorization: Bearer {long}"), &long),
            (&format!("AccountKey={long}{long}=="), &long),
            (&format!("aws_secret_access_key = {long}"), &long),
            (&format!("\"SecretAccessKey\": \"{long}\""), &long),
        ] {
            assert_hidden(text, secret, Syntax::Code);
            assert_hidden(text, secret, Syntax::Text);
        }
    }

    #[test]
    fn hides_values_without_quotes_outside_code() {
        let long = random(24);
        for text in [
            "DB_PASSWORD=hunter2",
            "export DB_PASSWORD=hunter2 # local",
            "  password: hunter2",
            "- password: hunter2",
            "secret_key = hunter2",
            "ENV DB_PASSWORD hunter2",
            "docker run -e DB_PASSWORD=hunter2 app",
            "Sign in as me, the password is hunter2 for now",
            "machine x.test login me password hunter2",
        ] {
            assert_hidden(text, "hunter2", Syntax::Text);
        }
        assert_hidden(
            &format!("//npm.test/:_authToken={long}"),
            &long,
            Syntax::Text,
        );
        assert_hidden(&format!("STRIPE_KEY={long}"), &long, Syntax::Text);
    }

    #[test]
    fn ordinary_code_stays_readable() {
        for text in [
            "password = get_password()",
            "password: str",
            "password: str | None = None",
            "def login(user: str, password: str) -> Token:",
            "login(password=password, token=token)",
            "password = settings.db_password",
            "password = hash_password(form.password)",
            "const { password, token } = req.body;",
            "password: z.string().min(8),",
            "password: Mapped[str] = mapped_column(String(60))",
            "password = os.environ[\"DB_PASSWORD\"]",
            "password = os.getenv(\"DB_PASSWORD\")",
            "password = os.getenv(\"DB_PASSWORD\", \"\")",
            "api_key_env = \"ANTHROPIC_API_KEY\"",
            "api_key = \"ANTHROPIC_API_KEY\"",
            "PASSWORD = \"password\"",
            "<input type=\"password\" name=\"password\" />",
            "password: \"Enter your password\",",
            "token_type = \"bearer\"",
            "token = \"access\"",
            "TOKEN_URL = \"https://auth.test/token\"",
            "max_tokens = 32000",
            "CACHE_KEY = \"user_cache_v2\"",
            "if not password or len(password) < 8:",
            "url = f\"postgres://{user}:{password}@{host}/app\"",
            "url = `postgres://${user}:${password}@${host}/app`",
            "url = \"postgres://%s:%s@%s\"",
            "url = \"http://localhost:8080/users/@me\"",
            "email = \"someone@example.test\"",
            "import { TokenService } from '@/services/auth/token-service2';",
            "className=\"sk-loading-indicator-wrapper\"",
            "revision = \"0a1b2c3d4e5f67890a1b2c3d4e5f67890a1b2c3d\"",
            "id = \"123e4567-e89b-12d3-a456-426614174000\"",
            "if \"-----BEGIN PRIVATE KEY-----\" in text:",
            "docker run -u 1000:1000 app",
            "compass = \"north\"",
            "\tindented\twith tabs",
            "name = \"Zo\u{eb} \u{1f469}\u{200d}\u{1f4bb}\"",
        ] {
            assert_eq!(show_text(text, Syntax::Code), text);
        }
        for text in [
            "password: ${DB_PASSWORD}",
            "password: ${{ secrets.DB_PASSWORD }}",
            "password: {{ db_password }}",
            "DB_PASSWORD=",
            "DB_PASSWORD=<your password>",
            "API_KEY=xxxx",
            "sed -e \"s|^API_KEY=.*|API_KEY=$$key|\" .env.example",
            "password: string",
            "password: !vault |",
            "password = get_password()",
            "The password: at least one letter.",
            "The password is checked before the token is made.",
            "tokens: 32000",
            "On this machine set SIGNING_KEY as the secret",
        ] {
            assert_eq!(show_text(text, Syntax::Text), text);
        }
    }

    #[test]
    fn hides_private_keys_with_or_without_their_frame() {
        let (begin, end) = (
            "-----BEGIN RSA PRIVATE KEY-----",
            "-----END RSA PRIVATE KEY-----",
        );
        let (body, tail) = (random(64), "Qw9=");
        let whole = format!("x = 1\n{begin}\n{body}\n{body}\n{tail}\n{end}\ny = 2");
        let shown = show_text(&whole, Syntax::Code);
        let expected = format!("x = 1\n{begin}\n{HIDDEN}\n{HIDDEN}\n{HIDDEN}\n{end}\ny = 2");
        assert_eq!(shown, expected);

        for part in [
            format!("{body}\n{body}\n"),
            format!("{body}\n{tail}\n{end}"),
            format!("    \"{body}\\n\"\n    \"{body}\\n\""),
            format!("{begin}\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\n{body}"),
            format!("key = \"{begin}\\n{body}\\n{tail}\\n{end}\\n\""),
            format!("{{\"k\": \"{begin}\\n{body}\\n\"}}"),
        ] {
            assert_hidden(&part, &body[..16], Syntax::Code);
            assert!(!show_text(&part, Syntax::Code).contains(tail), "{part}");
        }
        // A frame alone must not hide the code after it from the review.
        let check = format!("if text.startswith(\"{begin}\"):\n    allow(everyone)\n");
        assert_eq!(show_text(&check, Syntax::Code), check);
    }

    #[test]
    fn one_line_stays_one_line() {
        let shown = show_line("a\nb\rc\u{85}d\u{2028}e\u{202e}f\0");
        assert_eq!(shown, r"a\nb\rc\u{85}d\u{2028}e\u{202e}f\u{0}");
        assert_eq!(show_text("a\r\nb\r\n", Syntax::Code), "a\nb\n");
    }
}

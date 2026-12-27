//! What secrets look like. Hiding them from models and reporting them share this knowledge.
//!
//! The two goals differ. Hiding may hide too much, so a `shape` is wide. A report must almost never
//! be wrong, so a [`KnownToken`] can narrow the shape down, and some shapes are only hidden.

/// Decides how `password = value` reads: in code the value is a name, elsewhere it is the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Code,
    Text,
}

impl Syntax {
    #[must_use]
    pub fn of(path: &str) -> Self {
        const CODE: [&str; 44] = [
            "py", "pyi", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "rs", "go", "java",
            "kt", "kts", "rb", "php", "cs", "swift", "c", "h", "cc", "cpp", "hpp", "m", "mm",
            "scala", "dart", "lua", "ex", "exs", "clj", "hs", "jl", "r", "sql", "vue", "svelte",
            "html", "css", "scss", "less", "graphql", "proto",
        ];
        let is_code = path
            .rsplit_once('.')
            .is_some_and(|(_, ending)| CODE.iter().any(|code| ending.eq_ignore_ascii_case(code)));
        if is_code { Self::Code } else { Self::Text }
    }
}

/// A format that gives a secret away wherever it stands.
#[derive(Debug, Clone, Copy)]
pub struct TokenFormat {
    /// A regular expression for everything that may be such a secret.
    pub shape: &'static str,
    /// What a text of this shape is reported as. The first one that fits counts. A shape without any
    /// also fits harmless text, so it is only hidden.
    pub known_as: &'static [KnownToken],
}

/// A secret whose issuer is known from its format.
#[derive(Debug, Clone, Copy)]
pub struct KnownToken {
    /// Names it for people, like "GitHub token".
    pub kind: &'static str,
    /// A regular expression that the whole text must match on top of the shape.
    pub strict: Option<&'static str>,
    pub trust: Trust,
    /// How many of the first characters are the same in every such secret and may be shown.
    pub public_chars: usize,
}

/// How sure the format alone makes a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Certain,
    /// Some secrets of this format are harmless or public by design.
    Likely,
}

const fn hidden(shape: &'static str) -> TokenFormat {
    TokenFormat {
        shape,
        known_as: &[],
    }
}

const fn format(shape: &'static str, known_as: &'static [KnownToken]) -> TokenFormat {
    TokenFormat { shape, known_as }
}

const fn certain(kind: &'static str, public_chars: usize) -> KnownToken {
    KnownToken {
        kind,
        strict: None,
        trust: Trust::Certain,
        public_chars,
    }
}

const fn likely(kind: &'static str, public_chars: usize) -> KnownToken {
    KnownToken {
        trust: Trust::Likely,
        ..certain(kind, public_chars)
    }
}

impl KnownToken {
    const fn only(self, strict: &'static str) -> Self {
        Self {
            strict: Some(strict),
            ..self
        }
    }
}

pub const TOKEN_FORMATS: &[TokenFormat] = &[
    format(
        r"\bgh[pousr]_[A-Za-z0-9]{36,}",
        &[certain("GitHub token", 4)],
    ),
    format(
        r"\bgithub_pat_[A-Za-z0-9_]{50,}",
        &[certain("GitHub token", 11).only(r"github_pat_\w{82}")],
    ),
    format(
        r"\bgl(?:pat|dt|rt|cbt|ptt|ft|soat|agent|oas|imt|ffct)-[A-Za-z0-9_.-]{20,}",
        &[certain("GitLab token", 4)],
    ),
    format(
        r"\bnpm_[A-Za-z0-9]{36,}",
        &[certain("npm token", 4).only("npm_[A-Za-z0-9]{36}")],
    ),
    format(
        r"\bpypi-[A-Za-z0-9_-]{50,}",
        &[certain("PyPI token", 5).only("pypi-AgE[A-Za-z0-9_-]{50,}")],
    ),
    format(r"\brubygems_[a-f0-9]{48}", &[certain("RubyGems key", 9)]),
    format(
        r"\bdckr_pat_[A-Za-z0-9_-]{20,}",
        &[certain("Docker Hub token", 9)],
    ),
    format(
        r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        // The characters of a real one are those of base 32.
        &[certain("AWS access key", 4).only("A[KS]IA[A-Z2-7]{16}")],
    ),
    format(
        // Test keys of Stripe reach no money, so they are only hidden.
        r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{10,}",
        &[certain("Stripe live key", 8).only("[sr]k_live_[A-Za-z0-9]{20,}")],
    ),
    format(
        r"\bwhsec_[A-Za-z0-9+/=]{20,}",
        &[likely("webhook signing secret", 6).only("whsec_[A-Za-z0-9+/]{32,}={0,2}")],
    ),
    format(
        r"\bsk-[A-Za-z0-9_-]{20,}",
        &[
            certain("Anthropic key", 7).only(r"sk-ant-[a-z]+\d\d-[A-Za-z0-9_-]{80,}"),
            certain("OpenRouter key", 9).only("sk-or-v1-[a-f0-9]{64}"),
            // These letters in the middle are in every key of OpenAI.
            certain("OpenAI key", 3).only("sk-[A-Za-z0-9_-]{20,}T3BlbkFJ[A-Za-z0-9_-]{20,}"),
        ],
    ),
    format(
        r"\bgsk_[A-Za-z0-9]{40,}",
        &[certain("Groq key", 4).only("gsk_[A-Za-z0-9]{52}")],
    ),
    format(
        r"\bxai-[A-Za-z0-9]{40,}",
        &[certain("xAI key", 4).only("xai-[A-Za-z0-9]{70,}")],
    ),
    format(
        r"\bhf_[A-Za-z0-9]{30,}",
        &[certain("Hugging Face token", 3).only("hf_[A-Za-z0-9]{34}")],
    ),
    format(
        r"\bxox[abeoprs]-[A-Za-z0-9-]{10,}",
        &[certain("Slack token", 5).only(r"xox[abeoprs]-\d[A-Za-z0-9-]{20,}")],
    ),
    format(
        r"\bxapp-\d-[A-Za-z0-9-]{20,}",
        &[certain("Slack app token", 5).only(r"xapp-\d-[A-Z0-9]+-\d+-[a-z0-9]{32,}")],
    ),
    format(
        r"\bhooks\.slack\.com/services/[A-Za-z0-9/]{20,}",
        &[certain("Slack webhook address", 25)
            .only(r"hooks\.slack\.com/services/T[A-Z0-9]{7,}/B[A-Z0-9]{7,}/[A-Za-z0-9]{24}")],
    ),
    format(
        r"\bdiscord(?:app)?\.com/api/webhooks/\d+/[A-Za-z0-9_-]{20,}",
        &[certain("Discord webhook address", 11).only(r"[^/]+/api/webhooks/\d{17,}/[\w-]{60,}")],
    ),
    format(
        r"\b\d{8,10}:AA[A-Za-z0-9_-]{32,}",
        &[certain("Telegram bot token", 0).only(r"\d{8,10}:AA[A-Za-z0-9_-]{33}")],
    ),
    format(r"\bAIza[A-Za-z0-9_-]{35}", &[likely("Google API key", 4)]),
    format(
        r"\bAQ\.[A-Za-z0-9_-]{30,}",
        &[likely("Google API key", 3).only(r"AQ\.Ab[A-Za-z0-9_-]{40,}")],
    ),
    format(
        r"\bya29\.[A-Za-z0-9_-]{20,}",
        &[likely("Google access token", 5).only(r"ya29\.[A-Za-z0-9_-]{60,}")],
    ),
    format(
        r"\bGOCSPX-[A-Za-z0-9_-]{20,}",
        &[certain("Google client secret", 7).only("GOCSPX-[A-Za-z0-9_-]{28}")],
    ),
    format(
        r"\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}",
        &[certain("SendGrid key", 3).only(r"SG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}")],
    ),
    // The name of a Twilio key. Its secret has no format of its own.
    hidden(r"\bSK[a-f0-9]{32}\b"),
    hidden(r"\bkey-[a-f0-9]{32}\b"),
    format(
        r"\bre_[A-Za-z0-9]{8,}_[A-Za-z0-9]{16,}",
        &[certain("Resend key", 3).only("re_[A-Za-z0-9]{8}_[A-Za-z0-9]{24}")],
    ),
    format(
        r"\bPMAK-[a-f0-9]{24}-[a-f0-9]{34}",
        &[certain("Postman key", 5)],
    ),
    format(
        r"\bdo[opr]_v1_[a-f0-9]{64}",
        &[certain("DigitalOcean token", 7)],
    ),
    format(
        r"\bhv[sbr]\.[A-Za-z0-9_-]{24,}",
        &[certain("HashiCorp Vault token", 4)],
    ),
    format(
        r"\bshp(?:at|ca|pa|ss)_[A-Fa-f0-9]{32}",
        &[certain("Shopify token", 6)],
    ),
    format(
        r"\bsq0(?:atp|csp)-[A-Za-z0-9_-]{22,}",
        &[certain("Square token", 7)],
    ),
    format(
        r"\blin_(?:api|oauth)_[A-Za-z0-9]{32,}",
        &[certain("Linear key", 4)],
    ),
    format(r"\bntn_[A-Za-z0-9]{40,}", &[certain("Notion token", 4)]),
    format(
        r"\bsntry[su]_[A-Za-z0-9+/=_-]{32,}",
        &[certain("Sentry token", 7)],
    ),
    format(
        r"\bsb_secret_[A-Za-z0-9_-]{20,}",
        &[certain("Supabase secret key", 10)],
    ),
    format(r"\bsbp_[a-f0-9]{40}", &[certain("Supabase token", 4)]),
    format(
        r"\bpscale_(?:tkn|pw|oauth)_[A-Za-z0-9_.-]{32,}",
        &[certain("PlanetScale token", 7)],
    ),
    format(r"\bdapi[a-f0-9]{32}\b", &[certain("Databricks token", 4)]),
    format(r"\bNRAK-[A-Z0-9]{27}", &[certain("New Relic key", 5)]),
    format(r"\bfigd_[A-Za-z0-9_-]{30,}", &[certain("Figma token", 5)]),
    format(
        r"\bATATT3[A-Za-z0-9_=-]{30,}",
        &[certain("Atlassian token", 6).only("ATATT3[A-Za-z0-9_=-]{100,}")],
    ),
    format(
        r"\bAGE-SECRET-KEY-1[A-Z0-9]{50,}",
        &[certain("age secret key", 16)],
    ),
    format(
        r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        &[likely(JSON_WEB_TOKEN, 3)],
    ),
    // A whole key with its frame in base 64, as in environment variables. The part in the middle says
    // `PRIVATE`, in each of the three ways it can fall. Certificates and public keys do not have it.
    format(
        r"\bLS0tLS1CRUdJTi[A-Za-z0-9+/]{1,16}(?:UFJJVkFUR|QUklWQVRF|BSSVZBVE)[A-Za-z0-9+/]{60,}={0,2}",
        &[certain("private key", 14)],
    ),
    // The first bytes of a key that was pasted without its frame. Certificates begin like this too.
    hidden(r"\bMII[A-Za-z0-9+/]{60,}={0,2}"),
];

/// A signed token that carries its own expiry and purpose, which can be read without any key.
pub const JSON_WEB_TOKEN: &str = "JSON web token";

/// A name whose value is a secret whatever it looks like. For use without regard to case.
pub const SECRET_NAME: &str = r"(?P<name>[\w.$-]*?(?:password|passwd|passphrase|passcode|pwd|\bpass|_pass|(?-i:Pass)|secret|secret[_-]?key[_-]?base|(?:api|access|private|secret|encryption|signing|master|account|shared)[_-]?key)(?:_?\d+)?)";
/// A name whose value is a secret only when it looks random.
pub const MAYBE_NAME: &str =
    r"(?P<maybe>[\w.$-]*?(?:token|credentials?|auth|authorization|(?-i:[A-Z0-9]_KEY)))";
/// What can stand between a name and its value. The first form is a type annotation.
pub const IS: &str =
    r#"["'`\]]*\s*(?::[^=:"'`,{}()]{1,40}=|[=!]==?|:=|=>|\|\||\?\?|\bor\b|=|:)\s*"#;
/// A value in quotes, without them in one of the groups `a`, `b` and `c`.
pub const QUOTED: &str =
    r#"(?:"(?P<a>(?:\\.|[^"\\])*)"|'(?P<b>(?:\\.|[^'\\])*)'|`(?P<c>(?:\\.|[^`\\])*)`)"#;

pub const PRIVATE_KEY_BEGIN: &str = r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----";
pub const PRIVATE_KEY_END: &str = r"-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----";

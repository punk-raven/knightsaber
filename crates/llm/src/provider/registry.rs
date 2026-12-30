//! The table of providers, checked against their documentation in December 2026.

use serde_json::{Map, Value, json};

use super::rejection::{Meaning, Rule, Sign};
use super::{Format, Provider, chat, responses};
use crate::gateway::{GatewayGroup, GatewayKind};
use crate::listing::{Endpoint, List, Paging, Shape};
use crate::retention::{RetentionControl, ZeroRetention};

impl Provider {
    pub fn of(kind: GatewayKind) -> &'static Self {
        match kind {
            GatewayKind::OpenAi => &OPEN_AI,
            GatewayKind::Anthropic => &ANTHROPIC,
            GatewayKind::Gemini => &GEMINI,
            GatewayKind::Mistral => &MISTRAL,
            GatewayKind::Xai => &XAI,
            GatewayKind::DeepSeek => &DEEP_SEEK,
            GatewayKind::OpenRouter => &OPEN_ROUTER,
            GatewayKind::MeshApi => &MESH_API,
            GatewayKind::Groq => &GROQ,
            GatewayKind::Vercel => &VERCEL,
            GatewayKind::Together => &TOGETHER,
            GatewayKind::Fireworks => &FIREWORKS,
            GatewayKind::DeepInfra => &DEEP_INFRA,
            GatewayKind::Cerebras => &CEREBRAS,
            GatewayKind::OwnServer(_) => &OWN_SERVER,
        }
    }
}

const fn rule(sign: Sign, meaning: Meaning) -> Rule {
    Rule { sign, meaning }
}

const fn models(shape: Shape) -> List {
    List {
        endpoint: Endpoint::Base("/models"),
        paging: Paging::None,
        shape,
    }
}

const fn zero_retention(
    control: RetentionControl,
    note: &'static str,
    source: Option<&'static str>,
) -> ZeroRetention {
    ZeroRetention {
        control,
        note,
        source,
        header: None,
    }
}

static OPEN_AI: Provider = Provider {
    id: "open_ai",
    name: "OpenAI",
    initials: "OA",
    group: GatewayGroup::Maker,
    warning: None,
    key_variable: "OPENAI_API_KEY",
    base_url: "https://api.openai.com/v1",
    key_header: None,
    headers: &[],
    format: Format::Responses(responses::Style {
        stores: true,
        bills_cache_writes_from: Some(responses::GPT_BILLS_CACHE_WRITES_FROM),
    }),
    // It reports all of these as 429, like a rate limit.
    rules: &[rule(
        Sign::Code(&[
            "api_key_spend_limit_exceeded",
            "credit_balance_exhausted",
            "insufficient_quota",
            "organization_spend_limit_exceeded",
            "organization_usage_limit_exceeded",
            "project_spend_limit_exceeded",
        ]),
        Meaning::NoCredit,
    )],
    key_check: None,
    lists: &[List {
        endpoint: Endpoint::Base("/models"),
        paging: Paging::AfterLast {
            size: None,
            cursor: "after",
        },
        shape: Shape::Names,
    }],
    catalog_id: Some("openai"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "OpenAI has to approve it for your organization or project.",
        Some("https://developers.openai.com/api/docs/guides/your-data"),
    ),
};

static ANTHROPIC: Provider = Provider {
    id: "anthropic",
    name: "Claude",
    initials: "CL",
    group: GatewayGroup::Maker,
    warning: None,
    key_variable: "ANTHROPIC_API_KEY",
    base_url: "https://api.anthropic.com/v1",
    key_header: None,
    headers: &[("anthropic-version", "2026-10-21")],
    format: Format::Messages,
    rules: &[
        // The monthly cap of the account comes as 429, and a limit of the operator as 400.
        rule(
            Sign::Code(&["billing_error", "enforced_spend_limit_reached"]),
            Meaning::NoCredit,
        ),
        rule(
            Sign::Words("You have reached your specified"),
            Meaning::NoCredit,
        ),
    ],
    key_check: None,
    lists: &[List {
        endpoint: Endpoint::Base("/models"),
        paging: Paging::AfterLast {
            size: Some(("limit", "1000")),
            cursor: "after_id",
        },
        shape: Shape::Claude,
    }],
    catalog_id: Some("anthropic"),
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "Anthropic has to switch it on for your organization. Some models, such as Opus 5.6, also need a special approval.",
        Some("https://platform.claude.com/docs/en/manage-claude/api-and-data-retention"),
    ),
};

static GEMINI: Provider = Provider {
    id: "gemini",
    name: "Gemini",
    initials: "GE",
    group: GatewayGroup::Maker,
    warning: Some(
        "With a free key, Google may use your code. Use a paid key for private repositories.",
    ),
    key_variable: "GEMINI_API_KEY",
    base_url: "https://generativelanguage.googleapis.com/v1",
    key_header: Some("x-goog-api-key"),
    headers: &[],
    format: Format::Interactions,
    rules: &[
        rule(
            Sign::Code(&[
                "blocklist",
                "content_blocked",
                "jailbreak",
                "language",
                "prohibited_content",
                "recitation",
                "safety",
                "spii",
            ]),
            Meaning::Blocked,
        ),
        // The list of models reports a wrong key as 400.
        rule(Sign::Code(&["API_KEY_INVALID"]), Meaning::WrongKey),
    ],
    key_check: None,
    lists: &[List {
        endpoint: Endpoint::Base("/models"),
        paging: Paging::PageToken { size: "1000" },
        shape: Shape::Gemini,
    }],
    catalog_id: Some("google"),
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "Google has to approve it for your project. Paid keys alone still log prompts for a while.",
        Some("https://aistudio.google.com/docs/zdr"),
    ),
};

static MISTRAL: Provider = Provider {
    id: "mistral",
    name: "Mistral",
    initials: "MI",
    group: GatewayGroup::Maker,
    warning: None,
    key_variable: "MISTRAL_API_KEY",
    base_url: "https://api.mistral.ai/v1",
    key_header: None,
    headers: &[],
    // Its answers are never stored there.
    format: Format::Responses(responses::Style {
        stores: false,
        bills_cache_writes_from: None,
    }),
    rules: &[rule(Sign::Code(&["1500"]), Meaning::NoModel)],
    key_check: None,
    lists: &[models(Shape::Mistral)],
    catalog_id: Some("mistral"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "Mistral switches it on when you ask its support.",
        Some("https://docs.mistral.ai/admin/monitor-comply/zero-data-retention"),
    ),
};

static XAI: Provider = Provider {
    id: "xai",
    name: "xAI",
    initials: "XA",
    group: GatewayGroup::Maker,
    warning: None,
    key_variable: "XAI_API_KEY",
    base_url: "https://api.grok.com/v1",
    key_header: None,
    headers: &[],
    format: Format::Responses(responses::Style {
        stores: true,
        bills_cache_writes_from: None,
    }),
    rules: &[rule(
        Sign::Words("Incorrect API key provided"),
        Meaning::WrongKey,
    )],
    key_check: Some(Endpoint::Base("/api-key")),
    lists: &[models(Shape::Xai)],
    catalog_id: Some("xai"),
    has_embeddings: false,
    zero_retention: ZeroRetention {
        control: RetentionControl::ByAccount,
        note: "An admin of your team can switch it on in the xAI console.",
        source: Some("https://docs.grok.com/developers/faq/security"),
        header: Some("x-zero-data-retention"),
    },
};

static DEEP_SEEK: Provider = Provider {
    id: "deep_seek",
    name: "DeepSeek",
    initials: "DS",
    group: GatewayGroup::Maker,
    warning: Some("Its terms are not clear about how your code is used."),
    key_variable: "DEEPSEEK_API_KEY",
    base_url: "https://api.deepseek.com",
    key_header: None,
    headers: &[],
    // Only this format can hold it to a schema.
    format: Format::Responses(responses::Style {
        stores: false,
        bills_cache_writes_from: None,
    }),
    rules: &[],
    key_check: Some(Endpoint::Base("/user/balance")),
    lists: &[models(Shape::DeepSeek)],
    catalog_id: Some("deepseek"),
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::Unavailable,
        "The documents of DeepSeek do not mention it.",
        Some(
            "https://cdn.deepseek.com/policies/en-US/deepseek-open-platform-terms-of-service.html",
        ),
    ),
};

static OPEN_ROUTER: Provider = Provider {
    id: "open_router",
    name: "OpenRouter",
    initials: "OR",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "OPENROUTER_API_KEY",
    base_url: "https://openrouter.ai/api/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        add_fields: Some(for_open_router),
        ..chat::PLAIN
    }),
    // What it names in a 403 when a limit in dollars is used up. Other 403s last.
    rules: &[rule(
        Sign::Code(&[
            "openrouter_guardrail_budget",
            "openrouter_key_limit",
            "openrouter_workspace_budget",
        ]),
        Meaning::NoCredit,
    )],
    key_check: Some(Endpoint::Base("/key")),
    // Only what the privacy settings of the account allow.
    lists: &[List {
        endpoint: Endpoint::Base("/models/user"),
        paging: Paging::None,
        shape: Shape::OpenRouter,
    }],
    catalog_id: Some("openrouter"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::PerCall,
        "Calls only go to companies on its list that keep nothing, not even to look for abuse.",
        Some("https://openrouter.ai/docs/guides/features/zdr.md"),
    ),
};

fn for_open_router(body: &mut Map<String, Value>) {
    let provider = json!({"data_collection": "deny", "require_parameters": true});
    body.insert("provider".into(), provider);

    let model = body["model"].as_str().unwrap_or_default();
    let version = model
        .strip_prefix("openai/")
        .and_then(responses::gpt_version);
    if version >= Some(responses::GPT_BILLS_CACHE_WRITES_FROM) {
        // Otherwise the whole prompt is written to the cache, which costs more than sending it.
        // Only the instructions come again in later calls.
        let explicit = json!({"mode": "explicit"});
        let system = &mut body["messages"][0]["content"];
        *system = json!([
            {"type": "text", "text": system.take(), "prompt_cache_breakpoint": explicit},
        ]);
        body.insert("prompt_cache_options".into(), explicit);
    }
}

static MESH_API: Provider = Provider {
    id: "mesh_api",
    name: "MeshAPI",
    initials: "MA",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "MESHAPI_API_KEY",
    base_url: "https://api.meshapi.ai/v1",
    key_header: None,
    headers: &[("X-Mesh-Version", "2026-11-12")],
    format: Format::Chat(chat::Style {
        add_fields: Some(for_mesh_api),
        hides_unknown_thinking: true,
        ..chat::PLAIN
    }),
    rules: &[],
    key_check: Some(Endpoint::Base("/balance")),
    lists: &[models(Shape::MeshApi)],
    catalog_id: None,
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::Unavailable,
        "MeshAPI only speaks for itself, not for the companies that it passes your code on to.",
        Some("https://meshapi.ai/security"),
    ),
};

fn for_mesh_api(body: &mut Map<String, Value>) {
    body.insert("cache".into(), json!(false));
}

static GROQ: Provider = Provider {
    id: "groq",
    name: "Groq",
    initials: "GQ",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "GROQ_API_KEY",
    base_url: "https://api.groq.com/openai/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        limit_field: "max_completion_tokens",
        ..chat::PLAIN
    }),
    // It reports its own spending limit as 400.
    rules: &[rule(Sign::Code(&["blocked_api_access"]), Meaning::NoCredit)],
    key_check: None,
    lists: &[models(Shape::Groq)],
    catalog_id: Some("groq"),
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "Switch it on in Groq under Data Controls.",
        Some("https://console.groq.com/docs/your-data"),
    ),
};

static VERCEL: Provider = Provider {
    id: "vercel",
    name: "Vercel AI Gateway",
    initials: "VG",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "AI_GATEWAY_API_KEY",
    base_url: "https://ai-gateway.vercel.sh/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::PLAIN),
    rules: &[rule(
        Sign::Code(&["no_zdr_providers_available"]),
        Meaning::NoZeroRetention,
    )],
    // Its list can be read without a key.
    key_check: Some(Endpoint::Base("/credits")),
    lists: &[models(Shape::Vercel)],
    catalog_id: Some("vercel"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::PerCall,
        "Vercel picks companies that promised it. It needs a paid plan or credits there.",
        Some("https://vercel.com/docs/ai-gateway/security-and-compliance/zdr"),
    ),
};

static TOGETHER: Provider = Provider {
    id: "together",
    name: "Together AI",
    initials: "TA",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "TOGETHER_API_KEY",
    base_url: "https://api.together.ai/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        repeats_schema: true,
        ..chat::PLAIN
    }),
    rules: &[],
    key_check: Some(Endpoint::Host("/v3/whoami")),
    lists: &[models(Shape::Together)],
    catalog_id: Some("togetherai"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "It is on when Prompt storage is off in your organization.",
        Some("https://docs.together.ai/docs/administration/zero-data-retention.md"),
    ),
};

static FIREWORKS: Provider = Provider {
    id: "fireworks",
    name: "Fireworks",
    initials: "FW",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "FIREWORKS_API_KEY",
    base_url: "https://api.fireworks.ai/inference/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        add_fields: Some(for_fireworks),
        ..chat::PLAIN
    }),
    // It suspends an account that has not paid.
    rules: &[rule(Sign::Status(412), Meaning::NoCredit)],
    key_check: None,
    lists: &[List {
        endpoint: Endpoint::Host("/v1/accounts/fireworks/models"),
        paging: Paging::PageToken { size: "200" },
        shape: Shape::Fireworks,
    }],
    catalog_id: Some("fireworks-ai"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByDefault,
        "Fireworks stores no prompts for open models, unless the law or abuse requires it.",
        Some("https://docs.fireworks.ai/guides/security_compliance/data_handling.md"),
    ),
};

fn for_fireworks(body: &mut Map<String, Value>) {
    // Otherwise it quietly leaves less room for the answer.
    body.insert("context_length_exceeded_behavior".into(), json!("error"));
}

static DEEP_INFRA: Provider = Provider {
    id: "deep_infra",
    name: "DeepInfra",
    initials: "DI",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "DEEPINFRA_API_KEY",
    base_url: "https://api.deepinfra.com/v1/openai",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        can_replace_model: true,
        ..chat::PLAIN
    }),
    rules: &[],
    // Its lists ignore a key that they do not like.
    key_check: Some(Endpoint::Host("/v1/me")),
    lists: &[
        models(Shape::DeepInfra),
        List {
            endpoint: Endpoint::Host("/models/list"),
            paging: Paging::None,
            shape: Shape::DeepInfraTags,
        },
    ],
    catalog_id: Some("deepinfra"),
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByDefault,
        "DeepInfra does not store prompts.",
        Some("https://docs.deepinfra.com/account/data-privacy.md"),
    ),
};

static CEREBRAS: Provider = Provider {
    id: "cerebras",
    name: "Cerebras",
    initials: "CB",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "CEREBRAS_API_KEY",
    base_url: "https://api.cerebras.ai/v1",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        limit_field: "max_completion_tokens",
        ..chat::PLAIN
    }),
    rules: &[],
    key_check: None,
    // The first one needs a key and has only names, the second one is public.
    lists: &[
        models(Shape::Names),
        List {
            endpoint: Endpoint::Host("/public/v1/models"),
            paging: Paging::None,
            shape: Shape::CerebrasFacts,
        },
    ],
    catalog_id: Some("cerebras"),
    has_embeddings: false,
    zero_retention: zero_retention(
        RetentionControl::ByDefault,
        "Cerebras says that it does not keep prompts and answers.",
        Some("https://www.cerebras.ai/privacy-policy"),
    ),
};

/// The id of the first own server. All others have their number behind it.
pub(crate) const OWN_SERVER_ID: &str = "own_server";

static OWN_SERVER: Provider = Provider {
    id: OWN_SERVER_ID,
    name: "Your own server",
    initials: "OS",
    group: GatewayGroup::Platform,
    warning: None,
    key_variable: "OWN_SERVER_API_KEY",
    base_url: "",
    key_header: None,
    headers: &[],
    format: Format::Chat(chat::Style {
        can_cut_prompt: true,
        ..chat::PLAIN
    }),
    // LiteLLM reports a spent budget as 422, and older versions as 429 or 400.
    rules: &[rule(Sign::Code(&["budget_exceeded"]), Meaning::NoCredit)],
    key_check: None,
    lists: &[models(Shape::OwnServer)],
    catalog_id: None,
    has_embeddings: true,
    zero_retention: zero_retention(
        RetentionControl::ByAccount,
        "Only you know what your server keeps, and whether it passes your code on.",
        None,
    ),
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_entry_belongs_to_its_provider_and_has_names_of_its_own() {
        for kind in GatewayKind::ALL {
            let provider = Provider::of(kind);
            assert_eq!(json!(kind), provider.id, "stored data uses this name");
            assert_eq!(GatewayKind::from_id(provider.id), Some(kind));
            assert!(!provider.lists.is_empty());
        }
        let names: [fn(GatewayKind) -> &'static str; 3] = [
            |kind| Provider::of(kind).name,
            GatewayKind::initials,
            GatewayKind::key_variable,
        ];
        for name in names {
            let names: HashSet<_> = GatewayKind::ALL.into_iter().map(name).collect();
            assert_eq!(names.len(), GatewayKind::ALL.len());
        }
    }
}

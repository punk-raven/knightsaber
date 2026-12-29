//! How each provider describes a model. The unit of a price is fixed for each of them, because no
//! number shows its own.

use std::collections::BTreeMap;

use serde_json::Value;

use super::ListedModel;
use crate::price::{Price, Rates, Tier};

const PER_TOKEN: f64 = 1e6;
const PER_MILLION: f64 = 1.0;
/// xAI writes US cents for 100 million tokens.
const XAI_UNIT: f64 = 1e-4;

/// Words in the names of models that make pictures, sound or numbers, or that only judge a text.
const OTHER_WORK: [&str; 38] = [
    "antigravity",
    "audio",
    "babbage",
    "banana",
    "classifier",
    "computer",
    "dall",
    "davinci",
    "embed",
    "embedding",
    "embeddings",
    "guard",
    "image",
    "imagen",
    "imagine",
    "live",
    "lyria",
    "moderation",
    "music",
    "ocr",
    "orpheus",
    "realtime",
    "rerank",
    "reranker",
    "research",
    "robotics",
    "safeguard",
    "search",
    "sora",
    "speech",
    "stt",
    "transcribe",
    "translate",
    "tts",
    "veo",
    "video",
    "voxtral",
    "whisper",
];

/// Whether the name says nothing against reviewing code.
pub(crate) fn is_for_reviews(id: &str) -> bool {
    let id = id.to_lowercase();
    // Google's makes videos. Elsewhere the word stands for models that also take pictures.
    !id.contains("gemini-omni")
        && !id
            .split(|sign: char| !sign.is_alphanumeric())
            .any(|word| OTHER_WORK.contains(&word))
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Shape {
    /// Only names, with the rest taken from the price catalog.
    Names,
    Claude,
    Gemini,
    Mistral,
    Xai,
    DeepSeek,
    OpenRouter,
    MeshApi,
    Groq,
    Vercel,
    Together,
    Fireworks,
    DeepInfra,
    /// The second list of DeepInfra, which alone tells who can be held to a schema.
    DeepInfraTags,
    CerebrasFacts,
    OwnServer,
}

impl Shape {
    /// Reads one entry of the first list. Returns nothing for a model that cannot review code.
    pub fn model(self, entry: &Value) -> Option<ListedModel> {
        let id = match self {
            Self::Gemini | Self::Fireworks => entry["name"].as_str()?,
            _ => entry["id"].as_str().or_else(|| entry["name"].as_str())?,
        };
        let id = match self {
            Self::Gemini => id.strip_prefix("models/").unwrap_or(id),
            _ => id,
        };
        let mut model = ListedModel {
            id: id.to_owned(),
            name: id.to_owned(),
            context: None,
            max_output: None,
            can_think: None,
            takes_schema: None,
            price: None,
        };
        self.is_usable(entry).then(|| {
            self.add_facts(entry, &mut model);
            model
        })
    }

    /// Adds what a further list says to the models that the first one named.
    pub fn describe(self, entry: &Value, models: &mut BTreeMap<String, ListedModel>) {
        let id = entry["id"]
            .as_str()
            .or_else(|| entry["model_name"].as_str());
        let Some(id) = id else { return };
        if !self.is_usable(entry) {
            models.remove(id);
        } else if let Some(model) = models.get_mut(id) {
            self.add_facts(entry, model);
        }
    }

    fn is_usable(self, entry: &Value) -> bool {
        let is_false = |value: &Value| value.as_bool() == Some(false);
        let is_true = |value: &Value| value.as_bool() == Some(true);
        match self {
            Self::Claude => entry["lifecycle"] != "retired",
            Self::Gemini => {
                let methods = entry["supportedGenerationMethods"].as_array();
                methods.is_none_or(|methods| methods.iter().any(|name| name == "generateContent"))
            }
            Self::Mistral => !is_false(&entry["capabilities"]["completion_chat"]),
            Self::OpenRouter => writes_only_text(&entry["architecture"]["output_modalities"]),
            Self::MeshApi => entry["model_type"] == "text",
            Self::Groq => !is_false(&entry["active"]),
            Self::Vercel => {
                entry["type"] == "language" && writes_only_text(&entry["modalities"]["output"])
            }
            // Its documentation no longer describes the fields, so only a clear answer counts.
            Self::Together => {
                let kind = entry["type"].as_str();
                kind.is_none_or(|kind| ["chat", "language", "code"].contains(&kind))
            }
            Self::Fireworks => !is_false(&entry["supportsServerless"]),
            Self::DeepInfraTags => {
                entry["type"] == "text-generation" && entry["deprecated"].is_null()
            }
            Self::CerebrasFacts => !is_true(&entry["deprecated"]),
            Self::Names | Self::Xai | Self::DeepSeek | Self::DeepInfra | Self::OwnServer => true,
        }
    }

    fn add_facts(self, entry: &Value, model: &mut ListedModel) {
        let flag = |value: &Value| value.as_bool();
        let names = |list: &Value, name: &str| {
            let list = list.as_array()?;
            Some(list.iter().any(|known| known == name))
        };
        if let Some(name) = ["display_name", "displayName", "name"]
            .into_iter()
            .find_map(|field| entry[field].as_str())
            .filter(|name| !name.is_empty())
            && !matches!(self, Self::Fireworks if entry["displayName"].is_null())
        {
            model.name = name.to_owned();
        }
        match self {
            Self::Names => {}
            Self::Claude => {
                let can = &entry["capabilities"];
                model.context = entry["max_input_tokens"].as_u64();
                model.max_output = entry["max_tokens"].as_u64();
                model.can_think = flag(&can["thinking"]["supported"]);
                model.takes_schema = flag(&can["structured_outputs"]["supported"]);
            }
            Self::Gemini => {
                model.context = entry["inputTokenLimit"].as_u64();
                model.max_output = entry["outputTokenLimit"].as_u64();
                model.can_think = flag(&entry["thinking"]);
            }
            Self::Mistral => {
                model.context = entry["max_context_length"].as_u64();
                model.can_think = flag(&entry["capabilities"]["reasoning"]);
            }
            Self::Xai => {
                model.context = entry["context_length"].as_u64();
                model.price = xai_price(entry);
            }
            Self::DeepSeek => {
                model.context = entry["context_window"].as_u64();
                model.max_output = entry["max_output_tokens"].as_u64();
                let levels = entry["effort"]["supported_levels"].as_array();
                model.can_think = levels.map(|levels| !levels.is_empty());
            }
            Self::OpenRouter => {
                let can = &entry["supported_parameters"];
                model.context = entry["context_length"].as_u64();
                model.max_output = entry["top_provider"]["max_completion_tokens"].as_u64();
                model.can_think = names(can, "reasoning");
                model.takes_schema = names(can, "structured_outputs");
                model.price = open_router_price(&entry["pricing"]);
            }
            Self::MeshApi => {
                model.context = entry["context_length"].as_u64();
                model.can_think = flag(&entry["supports_thinking"]);
                model.takes_schema = flag(&entry["supports_structured_output"]);
                model.price = mesh_price(entry);
            }
            Self::Groq => {
                model.context = entry["context_window"].as_u64();
                model.max_output = entry["max_completion_tokens"].as_u64();
            }
            Self::Vercel => {
                model.context = entry["context_window"].as_u64();
                model.max_output = entry["max_tokens"].as_u64();
                model.can_think = names(&entry["tags"], "reasoning");
                model.takes_schema = names(&entry["tags"], "structured-output");
                model.price = vercel_price(&entry["pricing"]);
            }
            Self::Together => model.context = entry["context_length"].as_u64(),
            Self::Fireworks => model.context = entry["contextLength"].as_u64(),
            Self::DeepInfra => {
                let facts = &entry["metadata"];
                model.context = facts["context_length"].as_u64();
                model.max_output = facts["max_tokens"].as_u64();
                model.can_think = names(&facts["tags"], "reasoning");
                let prices = &facts["pricing"];
                let fields = ["input_tokens", "output_tokens", "cache_read_tokens", ""];
                model.price = rates(prices, fields, PER_MILLION).map(plain);
            }
            Self::DeepInfraTags => {
                model.takes_schema = names(&entry["tags"], "structured-output");
            }
            Self::CerebrasFacts => {
                model.context = entry["limits"]["max_context_length"].as_u64();
                model.max_output = entry["limits"]["max_completion_tokens"].as_u64();
                model.can_think = flag(&entry["capabilities"]["reasoning"]);
                model.takes_schema = flag(&entry["capabilities"]["structured_outputs"]);
                let fields = ["prompt", "completion", "", ""];
                model.price = rates(&entry["pricing"], fields, PER_TOKEN).map(plain);
            }
            Self::OwnServer => {
                let context = ["max_model_len", "context_length", "max_context_length"];
                let context = context.into_iter().find_map(|name| entry[name].as_u64());
                // This is how llama.cpp names it.
                model.context = context.or_else(|| entry["meta"]["n_ctx"].as_u64());
            }
        }
        model.price.take_if(|price| !price.is_valid());
    }
}

fn writes_only_text(kinds: &Value) -> bool {
    let kinds = kinds.as_array();
    kinds.is_none_or(|kinds| kinds.iter().all(|kind| kind == "text"))
}

fn plain(rates: Rates) -> Price {
    Price {
        rates,
        tiers: Vec::new(),
        at_peak: None,
    }
}

/// Reads an amount, which can be a number or a text. A negative one means that there is no price.
pub(crate) fn amount(value: &Value) -> Option<f64> {
    let amount = value.as_f64().or_else(|| value.as_str()?.parse().ok())?;
    (amount.is_finite() && amount >= 0.0).then_some(amount)
}

/// Reads the prices for input, output, cached input and written cache from these fields.
fn rates(prices: &Value, fields: [&str; 4], unit: f64) -> Option<Rates> {
    let price = |field: &str| amount(&prices[field]).map(|usd| tidy(usd * unit));
    let [input, output, cache_read, cache_write] = fields;
    Some(Rates {
        input: price(input)?,
        output: price(output)?,
        cache_read: price(cache_read),
        cache_write: price(cache_write),
    })
}

/// Drops the noise that a change of the unit adds, so that `0.1` does not become `0.09999999`.
fn tidy(usd: f64) -> f64 {
    (usd * 1e9).round() / 1e9
}

fn open_router_price(prices: &Value) -> Option<Price> {
    const FIELDS: [&str; 4] = [
        "prompt",
        "completion",
        "input_cache_read",
        "input_cache_write",
    ];
    let mut base = rates(prices, FIELDS, PER_TOKEN)?;
    let mut tiers = Vec::new();
    for other in prices["overrides"].as_array().into_iter().flatten() {
        let Some(rates) = rates(other, FIELDS, PER_TOKEN) else {
            continue;
        };
        match other["min_prompt_tokens"].as_u64() {
            Some(from) => tiers.push(Tier {
                above: from.saturating_sub(1),
                rates,
            }),
            // Another price at some hours of the day, of which the highest is the safe one.
            None if rates.input + rates.output > base.input + base.output => base = rates,
            None => {}
        }
    }
    Some(Price {
        rates: base,
        tiers,
        at_peak: None,
    })
}

fn mesh_price(entry: &Value) -> Option<Price> {
    let prices = &entry["pricing"];
    if prices["pricing_unit"] != "per_1m_tokens" {
        return None;
    }
    let base = [
        "prompt_usd_per_1m",
        "completion_usd_per_1m",
        "cache_read_input_usd_per_1m",
        "cache_write_input_usd_per_1m",
    ];
    let long = [
        "long_context_input_usd_per_1m",
        "long_context_output_usd_per_1m",
        "long_context_cache_read_input_usd_per_1m",
        "long_context_cache_write_input_usd_per_1m",
    ];
    let mut price = plain(rates(prices, base, PER_MILLION)?);
    if let Some(above) = entry["standard_context_threshold"].as_u64()
        && let Some(rates) = rates(prices, long, PER_MILLION)
    {
        price.tiers.push(Tier { above, rates });
    }
    Some(price)
}

fn vercel_price(prices: &Value) -> Option<Price> {
    const FIELDS: [&str; 4] = ["input", "output", "input_cache_read", "input_cache_write"];
    let base = rates(prices, FIELDS, PER_TOKEN)?;
    // Each price has steps of its own, which normally start at the same sizes.
    let mut starts: Vec<u64> = FIELDS
        .iter()
        .filter_map(|field| prices[format!("{field}_tiers")].as_array())
        .flatten()
        .filter_map(|step| step["min"].as_u64())
        .filter(|start| *start > 0)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    let price_from = |field: &str, start: u64| {
        let steps = prices[format!("{field}_tiers")].as_array()?;
        let reached = steps
            .iter()
            .filter(|step| step["min"].as_u64() <= Some(start));
        let step = reached.max_by_key(|step| step["min"].as_u64())?;
        amount(&step["cost"]).map(|usd| tidy(usd * PER_TOKEN))
    };
    let tiers = starts.into_iter().map(|start| {
        let [input, output, cache_read, cache_write] = FIELDS.map(|field| price_from(field, start));
        Tier {
            above: start - 1,
            rates: Rates {
                input: input.unwrap_or(base.input),
                output: output.unwrap_or(base.output),
                cache_read: cache_read.or(base.cache_read),
                cache_write: cache_write.or(base.cache_write),
            },
        }
    });
    Some(Price {
        tiers: tiers.collect(),
        ..plain(base)
    })
}

fn xai_price(entry: &Value) -> Option<Price> {
    let base = [
        "prompt_text_token_price",
        "completion_text_token_price",
        "cached_prompt_text_token_price",
        "",
    ];
    let long = [
        "prompt_text_token_price_long_context",
        "completion_text_token_price_long_context",
        "cached_prompt_text_token_price_long_context",
        "",
    ];
    // It writes 0 for a price that a model does not have, for example the one for pictures.
    let known = |rates: &Rates| rates.input > 0.0 && rates.output > 0.0;
    let cached = |mut rates: Rates| {
        rates.cache_read.take_if(|usd| *usd == 0.0);
        rates
    };
    let base = cached(rates(entry, base, XAI_UNIT).filter(known)?);
    let mut price = plain(base);
    if let Some(above) = entry["long_context_threshold"]
        .as_u64()
        .filter(|size| *size > 0)
        && let Some(rates) = rates(entry, long, XAI_UNIT).filter(known)
    {
        price.tiers.push(Tier {
            above: above - 1,
            rates: cached(rates),
        });
    }
    Some(price)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rates_of(input: f64, output: f64, read: f64, write: Option<f64>) -> Rates {
        Rates {
            input,
            output,
            cache_read: Some(read),
            cache_write: write,
        }
    }

    #[test]
    fn each_provider_has_its_own_unit_and_steps() {
        let astra = Price {
            rates: rates_of(8.0, 40.0, 0.4, Some(10.0)),
            tiers: vec![Tier {
                above: 271_999,
                rates: rates_of(16.0, 60.0, 0.8, Some(20.0)),
            }],
            at_peak: None,
        };
        let open_router = json!({
            "prompt": "0.000008", "completion": "0.00004", "input_cache_read": "0.0000004",
            "input_cache_write": "0.00001", "web_search": "0.01",
            "overrides": [{
                "min_prompt_tokens": 272_000, "prompt": "0.000016", "completion": "0.00006",
                "input_cache_read": "0.0000008", "input_cache_write": "0.00002",
            }],
        });
        assert_eq!(open_router_price(&open_router), Some(astra.clone()));

        let steps = |low: &str, high: &str| json!([{"cost": low, "min": 0, "max": 272_000}, {"cost": high, "min": 272_000}]);
        let vercel = json!({
            "input": "0.000008", "input_tiers": steps("0.000008", "0.000016"),
            "output": "0.00004", "output_tiers": steps("0.00004", "0.00006"),
            "input_cache_read": "0.0000004",
            "input_cache_read_tiers": steps("0.0000004", "0.0000008"),
            "input_cache_write": "0.00001",
            "input_cache_write_tiers": steps("0.00001", "0.00002"),
        });
        assert_eq!(vercel_price(&vercel), Some(astra.clone()));

        let mesh = json!({
            "standard_context_threshold": 271_999,
            "pricing": {
                "pricing_unit": "per_1m_tokens",
                "prompt_usd_per_1m": "8.00000000", "completion_usd_per_1m": "40.00000000",
                "cache_read_input_usd_per_1m": "0.40000000",
                "cache_write_input_usd_per_1m": "10.00000000",
                "long_context_input_usd_per_1m": "16.00000000",
                "long_context_output_usd_per_1m": "60.00000000",
                "long_context_cache_read_input_usd_per_1m": "0.80000000",
                "long_context_cache_write_input_usd_per_1m": "20.00000000",
            },
        });
        assert_eq!(mesh_price(&mesh), Some(astra));

        let xai = json!({
            "prompt_text_token_price": 12_500, "completion_text_token_price": 25_000,
            "cached_prompt_text_token_price": 2_000, "long_context_threshold": 200_000,
            "prompt_text_token_price_long_context": 25_000,
            "completion_text_token_price_long_context": 50_000,
            "cached_prompt_text_token_price_long_context": 0,
        });
        let price = xai_price(&xai).unwrap();
        assert_eq!(price.rates, rates_of(1.25, 2.5, 0.2, None));
        assert_eq!(
            (price.tiers[0].rates.input, price.tiers[0].rates.cache_read),
            (2.5, None)
        );
    }

    #[test]
    fn a_missing_price_is_unknown_and_a_price_of_zero_is_free() {
        let price =
            |prompt: Value| open_router_price(&json!({"prompt": prompt, "completion": "0"}));
        assert!(price(json!("0")).unwrap().is_free());
        for unknown in [json!("-1"), json!(null), json!("free"), json!("NaN")] {
            assert_eq!(price(unknown.clone()), None, "{unknown}");
        }
        let images = json!({"pricing": {"pricing_unit": "per_image", "prompt_usd_per_1m": "1",
                                        "completion_usd_per_1m": "1"}});
        assert_eq!(mesh_price(&images), None);
        assert_eq!(xai_price(&json!({"prompt_text_token_price": 0})), None);
    }

    #[test]
    fn a_price_by_the_hour_counts_with_its_highest_amount() {
        let prices = json!({
            "prompt": "0.000000075", "completion": "0.0000003",
            "overrides": [
                {"utc_start": 100, "utc_end": 1500, "prompt": "0.00000015", "completion": "0.0000006"},
            ],
        });
        let price = open_router_price(&prices).unwrap();
        assert_eq!((price.rates.input, price.rates.output), (0.15, 0.6));
    }

    #[test]
    fn models_for_other_work_are_known_by_their_names() {
        for id in [
            "gemini-3-pro-image",
            "gemini-nano-banana-3",
            "lyria-4",
            "antigravity-preview-latest",
            "deep-research-preview-04-2026",
            "gemini-embedding-001",
            "text-embedding-3-small",
            "whisper-large-v3-turbo",
            "meta-llama/llama-prompt-guard-2-22m",
            "gpt-image-2",
            "gpt-4o-search-preview",
            "openai/gpt-oss-safeguard-20b",
            "gemini-3.1-flash-live-preview",
            "gemini-omni-1.2-flash",
        ] {
            assert!(!is_for_reviews(id), "{id}");
        }
        for id in [
            "gemini-3.8-flash",
            "claude-opus-5-6",
            "gpt-6.2-sol",
            "openai/gpt-oss-120b",
            "allenai/olive-2",
            "mistral-large-4",
            "vendor/coder-instruct",
            "gemma-4-31b-it",
        ] {
            assert!(is_for_reviews(id), "{id}");
        }
    }
}

//! The public price list of models.dev, which covers providers that do not tell their own prices.

use std::collections::BTreeMap;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{HttpClient, read_text};
use crate::error::LlmError;
use crate::gateway::GatewayKind;
use crate::listing::ListedModel;
use crate::price::{Price, Rates, Tier};

/// Where the catalog is published.
pub const CATALOG_URL: &str = "https://models.dev/api.json";

/// DeepSeek doubles its prices at busy hours, and the catalog has the lower ones.
const DEEP_SEEK_AT_PEAK: f64 = 2.0;

/// What is known about the models of each provider. The same model costs something else elsewhere, so
/// an entry only counts for its own provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog(BTreeMap<GatewayKind, BTreeMap<String, Entry>>);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    name: String,
    context: Option<u64>,
    max_output: Option<u64>,
    can_think: Option<bool>,
    takes_schema: Option<bool>,
    writes_only_text: bool,
    price: Option<Price>,
}

impl HttpClient {
    /// Downloads the catalog and keeps what is about the supported providers.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be read or holds next to nothing, so that a broken file never replaces a
    /// good one.
    pub async fn fetch_catalog(&self, url: &str) -> Result<Catalog, LlmError> {
        let url = Url::parse(url).map_err(|_| LlmError::BadAddress)?;
        let response = self.get(url)?.send().await.map_err(LlmError::Transport)?;
        if !response.status().is_success() {
            return Err(LlmError::Rejected {
                status: response.status(),
                message: "no price list".to_owned(),
                retry_after: None,
            });
        }
        let text = read_text(response).await?;
        let catalog = serde_json::from_str(&text).map(|all| Catalog::read(&all));
        catalog
            .ok()
            .filter(|catalog| !catalog.0.is_empty())
            .ok_or(LlmError::NotAList)
    }
}

impl Catalog {
    fn read(all: &Value) -> Self {
        let mut providers = BTreeMap::new();
        for kind in GatewayKind::ALL {
            let Some(id) = kind.provider().catalog_id else {
                continue;
            };
            let Some(models) = all[id]["models"].as_object() else {
                continue;
            };
            let entries = models
                .iter()
                .map(|(id, model)| (id.clone(), read_entry(kind, id, model)));
            providers.insert(kind, entries.collect());
        }
        Self(providers)
    }

    /// Fills in what the provider did not tell about its models, and leaves out those that the
    /// catalog knows to be unfit for reviews.
    #[must_use]
    pub fn complete(&self, kind: GatewayKind, models: Vec<ListedModel>) -> Vec<ListedModel> {
        let Some(known) = self.0.get(&kind) else {
            return models;
        };
        models
            .into_iter()
            .filter_map(|mut model| {
                let Some(entry) = known.get(&model.id) else {
                    return Some(model);
                };
                let takes_schema = model.takes_schema.or(entry.takes_schema);
                // Groq answers everyone else with an error, and its own list does not tell.
                let is_doubtful = kind == GatewayKind::Groq && takes_schema.is_none();
                if takes_schema == Some(false) || is_doubtful || !entry.writes_only_text {
                    return None;
                }
                if model.name == model.id {
                    model.name.clone_from(&entry.name);
                }
                model.context = model.context.or(entry.context);
                model.max_output = model.max_output.or(entry.max_output);
                model.can_think = model.can_think.or(entry.can_think);
                model.price = model.price.or_else(|| entry.price.clone());
                Some(model)
            })
            .collect()
    }
}

fn read_entry(kind: GatewayKind, id: &str, model: &Value) -> Entry {
    let outputs = model["modalities"]["output"].as_array();
    Entry {
        name: model["name"].as_str().unwrap_or(id).to_owned(),
        context: model["limit"]["context"].as_u64(),
        max_output: model["limit"]["output"].as_u64(),
        can_think: model["reasoning"].as_bool(),
        takes_schema: model["structured_output"].as_bool(),
        writes_only_text: outputs.is_none_or(|kinds| kinds.iter().all(|kind| kind == "text")),
        price: read_price(kind, &model["cost"]),
    }
}

fn read_price(kind: GatewayKind, cost: &Value) -> Option<Price> {
    let tiers = cost["tiers"].as_array().into_iter().flatten();
    let tiers = tiers.filter(|tier| tier["tier"]["type"] == "context");
    let price = Price {
        rates: read_rates(cost)?,
        tiers: tiers
            .filter_map(|tier| {
                Some(Tier {
                    above: tier["tier"]["size"].as_u64()?,
                    rates: read_rates(tier)?,
                })
            })
            .collect(),
        at_peak: (kind == GatewayKind::DeepSeek).then_some(DEEP_SEEK_AT_PEAK),
    };
    price.is_valid().then_some(price)
}

fn read_rates(cost: &Value) -> Option<Rates> {
    // Some models bill their thinking at a price of its own, which is never told apart in an answer.
    let output = cost["output"].as_f64()?;
    let thinking = cost["reasoning"].as_f64().unwrap_or_default();
    Some(Rates {
        input: cost["input"].as_f64()?,
        output: output.max(thinking),
        cache_read: cost["cache_read"].as_f64(),
        cache_write: cost["cache_write"].as_f64(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listed(id: &str) -> ListedModel {
        ListedModel {
            id: id.into(),
            name: id.into(),
            context: None,
            max_output: None,
            can_think: None,
            takes_schema: None,
            price: None,
        }
    }

    fn catalog() -> Catalog {
        let model = |schema: Value, output: &str, cost: Value| {
            json!({"name": "Nice Name", "reasoning": true, "structured_output": schema,
                   "modalities": {"output": [output]}, "limit": {"context": 1000, "output": 100},
                   "cost": cost})
        };
        let price = json!({"input": 1, "output": 2, "cache_read": 0.1});
        Catalog::read(&json!({
            "groq": {"models": {
                "good": model(json!(true), "text", price.clone()),
                "unsure": model(json!(null), "text", price.clone()),
                "no-price": model(json!(true), "text", json!(null)),
                "free": model(json!(true), "text", json!({"input": 0, "output": 0})),
            }},
            "openai": {"models": {
                "good": model(json!(true), "text", json!({"input": 8, "output": 40, "tiers": [
                    {"input": 16, "output": 60, "tier": {"type": "context", "size": 272_000}},
                ]})),
                "unsure": model(json!(null), "text", price.clone()),
                "no-schema": model(json!(false), "text", price.clone()),
                "painter": model(json!(null), "image", price.clone()),
            }},
            "deepseek": {"models": {"good": model(json!(true), "text", price)}},
            "someone-else": {"models": {}},
        }))
    }

    #[test]
    fn a_price_only_counts_for_its_own_provider() {
        let catalog = catalog();
        let price = |kind, id: &str| {
            let models = catalog.complete(kind, vec![listed(id)]);
            models.first().and_then(|model| model.price.clone())
        };
        let on_groq = price(GatewayKind::Groq, "good").unwrap();
        assert_eq!(
            (on_groq.rates.input, on_groq.rates.cache_read),
            (1.0, Some(0.1))
        );
        let at_open_ai = price(GatewayKind::OpenAi, "good").unwrap();
        assert_eq!(
            (at_open_ai.rates.input, at_open_ai.tiers[0].above),
            (8.0, 272_000)
        );
        assert_eq!(price(GatewayKind::Together, "good"), None);
        assert_eq!(price(GatewayKind::Groq, "no-price"), None);
        let free = Some(Price::flat(0.0, 0.0));
        assert_eq!(price(GatewayKind::Groq, "free"), free);
        assert_eq!(
            price(GatewayKind::DeepSeek, "good").unwrap().at_peak,
            Some(2.0)
        );
    }

    #[test]
    fn what_the_provider_says_comes_first_and_unfit_models_are_left_out() {
        let catalog = catalog();
        let own = ListedModel {
            name: "Own".into(),
            context: Some(5),
            price: Some(Price::flat(3.0, 3.0)),
            ..listed("good")
        };
        let found = catalog.complete(GatewayKind::OpenAi, vec![own.clone()]);
        let expected = ListedModel {
            max_output: Some(100),
            can_think: Some(true),
            ..own
        };
        assert_eq!(found, [expected]);
        let ids = |kind, ids: &[&str]| -> Vec<String> {
            let models = ids.iter().map(|id| listed(id)).collect();
            catalog
                .complete(kind, models)
                .into_iter()
                .map(|model| model.id)
                .collect()
        };
        let all = ["new", "good", "unsure", "no-schema", "painter"];
        assert_eq!(ids(GatewayKind::OpenAi, &all), ["new", "good", "unsure"]);
        assert_eq!(ids(GatewayKind::Groq, &["good", "unsure"]), ["good"]);
    }

    #[test]
    fn the_catalog_survives_being_stored() {
        let stored = serde_json::to_string(&catalog()).unwrap();
        assert_eq!(serde_json::from_str::<Catalog>(&stored).unwrap(), catalog());
    }
}

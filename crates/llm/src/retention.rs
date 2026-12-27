//! Zero data retention: what each provider can promise, and what a call has to demand for it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::client::HttpClient;
use crate::error::LlmError;
use crate::gateway::{Connection, GatewayKind};
use crate::listing::Endpoint;

/// Who decides whether a provider keeps what it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionControl {
    /// Every single call can demand that nothing is kept.
    PerCall,
    /// Only a setting of the account or a contract, which nobody can see from here.
    ByAccount,
    /// Nothing is kept anyway, as its documentation says.
    ByDefault,
    /// It does not offer that nothing is kept.
    Unavailable,
}

/// What the documentation of a provider says about zero data retention.
#[derive(Debug)]
pub struct ZeroRetention {
    pub control: RetentionControl,
    /// How to get it, or what it leaves out, in one line.
    pub note: &'static str,
    /// Where the provider says so. Missing for an own server.
    pub source: Option<&'static str>,
    /// The header of its answers that tells whether the account has it.
    pub(crate) header: Option<&'static str>,
}

/// What a call demands about the data that it sends.
#[derive(Debug, Clone)]
pub enum Retention {
    /// The provider does what it usually does.
    Any,
    /// Nothing may be kept, and this is why that can be expected.
    Zero(Assurance),
}

/// Why a provider can be expected to keep nothing. It has to fit what the provider offers.
#[derive(Debug, Clone)]
pub enum Assurance {
    /// The call itself demands it.
    Asked(ZeroRoute),
    /// The operator says that the account has it.
    Confirmed,
    /// The provider documents it for everyone.
    Documented,
}

/// How one model can be called so that nothing is kept. Only [`ZeroRoutes`] hands them out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroRoute(Demand);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Demand {
    /// OpenRouter may only pass the call on to these. Its own switch alone also allows companies that
    /// keep prompts to look for abuse.
    Only {
        tags: Vec<String>,
        /// The field for the longest answer that these understand.
        limit_field: &'static str,
    },
    /// Vercel picks the companies itself.
    Flag,
}

/// The models of a provider that can be called so that nothing is kept.
#[derive(Debug, Clone, Default)]
pub struct ZeroRoutes(BTreeMap<String, ZeroRoute>);

impl ZeroRoutes {
    #[must_use]
    pub fn of(&self, model: &str) -> Option<&ZeroRoute> {
        self.0.get(model)
    }
}

impl GatewayKind {
    #[must_use]
    pub fn zero_retention(self) -> &'static ZeroRetention {
        &self.provider().zero_retention
    }
}

impl Retention {
    /// Whether the provider can keep this promise at all. Everything else must not be sent.
    pub(crate) fn fits(&self, kind: GatewayKind) -> bool {
        let Self::Zero(assurance) = self else {
            return true;
        };
        let demand = match (assurance, kind.zero_retention().control) {
            (Assurance::Asked(ZeroRoute(demand)), RetentionControl::PerCall) => demand,
            (Assurance::Confirmed, RetentionControl::ByAccount)
            | (Assurance::Documented, RetentionControl::ByDefault) => return true,
            _ => return false,
        };
        match demand {
            Demand::Only { tags, .. } => kind == GatewayKind::OpenRouter && !tags.is_empty(),
            Demand::Flag => kind == GatewayKind::Vercel,
        }
    }

    /// Whether the call itself has to name what it demands.
    pub(crate) fn is_asked(&self) -> bool {
        matches!(self, Self::Zero(Assurance::Asked(_)))
    }

    /// Adds what the call has to say.
    pub(crate) fn demand(&self, body: &mut Value) {
        let Self::Zero(Assurance::Asked(ZeroRoute(demand))) = self else {
            return;
        };
        match demand {
            Demand::Only { tags, limit_field } => {
                body["provider"]["zdr"] = json!(true);
                body["provider"]["only"] = json!(tags);
                if let Some(fields) = body.as_object_mut()
                    && let Some(limit) = fields.remove(MAX_TOKENS)
                {
                    fields.insert((*limit_field).to_owned(), limit);
                }
            }
            Demand::Flag => {
                body["providerOptions"]["gateway"]["zeroDataRetention"] = json!(true);
            }
        }
    }
}

impl HttpClient {
    /// Lists the models that can be called so that nothing is kept. This costs nothing.
    ///
    /// # Errors
    ///
    /// Fails when the provider gives no list that can be read, or has none.
    pub async fn zero_routes(&self, connection: &Connection) -> Result<ZeroRoutes, LlmError> {
        let (path, read): (_, fn(&[Value]) -> ZeroRoutes) = match connection.kind {
            GatewayKind::OpenRouter => ("/endpoints/zdr", open_router_routes),
            GatewayKind::Vercel => ("/models", vercel_routes),
            _ => return Err(LlmError::NotAList),
        };
        let answer = self.ask(connection, Endpoint::Base(path), &[]).await?;
        let entries = answer["data"].as_array().ok_or(LlmError::NotAList)?;
        Ok(read(entries))
    }

    /// Whether the provider itself says that this account does not have it. Most say nothing.
    ///
    /// # Errors
    ///
    /// Fails when the provider does not answer.
    pub async fn denies_zero_retention(&self, connection: &Connection) -> Result<bool, LlmError> {
        let provider = connection.kind.provider();
        let Some((header, endpoint)) = provider.zero_retention.header.zip(provider.key_check)
        else {
            return Ok(false);
        };
        let (headers, _) = self.fetch(connection, endpoint, &[]).await?;
        Ok(says_no(&headers, header))
    }
}

pub(crate) fn says_no(headers: &reqwest::header::HeaderMap, name: &str) -> bool {
    let value = headers.get(name).and_then(|value| value.to_str().ok());
    value.is_some_and(|value| value.trim().eq_ignore_ascii_case("false"))
}

const MAX_TOKENS: &str = "max_tokens";
/// The fields that can limit an answer, the usual one first.
const LIMIT_FIELDS: [&str; 2] = [MAX_TOKENS, "max_completion_tokens"];
/// What every call uses.
const NEEDED: [&str; 2] = ["response_format", "structured_outputs"];

/// Reads the list of endpoints with zero retention. Those that may keep prompts to look for abuse are
/// in it as well, and are left out here, like all that do not say.
fn open_router_routes(endpoints: &[Value]) -> ZeroRoutes {
    let is_strict = |endpoint: &Value| endpoint["safety_retention"].as_bool() == Some(false);
    let mut tags: BTreeMap<&str, BTreeSet<(&str, &str)>> = BTreeMap::new();
    let mut others: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for endpoint in endpoints {
        let (Some(model), Some(tag)) = (endpoint["model_id"].as_str(), endpoint["tag"].as_str())
        else {
            continue;
        };
        if !is_strict(endpoint) {
            others.entry(model).or_default().push(tag);
            continue;
        }
        let supported = endpoint["supported_parameters"].as_array();
        let supports = |name: &str| {
            supported.is_some_and(|names| names.iter().any(|known| known.as_str() == Some(name)))
        };
        // Faster or slower service has another price.
        let is_usual = endpoint["service_tier"].is_null();
        if is_usual && NEEDED.into_iter().all(supports) {
            let fields = LIMIT_FIELDS.into_iter().filter(|field| supports(field));
            let model = tags.entry(model).or_default();
            model.extend(fields.map(|field| (tag, field)));
        }
    }
    let routes = tags.into_iter().filter_map(|(model, tags)| {
        let others = others.get(model).map(Vec::as_slice).unwrap_or_default();
        // A short name stands for all that begin with it.
        let covers = |tag: &str| {
            let mut others = others.iter().filter_map(|other| other.strip_prefix(tag));
            others.any(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let demand = LIMIT_FIELDS.into_iter().find_map(|limit_field| {
            let known = tags.iter().filter(|(_, field)| *field == limit_field);
            let safe = known.map(|(tag, _)| *tag).filter(|tag| !covers(tag));
            let tags: Vec<String> = safe.map(str::to_owned).collect();
            (!tags.is_empty()).then_some(Demand::Only { tags, limit_field })
        });
        Some((model.to_owned(), ZeroRoute(demand?)))
    });
    ZeroRoutes(routes.collect())
}

fn vercel_routes(models: &[Value]) -> ZeroRoutes {
    let has_some = |model: &&Value| matches!(model["zdr"].as_str(), Some("all" | "some"));
    let models = models.iter().filter(has_some);
    let ids = models.filter_map(|model| model["id"].as_str());
    ZeroRoutes(
        ids.map(|id| (id.to_owned(), ZeroRoute(Demand::Flag)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(tag: &str, safety: Option<bool>, limit: &str) -> Value {
        json!({
            "model_id": "vendor/model", "tag": tag, "safety_retention": safety, "service_tier": null,
            "supported_parameters": ["response_format", "structured_outputs", limit],
        })
    }

    fn only(endpoints: &[Value]) -> Option<(Vec<String>, &'static str)> {
        let routes = open_router_routes(endpoints);
        match &routes.of("vendor/model")?.0 {
            Demand::Only { tags, limit_field } => Some((tags.clone(), *limit_field)),
            Demand::Flag => None,
        }
    }

    #[test]
    fn only_companies_that_keep_nothing_at_all_are_a_route() {
        let endpoints = [
            endpoint("openai", Some(true), "max_tokens"),
            endpoint("silent", None, "max_tokens"),
            endpoint("azure", Some(false), "max_completion_tokens"),
        ];
        let azure = vec!["azure".to_owned()];
        assert_eq!(only(&endpoints), Some((azure, "max_completion_tokens")));
        assert_eq!(only(&endpoints[..2]), None);
    }

    #[test]
    fn a_name_that_also_stands_for_a_company_that_keeps_prompts_is_no_route() {
        let endpoints = [
            endpoint("maker", Some(false), "max_tokens"),
            endpoint("maker/fast", Some(true), "max_tokens"),
            endpoint("makers", Some(false), "max_tokens"),
        ];
        let expected = vec!["makers".to_owned()];
        assert_eq!(only(&endpoints), Some((expected, "max_tokens")));
    }

    #[test]
    fn a_route_can_do_what_every_call_needs_at_the_usual_price() {
        let mut no_schema = endpoint("plain", Some(false), "max_tokens");
        no_schema["supported_parameters"] = json!(["max_tokens"]);
        let mut fast = endpoint("quick", Some(false), "max_tokens");
        fast["service_tier"] = json!("priority");
        assert_eq!(only(&[no_schema, fast]), None);
        // Those with the usual field are not mixed with those that only know the other one.
        let mixed = [
            endpoint("azure", Some(false), "max_completion_tokens"),
            endpoint("together", Some(false), "max_tokens"),
        ];
        assert_eq!(
            only(&mixed),
            Some((vec!["together".to_owned()], "max_tokens"))
        );
    }

    #[test]
    fn an_assurance_counts_only_where_the_provider_offers_that_kind() {
        let routes = open_router_routes(&[endpoint("azure", Some(false), "max_tokens")]);
        let asked = routes.of("vendor/model").unwrap().clone();
        for kind in GatewayKind::ALL {
            let control = kind.zero_retention().control;
            let fits = |assurance| Retention::Zero(assurance).fits(kind);
            assert!(Retention::Any.fits(kind));
            assert_eq!(
                fits(Assurance::Confirmed),
                control == RetentionControl::ByAccount
            );
            assert_eq!(
                fits(Assurance::Documented),
                control == RetentionControl::ByDefault
            );
            assert_eq!(
                fits(Assurance::Asked(asked.clone())),
                kind == GatewayKind::OpenRouter
            );
            assert_eq!(
                fits(Assurance::Asked(ZeroRoute(Demand::Flag))),
                kind == GatewayKind::Vercel
            );
        }
    }
}

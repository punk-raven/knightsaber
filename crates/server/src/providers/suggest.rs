//! Picks the models that a new server starts with from what its provider offers.

use knightsaber_llm::{
    Catalog, Connection, GatewayConfig, GatewayKind, HttpClient, LlmError, Retention,
};

use super::Model;
use crate::settings::ModelChoice;

/// Models that are known to do well, best first. Platforms put the maker in front of the name.
const FINDERS: [&str; 2] = ["gpt-6.2-sol", "claude-sonnet-5-6"];
const HELPERS: [&str; 2] = ["gpt-6-luna", "claude-haiku-5-5"];
/// For an unknown model, the price of a million output tokens says best how strong it is. Beyond
/// this one, a review costs more than most people expect.
pub(crate) const MOST_USD: f64 = 20.0;
/// A helper that costs less than this part of the finder is usually too weak to judge it.
const HELPER_SHARE: f64 = 0.1;

/// The models for a provider, by their names there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Suggestion {
    /// Looks for bugs.
    pub finder: String,
    /// Checks what was found, and writes the summary.
    pub helper: String,
}

/// Returns nothing when the provider has no model with a known price. An own server needs none,
/// because its models are counted as free.
pub(crate) fn suggest(kind: GatewayKind, models: &[Model]) -> Option<Suggestion> {
    let is_own = kind.is_own_server();
    let mut usable: Vec<(&Model, f64)> = models
        .iter()
        .filter(|model| model.is_listed && !model.is_refused)
        .filter(|model| ModelChoice::new(kind, &model.id).is_ok())
        .filter_map(|model| {
            let usd = model.price().map(|price| price.rates.output);
            Some((model, usd.or(is_own.then_some(0.0))?))
        })
        .collect();
    usable.sort_by(|one, other| {
        let by_price = one.1.total_cmp(&other.1);
        by_price.then_with(|| other.0.id.cmp(&one.0.id))
    });
    let known = |names: [&str; 2]| {
        names.into_iter().find_map(|name| {
            let mut models = usable.iter().map(|(model, _)| model.id.as_str());
            models.find(|id| id.rsplit('/').next() == Some(name))
        })
    };
    let strongest = usable.iter().rev().find(|(_, usd)| *usd <= MOST_USD);
    let (finder, finder_usd) = match known(FINDERS) {
        Some(id) => usable.iter().find(|(model, _)| model.id == id)?,
        None => strongest.or(usable.first())?,
    };
    let helper = known(HELPERS).or_else(|| {
        let mut cheapest = usable.iter();
        let helper = cheapest.find(|(_, usd)| *usd >= finder_usd * HELPER_SHARE)?;
        Some(helper.0.id.as_str())
    });
    Some(Suggestion {
        finder: finder.id.clone(),
        helper: helper.unwrap_or(&finder.id).to_owned(),
    })
}

/// What [`pick_models`] has picked.
#[derive(Debug, Clone)]
pub struct PickedModels {
    pub finder: GatewayConfig,
    /// Checks what was found, and writes the summary.
    pub helper: GatewayConfig,
}

/// Picks from what a provider offers right now, without keeping the list. Returns nothing when none
/// of its models has a known price.
///
/// # Errors
///
/// Fails when the provider does not take the key or gives no list. Without the prices from
/// `catalog_url` it goes on with those that the provider tells.
pub async fn pick_models(
    http: &HttpClient,
    connection: &Connection,
    catalog_url: Option<&str>,
) -> Result<Option<PickedModels>, LlmError> {
    let kind = connection.kind;
    let listed = http.list_models(connection).await?;
    let catalog = match catalog_url {
        Some(url) => http.fetch_catalog(url).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the prices");
            Catalog::default()
        }),
        None => Catalog::default(),
    };
    let models = catalog.complete(kind, listed);
    let models: Vec<Model> = models.into_iter().map(Model::from).collect();
    let gateway = |id: &str| {
        let model = models.iter().find(|model| model.id == id)?;
        Some(model.gateway(connection.clone(), Retention::Any))
    };
    Ok(suggest(kind, &models).and_then(|picked| {
        Some(PickedModels {
            finder: gateway(&picked.finder)?,
            helper: gateway(&picked.helper)?,
        })
    }))
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::{OwnServer, Price};
    use sqlx::types::Json;

    use super::*;

    fn model(id: &str, usd: Option<f64>) -> Model {
        Model {
            listed_price: usd.map(|usd| Json(Price::flat(usd / 5.0, usd))),
            ..Model::named(id)
        }
    }

    fn picked(kind: GatewayKind, models: &[(&str, Option<f64>)]) -> Option<(String, String)> {
        let models: Vec<_> = models.iter().map(|(id, usd)| model(id, *usd)).collect();
        suggest(kind, &models).map(|picked| (picked.finder, picked.helper))
    }

    #[test]
    fn known_models_come_first() {
        let models = [
            ("acme/huge", Some(18.0)),
            ("openai/gpt-6.2-sol", Some(10.0)),
            ("openai/gpt-6-luna", Some(0.4)),
            // Only allowed at its maker.
            ("anthropic/claude-sonnet-5-6", Some(15.0)),
        ];
        assert_eq!(
            picked(GatewayKind::OpenRouter, &models),
            Some(("openai/gpt-6.2-sol".into(), "openai/gpt-6-luna".into()))
        );
        let claude = [
            ("claude-haiku-5-5", Some(5.0)),
            ("claude-opus-5-6", Some(25.0)),
            ("claude-sonnet-5-6", Some(15.0)),
        ];
        assert_eq!(
            picked(GatewayKind::Anthropic, &claude),
            Some(("claude-sonnet-5-6".into(), "claude-haiku-5-5".into()))
        );
    }

    #[test]
    fn other_models_are_picked_by_their_price() {
        let models = [
            ("tiny", Some(0.05)),
            ("small", Some(0.6)),
            ("large", Some(3.0)),
            ("luxury", Some(90.0)),
            ("unknown", None),
        ];
        assert_eq!(
            picked(GatewayKind::Groq, &models),
            Some(("large".into(), "small".into()))
        );
        assert_eq!(
            picked(GatewayKind::Groq, &[("one", Some(90.0))]),
            Some(("one".into(), "one".into()))
        );
        assert_eq!(picked(GatewayKind::Groq, &[("unknown", None)]), None);
        assert_eq!(
            picked(GatewayKind::OwnServer(OwnServer::FIRST), &[("coder", None)]),
            Some(("coder".into(), "coder".into()))
        );
    }
}

//! Finds the models for a review in the environment.

use std::env;

use anyhow::{Context, Result, bail};
use knightsaber::models::ModelChoice;
use knightsaber_llm::{CATALOG_URL, GatewayConfig, GatewayKind, HttpClient, Price, Retention};
use knightsaber_server::{EnvKeys, PickedModels, ReviewModels, pick_models};

const STEPS: [&str; 3] = ["FINDER_MODEL", "VERIFIER_MODEL", "SUMMARIZER_MODEL"];

/// Uses the models that are named. When none is, the only provider with a key decides.
pub(crate) async fn find(http: &HttpClient) -> Result<ReviewModels> {
    // A workflow sets a variable to nothing when its secret does not exist.
    let read = |name: &str| env::var(name).ok().filter(|value| !value.trim().is_empty());
    let keys = EnvKeys::read(read)?;
    let mut kinds = keys.kinds();
    let Some(first) = kinds.next() else {
        bail!(
            "there is no key of a model provider. Save one as a secret of the repository and pass \
             it on in the workflow, under env, with a name such as OPENROUTER_API_KEY"
        );
    };
    match STEPS.map(read) {
        [Some(finder), Some(verifier), Some(summarizer)] => {
            let [finder, verifier, summarizer] = [
                (STEPS[0], finder),
                (STEPS[1], verifier),
                (STEPS[2], summarizer),
            ]
            .map(|(name, choices)| gateways(&keys, &choices).context(name));
            Ok(ReviewModels {
                finder: finder?,
                verifier: verifier?,
                summarizer: summarizer?,
            })
        }
        [None, None, None] => {
            let others: Vec<&str> = kinds.map(GatewayKind::name).collect();
            if !others.is_empty() {
                bail!(
                    "there are keys for {} and {}. Pass on the key of one provider, or name the \
                     models in {}",
                    first.name(),
                    others.join(" and "),
                    STEPS.join(", ")
                );
            }
            pick(http, &keys, first).await
        }
        _ => bail!("set all of {}, or none of them", STEPS.join(", ")),
    }
}

/// Reads `provider:model`, with a comma before each backup.
fn gateways(keys: &EnvKeys, choices: &str) -> Result<Vec<GatewayConfig>> {
    let choices = choices.split(',').map(|choice| {
        let ModelChoice { provider, model } = choice.parse()?;
        let connection = keys.connection(provider).with_context(|| {
            let missing = match provider {
                GatewayKind::OwnServer => "OWN_SERVER_URL",
                _ => provider.key_variable(),
            };
            format!("set {missing}")
        })?;
        Ok(GatewayConfig {
            connection,
            price: Price::of(&model),
            model,
            max_output_tokens: None,
            context: None,
            retention: Retention::Any,
        })
    });
    choices.collect()
}

async fn pick(http: &HttpClient, keys: &EnvKeys, kind: GatewayKind) -> Result<ReviewModels> {
    let connection = keys
        .connection(kind)
        .context("the provider has no connection")?;
    let catalog = env::var("PRICE_CATALOG_URL").unwrap_or_else(|_| CATALOG_URL.to_owned());
    let catalog = Some(catalog.trim()).filter(|url| !url.is_empty());
    let picked = pick_models(http, &connection, catalog)
        .await
        .with_context(|| format!("could not list the models of {kind}"))?;
    let PickedModels { finder, helper } = picked.with_context(|| {
        format!(
            "{kind} offers no model with a known price. Name the models in {}",
            STEPS.join(", ")
        )
    })?;
    println!(
        "Using {} to find problems and {} for the rest, both at {kind}.",
        finder.model, helper.model
    );
    Ok(ReviewModels {
        finder: vec![finder],
        verifier: vec![helper.clone()],
        summarizer: vec![helper],
    })
}

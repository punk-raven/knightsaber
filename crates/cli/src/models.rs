//! The model for each review step, for command line tools, which do not read the admin panel.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use knightsaber_engine::Crew;
use knightsaber_llm::{
    Budget, EnvKeys, GatewayConfig, GatewayKind, HttpClient, ModelClient, Price, Retention,
};

/// A model at one provider, written as `provider:model`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: GatewayKind,
    pub model: String,
}

impl fmt::Display for ModelChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", prefix(self.provider), self.model)
    }
}

impl FromStr for ModelChoice {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let (name, model) = text
            .trim()
            .split_once(':')
            .context("expected provider:model")?;
        ensure!(!model.is_empty(), "the model is missing");
        // The panel and the database write the names with underscores.
        let name = name.replace('_', "");
        let Some(provider) = GatewayKind::ALL
            .into_iter()
            .find(|kind| prefix(*kind) == name)
        else {
            bail!(
                "the provider must be one of {}",
                GatewayKind::ALL.map(prefix).join(", ")
            );
        };
        if let Some(owner) = GatewayKind::owner_of(model) {
            ensure!(
                owner == provider,
                "{model} is only allowed with the provider {}",
                prefix(owner)
            );
        }
        Ok(Self {
            provider,
            model: model.to_owned(),
        })
    }
}

/// The name of the provider without the underscores, for example `openrouter`.
fn prefix(kind: GatewayKind) -> String {
    kind.id().replace('_', "")
}

/// Each step takes `provider:model`, optionally followed by a comma and a backup.
#[derive(Debug, Clone, Args)]
pub struct ModelArgs {
    /// Finds possible problems.
    #[arg(long, env = "FINDER_MODEL", value_delimiter = ',')]
    pub finder: Vec<ModelChoice>,
    /// Tries to refute them. Use a model from another company than the finder.
    #[arg(long, env = "VERIFIER_MODEL", value_delimiter = ',')]
    pub verifier: Vec<ModelChoice>,
    /// Writes the summary. A small model is enough.
    #[arg(long, env = "SUMMARIZER_MODEL", value_delimiter = ',')]
    pub summarizer: Vec<ModelChoice>,
}

/// The verifier alone, which also reads the rules of a repository.
#[derive(Debug, Clone, Args)]
pub struct VerifierArgs {
    /// Reads the rules, as `provider:model`, optionally followed by a comma and a backup.
    #[arg(long, env = "VERIFIER_MODEL", value_delimiter = ',')]
    pub verifier: Vec<ModelChoice>,
}

impl VerifierArgs {
    pub fn connect(&self) -> Result<ModelClient> {
        client(&HttpClient::new()?, &keys()?, "verifier", &self.verifier)
    }
}

impl ModelArgs {
    /// Reads the keys of the chosen providers from the environment.
    pub fn connect(&self) -> Result<Crew> {
        self.crew(|model| model)
    }

    /// The same models for work that together may spend only this much.
    pub fn connect_within(&self, budget: &Arc<impl Budget + 'static>) -> Result<Crew> {
        self.crew(|model| model.with_budget(Arc::clone(budget) as Arc<dyn Budget>))
    }

    fn crew(&self, prepare: impl Fn(ModelClient) -> ModelClient) -> Result<Crew> {
        let (http, keys) = (HttpClient::new()?, keys()?);
        Ok(Crew::new(
            prepare(client(&http, &keys, "finder", &self.finder)?),
            prepare(client(&http, &keys, "verifier", &self.verifier)?),
            prepare(client(&http, &keys, "summarizer", &self.summarizer)?),
        ))
    }

    /// Only the finder and the verifier, for checking earlier findings again.
    pub fn connect_without_summary(&self) -> Result<Crew> {
        let (http, keys) = (HttpClient::new()?, keys()?);
        let verifier = client(&http, &keys, "verifier", &self.verifier)?;
        Ok(Crew::new(
            client(&http, &keys, "finder", &self.finder)?,
            verifier.clone(),
            verifier,
        ))
    }
}

fn keys() -> Result<EnvKeys> {
    Ok(EnvKeys::read(|name| std::env::var(name).ok())?)
}

fn client(
    http: &HttpClient,
    keys: &EnvKeys,
    step: &str,
    choices: &[ModelChoice],
) -> Result<ModelClient> {
    let gateways = gateways(choices, keys).with_context(|| format!("the {step} model"))?;
    Ok(ModelClient::new(http.clone(), gateways))
}

/// How the chosen models are called, with the keys and addresses from the environment.
pub fn gateways(choices: &[ModelChoice], keys: &EnvKeys) -> Result<Vec<GatewayConfig>> {
    ensure!(!choices.is_empty(), "is not set");
    let gateways = choices.iter().map(|ModelChoice { provider, model }| {
        let connection = keys.connection(*provider).with_context(|| {
            let missing = match provider {
                GatewayKind::OwnServer(_) => "OWN_SERVER_URL",
                _ => provider.key_variable(),
            };
            format!("set {missing}")
        })?;
        Ok(GatewayConfig {
            connection,
            model: model.clone(),
            price: Price::of(model),
            max_output_tokens: None,
            context: None,
            retention: Retention::Any,
        })
    });
    gateways.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_and_gemini_are_only_asked_directly() {
        for text in ["meshapi:anthropic/claude-x", "openrouter:google/gemini-x"] {
            assert!(text.parse::<ModelChoice>().is_err(), "{text}");
        }
        for text in [
            "anthropic:claude-x",
            "gemini:gemini-x",
            "meshapi:openai/gpt-x",
        ] {
            assert!(text.parse::<ModelChoice>().is_ok(), "{text}");
        }
    }

    #[test]
    fn every_provider_can_be_written_and_read_back() {
        for kind in GatewayKind::ALL {
            let text = format!("{}:vendor/model:free", prefix(kind));
            let choice: ModelChoice = text.parse().unwrap();
            assert_eq!(choice.provider, kind);
            assert_eq!(choice.model, "vendor/model:free");
            assert_eq!(choice.to_string(), text);
        }
        assert!("claude".parse::<ModelChoice>().is_err());
        assert!("anthropic:".parse::<ModelChoice>().is_err());
        assert!("other:model".parse::<ModelChoice>().is_err());
    }

    #[test]
    fn a_backup_can_use_another_provider_and_missing_keys_are_named() {
        let choices = [
            "anthropic:claude".parse(),
            "openrouter:vendor/model".parse(),
        ]
        .map(Result::<ModelChoice>::unwrap);
        let keys = EnvKeys::default()
            .with(GatewayKind::Anthropic, "key", None)
            .with(GatewayKind::OpenRouter, "key", None);
        let both = gateways(&choices, &keys).unwrap();
        let kinds: Vec<_> = both.iter().map(|gateway| gateway.connection.kind).collect();
        assert_eq!(kinds, [GatewayKind::Anthropic, GatewayKind::OpenRouter]);

        let one = EnvKeys::default().with(GatewayKind::Anthropic, "key", None);
        let error = gateways(&choices, &one).unwrap_err().to_string();
        assert_eq!(error, "set OPENROUTER_API_KEY");
        assert!(gateways(&[], &one).is_err());
    }

    #[test]
    fn an_own_server_needs_an_address_and_no_key() {
        let choices = ["ownserver:qwen".parse().unwrap()];
        assert_eq!(choices[0], "own_server:qwen".parse().unwrap());
        let url =
            |name: &str| (name == "OWN_SERVER_URL").then(|| "http://localhost:8000/v1".into());
        let keys = EnvKeys::read(url).unwrap();
        let gateway = gateways(&choices, &keys).unwrap().remove(0).connection;
        assert_eq!(gateway.base_url, "http://localhost:8000/v1");
        assert!(gateway.api_key.is_none());
        let error = gateways(&choices, &EnvKeys::default()).unwrap_err();
        assert_eq!(error.to_string(), "set OWN_SERVER_URL");
    }
}

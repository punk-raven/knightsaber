//! The model for each review step, for command line tools, which do not read the admin panel.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use knightsaber_engine::Crew;
use knightsaber_llm::{
    Budget, Connection, GatewayConfig, GatewayKind, HttpClient, ModelClient, Price, Retention,
    own_address,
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
        let Some(provider) = GatewayKind::ALL
            .into_iter()
            .find(|kind| prefix(*kind) == name)
        else {
            bail!(
                "the provider must be one of {}",
                GatewayKind::ALL.map(prefix).join(", ")
            );
        };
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
        client(&HttpClient::new()?, "verifier", &self.verifier)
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
        let http = HttpClient::new()?;
        Ok(Crew::new(
            prepare(client(&http, "finder", &self.finder)?),
            prepare(client(&http, "verifier", &self.verifier)?),
            prepare(client(&http, "summarizer", &self.summarizer)?),
        ))
    }

    /// Only the finder and the verifier, for checking earlier findings again.
    pub fn connect_without_summary(&self) -> Result<Crew> {
        let http = HttpClient::new()?;
        let verifier = client(&http, "verifier", &self.verifier)?;
        Ok(Crew::new(
            client(&http, "finder", &self.finder)?,
            verifier.clone(),
            verifier,
        ))
    }
}

fn client(http: &HttpClient, step: &str, choices: &[ModelChoice]) -> Result<ModelClient> {
    let gateways = gateways(choices, |name| std::env::var(name).ok())
        .with_context(|| format!("the {step} model"))?;
    Ok(ModelClient::new(http.clone(), gateways))
}

fn gateways(
    choices: &[ModelChoice],
    read: impl Fn(&str) -> Option<String>,
) -> Result<Vec<GatewayConfig>> {
    ensure!(!choices.is_empty(), "is not set");
    choices
        .iter()
        .map(|choice| {
            let read = |name: &str| read(name).filter(|value| !value.trim().is_empty());
            let name = choice.provider.key_variable();
            let api_key = read(name);
            let base_url = if choice.provider == GatewayKind::OwnServer {
                let address = read("OWN_SERVER_URL").context("set OWN_SERVER_URL")?;
                own_address(&address).context("OWN_SERVER_URL")?
            } else {
                ensure!(api_key.is_some(), "set {name}");
                choice.provider.default_base_url().to_owned()
            };
            Ok(GatewayConfig {
                connection: Connection {
                    kind: choice.provider,
                    base_url,
                    api_key: api_key.map(Into::into),
                },
                model: choice.model.clone(),
                price: Price::of(&choice.model),
                max_output_tokens: None,
                context: None,
                retention: Retention::Any,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let both = gateways(&choices, |_| Some("key".into())).unwrap();
        let kinds: Vec<_> = both.iter().map(|gateway| gateway.connection.kind).collect();
        assert_eq!(kinds, [GatewayKind::Anthropic, GatewayKind::OpenRouter]);

        let one = |name: &str| (name == "ANTHROPIC_API_KEY").then(|| "key".to_owned());
        let error = gateways(&choices, one).unwrap_err().to_string();
        assert_eq!(error, "set OPENROUTER_API_KEY");
        assert!(gateways(&[], one).is_err());
    }

    #[test]
    fn an_own_server_needs_an_address_and_no_key() {
        let choices = ["ownserver:qwen".parse().unwrap()];
        let read =
            |name: &str| (name == "OWN_SERVER_URL").then(|| "http://localhost:8000/v1".into());
        let gateway = gateways(&choices, read).unwrap().remove(0).connection;
        assert_eq!(gateway.base_url, "http://localhost:8000/v1");
        assert!(gateway.api_key.is_none());
        let error = gateways(&choices, |_| None).unwrap_err().to_string();
        assert_eq!(error, "set OWN_SERVER_URL");
    }
}

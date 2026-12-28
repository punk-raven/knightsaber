use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::price::Price;
use crate::provider::Provider;
use crate::retention::Retention;

/// Everyone whose API can be called. What differs between them is in the provider table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayKind {
    OpenAi,
    Anthropic,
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
    Cerebras,
    OwnServer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayGroup {
    /// Makes the models that it serves.
    Maker,
    /// Serves the models of many makers, or is a server of the operator.
    Platform,
}

impl GatewayKind {
    /// Every gateway, in the order people see them and tools try them.
    pub const ALL: [Self; 15] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::Gemini,
        Self::Mistral,
        Self::Xai,
        Self::DeepSeek,
        Self::OpenRouter,
        Self::MeshApi,
        Self::Groq,
        Self::Vercel,
        Self::Together,
        Self::Fireworks,
        Self::DeepInfra,
        Self::Cerebras,
        Self::OwnServer,
    ];

    /// The name for people.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.provider().name
    }

    /// The name in addresses, stored data and on the command line. It never changes.
    #[must_use]
    pub fn id(self) -> &'static str {
        self.provider().id
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// Two letters that stand for it beside its name.
    #[must_use]
    pub fn initials(self) -> &'static str {
        self.provider().initials
    }

    #[must_use]
    pub fn group(self) -> GatewayGroup {
        self.provider().group
    }

    /// What someone should know before sending code there.
    #[must_use]
    pub fn warning(self) -> Option<&'static str> {
        self.provider().warning
    }

    /// The environment variable that can hold its key.
    #[must_use]
    pub fn key_variable(self) -> &'static str {
        self.provider().key_variable
    }

    /// Empty for an own server, which has no address of its own.
    #[must_use]
    pub fn default_base_url(self) -> &'static str {
        self.provider().base_url
    }

    /// The maker that alone may serve this model. Claude and Gemini are only asked directly.
    #[must_use]
    pub fn owner_of(model: &str) -> Option<Self> {
        let model = model.to_lowercase();
        [("claude", Self::Anthropic), ("gemini", Self::Gemini)]
            .into_iter()
            .find_map(|(family, owner)| model.contains(family).then_some(owner))
    }

    /// Whether it can turn texts into vectors.
    #[must_use]
    pub fn has_embeddings(self) -> bool {
        self.provider().has_embeddings
    }

    pub(crate) fn provider(self) -> &'static Provider {
        Provider::of(self)
    }
}

impl std::fmt::Display for GatewayKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.name())
    }
}

/// How to reach a gateway.
#[derive(Debug, Clone)]
pub struct Connection {
    pub kind: GatewayKind,
    pub base_url: String,
    /// Only an own server works without one.
    pub api_key: Option<SecretString>,
}

/// One model at one gateway.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub connection: Connection,
    pub model: String,
    /// Counts when the gateway does not report what a call costs. Without it, the cautious price
    /// counts.
    pub price: Option<Price>,
    /// The most that the model can write, where it is known.
    pub max_output_tokens: Option<u32>,
    /// How many tokens it reads and writes at most, together, where it is known.
    pub context: Option<u32>,
    /// What is not promised here is never sent.
    pub retention: Retention,
}

use std::borrow::Cow;
use std::num::NonZeroU32;
use std::sync::Arc;

use reqwest::RequestBuilder;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::key_header::KeyHeader;

use crate::price::Price;
use crate::provider::{OWN_SERVER_ID, Provider};
use crate::retention::Retention;

/// Everyone whose API can be called. What differs between them is in the provider table.
/// Stored and written as its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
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
    /// A server of the operator, of which there can be any number.
    OwnServer(OwnServer),
}

/// Tells the servers of the operator apart. A number is never used for another server, so that what
/// was called long ago keeps its place in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnServer(NonZeroU32);

impl OwnServer {
    /// The one that the environment names. Its id has no number, because there was only one before.
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    /// Numbers begin with 1.
    #[must_use]
    pub fn new(number: u32) -> Option<Self> {
        NonZeroU32::new(number).map(Self)
    }

    #[must_use]
    pub fn number(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("there is no such provider")]
pub struct UnknownGateway;

impl TryFrom<String> for GatewayKind {
    type Error = UnknownGateway;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        Self::from_id(&id).ok_or(UnknownGateway)
    }
}

impl From<GatewayKind> for String {
    fn from(kind: GatewayKind) -> Self {
        kind.id().into_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayGroup {
    /// Makes the models that it serves.
    Maker,
    /// Serves the models of many makers, or is a server of the operator.
    Platform,
}

impl GatewayKind {
    /// Every gateway, in the order people see them and tools try them. Of the own servers it has only
    /// the first one.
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
        Self::OwnServer(OwnServer::FIRST),
    ];

    /// The name for people. What the operator calls an own server is in [`Connection::name`].
    #[must_use]
    pub fn name(self) -> Cow<'static, str> {
        self.numbered(self.provider().name, ' ')
    }

    /// Only the first own server goes without its number.
    fn numbered(self, text: &'static str, sign: char) -> Cow<'static, str> {
        match self {
            Self::OwnServer(server) if server != OwnServer::FIRST => {
                format!("{text}{sign}{}", server.number()).into()
            }
            _ => text.into(),
        }
    }

    /// The name in addresses, stored data and on the command line. It never changes.
    #[must_use]
    pub fn id(self) -> Cow<'static, str> {
        self.numbered(self.provider().id, '_')
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        let known = Self::ALL.into_iter().find(|kind| kind.id() == id);
        known.or_else(|| {
            let number = id.strip_prefix(OWN_SERVER_ID)?.strip_prefix('_')?;
            let kind = Self::OwnServer(OwnServer::new(number.parse().ok()?)?);
            // Each has only one id, so `own_server_1` and `own_server_02` are none.
            (kind.id() == id).then_some(kind)
        })
    }

    /// Whether it is a server of the operator.
    #[must_use]
    pub fn is_own_server(self) -> bool {
        matches!(self, Self::OwnServer(_))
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
        formatter.write_str(&self.name())
    }
}

/// A gateway with the name that people know it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedGateway {
    pub kind: GatewayKind,
    /// What the operator calls an own server. All others have only one name.
    pub own_name: Option<Arc<str>>,
}

impl From<GatewayKind> for NamedGateway {
    fn from(kind: GatewayKind) -> Self {
        Self {
            kind,
            own_name: None,
        }
    }
}

impl std::fmt::Display for NamedGateway {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.own_name {
            Some(name) => formatter.write_str(name),
            None => self.kind.fmt(formatter),
        }
    }
}

/// How to reach a gateway.
#[derive(Debug, Clone)]
pub struct Connection {
    pub kind: GatewayKind,
    /// What the operator calls an own server.
    pub name: Option<Arc<str>>,
    pub base_url: String,
    /// Only an own server works without one.
    pub api_key: Option<SecretString>,
    /// Carries the key in place of the usual header. Only an own server has one.
    pub key_header: Option<KeyHeader>,
}

impl Connection {
    #[must_use]
    pub fn new(kind: GatewayKind, base_url: String, api_key: Option<SecretString>) -> Self {
        Self {
            kind,
            name: None,
            base_url,
            api_key,
            key_header: None,
        }
    }

    #[must_use]
    pub fn gateway(&self) -> NamedGateway {
        NamedGateway {
            kind: self.kind,
            own_name: self.name.clone(),
        }
    }

    /// Adds the key and the headers that every request needs.
    pub(crate) fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        let provider = self.kind.provider();
        let header = self.key_header.as_ref().map(KeyHeader::as_str);
        let header = header.or(provider.key_header);
        provider.authorize(request, self.api_key.as_ref(), header)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_own_server_has_one_id_and_the_first_one_keeps_the_old_one() {
        let own = |number| GatewayKind::OwnServer(OwnServer::new(number).unwrap());
        for (number, id, name) in [
            (1, "own_server", "Your own server"),
            (2, "own_server_2", "Your own server 2"),
            (
                4_000_000_000,
                "own_server_4000000000",
                "Your own server 4000000000",
            ),
        ] {
            assert_eq!(own(number).id(), id);
            assert_eq!(own(number).name(), name);
            assert_eq!(GatewayKind::from_id(id), Some(own(number)));
            let stored = serde_json::json!(own(number));
            assert_eq!(stored, id);
            assert_eq!(
                serde_json::from_value::<GatewayKind>(stored).unwrap(),
                own(number)
            );
        }
        for id in [
            "own_server_1",
            "own_server_0",
            "own_server_02",
            "own_server_",
            "own_server_+2",
            "groq_2",
        ] {
            assert_eq!(GatewayKind::from_id(id), None, "{id}");
        }
        assert_eq!(OwnServer::new(0), None);
    }
}

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use knightsaber_llm::{Connection, GatewayKind, own_address};
use secrecy::{ExposeSecret, SecretString};

/// The providers whose keys are in the environment.
#[derive(Debug, Clone, Default)]
pub struct EnvKeys {
    keys: BTreeMap<GatewayKind, SecretString>,
    /// Addresses other than the usual ones. An own server has no usual one.
    addresses: BTreeMap<GatewayKind, String>,
}

impl EnvKeys {
    /// Looks for the key of every provider, like `OPENROUTER_API_KEY`, and for a different address
    /// under a name like `OPENROUTER_URL`.
    ///
    /// # Errors
    ///
    /// Fails for an address that cannot be used.
    pub fn read(read: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let read = |name: &str| read(name).filter(|value| !value.trim().is_empty());
        let mut found = Self::default();
        for kind in GatewayKind::ALL {
            let name = kind.key_variable();
            if let Some(key) = read(name) {
                found.keys.insert(kind, key.trim().into());
            }
            let name = name.replace("_API_KEY", "_URL");
            if let Some(address) = read(&name) {
                let address = own_address(&address).context(name)?;
                found.addresses.insert(kind, address);
            }
        }
        Ok(found)
    }

    /// Adds a key, and optionally an address.
    #[must_use]
    pub fn with(mut self, kind: GatewayKind, key: &str, address: Option<&str>) -> Self {
        self.keys.insert(kind, key.into());
        if let Some(address) = address {
            self.addresses.insert(kind, address.to_owned());
        }
        self
    }

    /// The providers that can be called.
    pub fn kinds(&self) -> impl Iterator<Item = GatewayKind> {
        GatewayKind::ALL
            .into_iter()
            .filter(|kind| self.connection(*kind).is_some())
    }

    /// Returns `None` when the environment does not say enough to call this provider.
    #[must_use]
    pub fn connection(&self, kind: GatewayKind) -> Option<Connection> {
        let api_key = self.keys.get(&kind).cloned();
        let address = self.addresses.get(&kind);
        let is_known = match kind {
            GatewayKind::OwnServer => address.is_some(),
            _ => api_key.is_some(),
        };
        is_known.then(|| Connection {
            kind,
            base_url: self.base_url(kind),
            api_key,
        })
    }

    pub(super) fn base_url(&self, kind: GatewayKind) -> String {
        self.addresses
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| kind.default_base_url().to_owned())
    }
}

/// The last characters of a key, which tell it apart. A short key would give away too much.
pub(super) fn key_end(key: &SecretString) -> String {
    const SHOWN: usize = 4;
    let key = key.expose_secret();
    let count = key.chars().count();
    if count < 4 * SHOWN {
        return String::new();
    }
    key.chars().skip(count - SHOWN).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(values: &[(&str, &str)]) -> Result<EnvKeys> {
        EnvKeys::read(|name| {
            let mut values = values.iter();
            let value = values.find(|(known, _)| *known == name);
            value.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn blank_keys_are_missing_and_an_own_server_needs_an_address() {
        let found = read(&[
            ("GROQ_API_KEY", " key \n"),
            ("OPENAI_API_KEY", " "),
            ("OWN_SERVER_API_KEY", "key"),
            ("MESHAPI_URL", "http://localhost:1/"),
        ]);
        let found = found.unwrap();
        assert_eq!(found.kinds().collect::<Vec<_>>(), [GatewayKind::Groq]);
        let groq = found.connection(GatewayKind::Groq).unwrap();
        assert_eq!(groq.api_key.unwrap().expose_secret(), "key");
        assert_eq!(groq.base_url, GatewayKind::Groq.default_base_url());
        assert_eq!(found.base_url(GatewayKind::MeshApi), "http://localhost:1");

        let own = read(&[("OWN_SERVER_URL", "http://localhost:8000/v1")]).unwrap();
        let own = own.connection(GatewayKind::OwnServer).unwrap();
        assert!(own.api_key.is_none());
        assert!(read(&[("OWN_SERVER_URL", "http://169.254.169.254")]).is_err());
    }

    #[test]
    fn only_the_end_of_a_long_key_is_shown() {
        assert_eq!(key_end(&"sk-0123456789abcdef".into()), "cdef");
        assert_eq!(key_end(&"short-key".into()), "");
    }
}

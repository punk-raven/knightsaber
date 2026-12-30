//! Reads the keys and addresses of providers from the environment, for every program in the same way.

use std::collections::BTreeMap;

use secrecy::SecretString;
use thiserror::Error;

use crate::address::{AddressError, own_address};
use crate::gateway::{Connection, GatewayKind};
use crate::key_header::{KeyHeader, KeyHeaderError};

/// Names the header for the key of the own server.
const KEY_HEADER_VARIABLE: &str = "OWN_SERVER_KEY_HEADER";

/// A setting that cannot be used, by its name.
#[derive(Debug, Error)]
#[error("{name}")]
pub struct BadSetting {
    name: String,
    source: Problem,
}

#[derive(Debug, Error)]
enum Problem {
    #[error(transparent)]
    Address(#[from] AddressError),
    #[error(transparent)]
    KeyHeader(#[from] KeyHeaderError),
}

/// The providers whose keys are in the environment.
#[derive(Debug, Clone, Default)]
pub struct EnvKeys {
    keys: BTreeMap<GatewayKind, SecretString>,
    /// Addresses other than the usual ones. An own server has no usual one.
    addresses: BTreeMap<GatewayKind, String>,
    /// Only for the own server.
    key_header: Option<KeyHeader>,
}

impl EnvKeys {
    /// Looks for the key of every provider, like `OPENROUTER_API_KEY`, and for a different address
    /// under a name like `OPENROUTER_URL`.
    ///
    /// # Errors
    ///
    /// Fails for an address or a header that cannot be used.
    pub fn read(read: impl Fn(&str) -> Option<String>) -> Result<Self, BadSetting> {
        let read = |name: &str| read(name).filter(|value| !value.trim().is_empty());
        let mut found = Self::default();
        for kind in GatewayKind::ALL {
            let name = kind.key_variable();
            if let Some(key) = read(name) {
                found.keys.insert(kind, key.trim().into());
            }
            let name = name.replace("_API_KEY", "_URL");
            if let Some(address) = read(&name) {
                let address = own_address(&address).map_err(|error| BadSetting {
                    name,
                    source: error.into(),
                })?;
                found.addresses.insert(kind, address);
            }
        }
        if let Some(header) = read(KEY_HEADER_VARIABLE) {
            let header = KeyHeader::parse(&header).map_err(|error| BadSetting {
                name: KEY_HEADER_VARIABLE.to_owned(),
                source: error.into(),
            })?;
            found.key_header = Some(header);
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
            GatewayKind::OwnServer(_) => address.is_some(),
            _ => api_key.is_some(),
        };
        is_known.then(|| Connection {
            key_header: self.key_header.clone().filter(|_| kind.is_own_server()),
            ..Connection::new(kind, self.base_url(kind), api_key)
        })
    }

    /// Where the provider is called, also when it has no key here.
    #[must_use]
    pub fn base_url(&self, kind: GatewayKind) -> String {
        self.addresses
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| kind.default_base_url().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;
    use crate::gateway::OwnServer;

    fn read(values: &[(&str, &str)]) -> Result<EnvKeys, BadSetting> {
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

        let own_server = GatewayKind::OwnServer(OwnServer::FIRST);
        let own = read(&[("OWN_SERVER_URL", "http://localhost:8000/v1")]).unwrap();
        let own = own.connection(own_server).unwrap();
        assert!(own.api_key.is_none() && own.key_header.is_none());
        assert!(read(&[("OWN_SERVER_URL", "http://169.254.169.254")]).is_err());

        let header = |name| {
            read(&[
                ("OWN_SERVER_URL", "http://localhost:8000/v1"),
                ("OWN_SERVER_KEY_HEADER", name),
                ("GROQ_API_KEY", "key"),
            ])
        };
        let found = header("api-key").unwrap();
        let header_of = |kind| found.connection(kind).unwrap().key_header;
        assert_eq!(header_of(own_server).unwrap().as_str(), "api-key");
        assert_eq!(header_of(GatewayKind::Groq), None);
        assert_eq!(
            header("Host").unwrap_err().to_string(),
            "OWN_SERVER_KEY_HEADER"
        );
    }
}

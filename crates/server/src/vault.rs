//! Encrypts the secrets that are stored in the database.

use std::sync::Arc;

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hkdf::{HKDF_SHA256, Salt};
use aws_lc_rs::rand;
use knightsaber_llm::GatewayKind;
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};

const MIN_SECRET_CHARS: usize = 32;
/// Names what the derived key is for, and the format of what it encrypts. This one has the name
/// that the project had before, because another one could not open the keys that are saved.
const PROVIDER_KEYS: &[u8] = b"punkbit provider keys v1";
const GITHUB_APP: &[u8] = b"knightsaber github app v1";

/// Holds the keys that are derived from `KNIGHTSABER_SECRET_KEY`. Each purpose has its own, so that
/// nothing opens in the place of something else.
#[derive(Debug, Clone)]
pub struct Vault {
    provider_keys: Safe,
    github_app: Safe,
}

#[derive(Debug, Clone)]
struct Safe(Arc<RandomizedNonceKey>);

/// A secret of the GitHub App.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppSecret {
    PrivateKey,
    WebhookSecret,
}

impl AppSecret {
    /// Binds the encrypted text to its column and its App.
    fn label(self, client_id: &str) -> String {
        let kind = match self {
            Self::PrivateKey => "private key",
            Self::WebhookSecret => "webhook secret",
        };
        format!("{kind} of {client_id}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("KNIGHTSABER_SECRET_KEY needs at least {MIN_SECRET_CHARS} characters")]
pub struct WeakSecret;

/// The text was encrypted with another secret or for something else, or it was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a saved secret cannot be decrypted")]
pub(crate) struct Unreadable;

/// What is stored of a random value that only has to be recognized again. Not for passwords, which
/// can be guessed.
pub(crate) fn hash(random: &str) -> [u8; 32] {
    Sha256::digest(random).into()
}

/// 32 random bytes in hex that nobody can guess.
pub(crate) fn random_secret() -> Result<String, Unspecified> {
    let mut bytes = [0_u8; 32];
    rand::fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

impl Vault {
    /// Derives the keys from a secret that is random, like the output of `openssl rand`.
    ///
    /// # Errors
    ///
    /// Fails for a secret that is too short to be random enough.
    pub fn new(secret: &SecretString) -> Result<Self, WeakSecret> {
        let secret = secret.expose_secret().trim();
        if secret.chars().count() < MIN_SECRET_CHARS {
            return Err(WeakSecret);
        }
        Ok(Self {
            provider_keys: Safe::new(secret, PROVIDER_KEYS),
            github_app: Safe::new(secret, GITHUB_APP),
        })
    }

    /// Encrypts an API key, which then only opens for this provider.
    pub(crate) fn seal(&self, provider: GatewayKind, text: &SecretString) -> Vec<u8> {
        self.provider_keys.seal(&provider.id(), text)
    }

    pub(crate) fn open(
        &self,
        provider: GatewayKind,
        sealed: &[u8],
    ) -> Result<SecretString, Unreadable> {
        self.provider_keys.open(&provider.id(), sealed)
    }

    /// Encrypts a secret of the App with this client ID.
    pub(crate) fn seal_app(
        &self,
        kind: AppSecret,
        client_id: &str,
        text: &SecretString,
    ) -> Vec<u8> {
        self.github_app.seal(&kind.label(client_id), text)
    }

    pub(crate) fn open_app(
        &self,
        kind: AppSecret,
        client_id: &str,
        sealed: &[u8],
    ) -> Result<SecretString, Unreadable> {
        self.github_app.open(&kind.label(client_id), sealed)
    }
}

impl Safe {
    fn new(secret: &str, purpose: &[u8]) -> Self {
        let mut key = [0_u8; 32];
        Salt::new(HKDF_SHA256, &[])
            .extract(secret.as_bytes())
            .expand(&[purpose], &AES_256_GCM)
            .and_then(|derived| derived.fill(&mut key))
            .expect("the key has the length of the algorithm");
        let key = RandomizedNonceKey::new(&AES_256_GCM, &key).expect("the key has a valid length");
        Self(Arc::new(key))
    }

    /// Returns a new nonce followed by the encrypted text, which only opens with this label.
    fn seal(&self, label: &str, text: &SecretString) -> Vec<u8> {
        let mut sealed = text.expose_secret().as_bytes().to_vec();
        let nonce = self
            .0
            .seal_in_place_append_tag(Aad::from(label), &mut sealed)
            .expect("a secret is far shorter than the limit of the algorithm");
        [nonce.as_ref().as_slice(), &sealed].concat()
    }

    fn open(&self, label: &str, sealed: &[u8]) -> Result<SecretString, Unreadable> {
        let (nonce, sealed) = sealed.split_at_checked(NONCE_LEN).ok_or(Unreadable)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| Unreadable)?;
        let mut sealed = sealed.to_vec();
        let text = self
            .0
            .open_in_place(nonce, Aad::from(label), &mut sealed)
            .map_err(|_| Unreadable)?;
        let text = std::str::from_utf8(text).map_err(|_| Unreadable)?;
        Ok(text.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-very-secret-1234";
    const OLD_SEALED: &str = "4d29e51a9eaf0cf9319787dcacf6c9a2686cd20af1e43ed7fb2f652351d967cbba82993bea5facdac431a270a02e9d";

    fn vault(secret: &str) -> Vault {
        Vault::new(&secret.repeat(32).into()).unwrap()
    }

    #[test]
    fn a_key_opens_only_with_its_secret_for_its_provider_and_unchanged() {
        let sealed = vault("a").seal(GatewayKind::Groq, &KEY.into());
        assert!(
            !sealed
                .windows(4)
                .any(|part| KEY.as_bytes().windows(4).any(|key| key == part))
        );
        let opened = vault("a").open(GatewayKind::Groq, &sealed).unwrap();
        assert_eq!(opened.expose_secret(), KEY);

        assert!(vault("b").open(GatewayKind::Groq, &sealed).is_err());
        assert!(vault("a").open(GatewayKind::Together, &sealed).is_err());
        for position in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[position] ^= 1;
            assert!(vault("a").open(GatewayKind::Groq, &changed).is_err());
            assert!(
                vault("a")
                    .open(GatewayKind::Groq, &sealed[..position])
                    .is_err()
            );
        }
    }

    #[test]
    fn a_secret_of_the_app_opens_only_in_its_own_place() {
        let vault = vault("a");
        let sealed = vault.seal_app(AppSecret::PrivateKey, "Iv1.a", &KEY.into());
        let opened = vault.open_app(AppSecret::PrivateKey, "Iv1.a", &sealed);
        assert_eq!(opened.unwrap().expose_secret(), KEY);
        for (kind, client_id) in [
            (AppSecret::WebhookSecret, "Iv1.a"),
            (AppSecret::PrivateKey, "Iv1.b"),
        ] {
            assert!(vault.open_app(kind, client_id, &sealed).is_err());
        }
        assert!(vault.open(GatewayKind::Groq, &sealed).is_err());
        // Neither does a provider key open there, even under the same label.
        let label = AppSecret::PrivateKey.label("Iv1.a");
        let foreign = vault.provider_keys.seal(&label, &KEY.into());
        assert!(
            vault
                .open_app(AppSecret::PrivateKey, "Iv1.a", &foreign)
                .is_err()
        );
    }

    /// Made by the version before the App had secrets of its own.
    #[test]
    fn provider_keys_that_were_saved_before_still_open() {
        let sealed = hex::decode(OLD_SEALED).unwrap();
        let opened = vault("a").open(GatewayKind::Groq, &sealed).unwrap();
        assert_eq!(opened.expose_secret(), KEY);
    }

    #[test]
    fn the_same_key_never_looks_the_same_twice() {
        let vault = vault("a");
        let seal = || vault.seal(GatewayKind::Groq, &KEY.into());
        assert_ne!(seal(), seal());
    }

    #[test]
    fn a_short_secret_is_refused_and_nothing_is_printed() {
        assert_eq!(Vault::new(&"short".into()).unwrap_err(), WeakSecret);
        let secret = "0123456789abcdef".repeat(2);
        let printed = format!("{:?}", Vault::new(&secret.as_str().into()).unwrap());
        assert!(!printed.contains(&secret), "{printed}");
    }
}

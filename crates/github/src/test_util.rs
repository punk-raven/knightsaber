//! Helpers for tests that talk to a local stand-in for GitHub.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine;
use secrecy::SecretString;

/// Generates a throwaway app key, so that no key has to be stored in the repository.
pub fn private_key() -> Result<SecretString, Unspecified> {
    let pair = KeyPair::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'_> = pair.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let label = "PRIVATE KEY";
    Ok(format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n").into())
}

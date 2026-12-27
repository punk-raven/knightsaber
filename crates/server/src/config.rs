use std::collections::HashSet;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use clap::Parser;
use knightsaber_llm::CATALOG_URL;
use secrecy::{ExposeSecret, SecretString};

use crate::vault::Vault;

const MIN_PASSWORD_CHARS: usize = 16;
/// What every list of common passwords is made of.
const COMMON_WORDS: [&str; 12] = [
    "password",
    "administrator",
    "admin",
    "knightsaber",
    "reviewer",
    "changeme",
    "letmein",
    "welcome",
    "qwerty",
    "asdf",
    "secret",
    "example",
];
/// How many characters have to be left without common words, repetitions and rows like "1234".
const MIN_FRESH_CHARS: usize = 8;
const MIN_DIFFERENT_CHARS: usize = 5;
/// Where the image looks for the key when no other place is named.
const MOUNTED_KEY: &str = "/run/secrets/github-app.pem";

/// Everything the server needs from its environment.
#[derive(Debug, Parser)]
#[command(version, about = "Reviews pull requests on GitHub")]
pub struct Config {
    /// Ask the server that is running with these settings whether it is healthy, and exit.
    #[arg(long)]
    pub health: bool,
    #[arg(long, env, default_value = "127.0.0.1:8080")]
    pub listen_addr: SocketAddr,
    #[arg(long, env, hide_env_values = true)]
    pub database_url: SecretString,
    #[arg(long, env, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..))]
    pub database_connections: u32,
    #[arg(long, env, default_value = "8")]
    pub parallel_reviews: NonZeroUsize,
    /// Reviews of a pull request are deleted once it has had none for this many days.
    #[arg(long, env, default_value_t = 180, value_parser = clap::value_parser!(u32).range(1..=36_500))]
    pub review_retention_days: u32,

    /// GitHub users and organizations whose repositories may be reviewed, with commas in between.
    /// The panel can allow more. Required when the GitHub App is named here.
    #[arg(long, env, default_value = "")]
    pub allowed_accounts: String,
    /// Also review pull requests of bots like Dependabot without being asked.
    #[arg(long, env, default_value_t = false, action = clap::ArgAction::Set)]
    pub review_bots: bool,
    /// How many open pull requests the first search of an account may review. It finds only those
    /// that changed after the App was installed.
    #[arg(long, env, default_value_t = 5)]
    pub first_start_reviews: usize,

    #[arg(long, env, default_value = "https://api.github.com")]
    pub github_api_url: String,
    /// The address of GitHub in a browser.
    #[arg(long, env, default_value = "https://github.com")]
    pub github_web_url: String,
    /// The GitHub App. Without this and the two settings below, it is connected in the panel.
    #[arg(long, env, default_value = "")]
    pub github_client_id: String,
    #[arg(long, env, default_value = "")]
    pub github_private_key_path: String,
    #[arg(long, env, hide_env_values = true)]
    pub github_webhook_secret: Option<SecretString>,

    #[arg(long, env, hide_env_values = true)]
    pub admin_password: SecretString,
    /// Addresses or networks of proxies whose X-Forwarded-For is believed, with commas in between.
    #[arg(long, env, default_value = "")]
    pub trusted_proxies: String,
    /// The https address at which GitHub reaches this server, for the pictures in comments. Without
    /// it, they come from the public repository of this project.
    #[arg(long, env, default_value = "")]
    pub public_url: String,

    /// Encrypts the API keys that are saved in the admin panel. Without it, only keys from the
    /// environment work. The keys of all providers have names like OPENROUTER_API_KEY.
    #[arg(long, env, hide_env_values = true)]
    pub knightsaber_secret_key: Option<SecretString>,
    /// The name of the same secret from before the project was renamed.
    #[arg(long, env, hide = true, hide_env_values = true)]
    pub punkbit_secret_key: Option<SecretString>,
    /// The program that checks code patterns. It does not have to be there.
    #[arg(long, env, default_value = "/usr/local/bin/opengrep")]
    pub opengrep_path: PathBuf,
    /// The program that checks setup files. It does not have to be there.
    #[arg(long, env, default_value = "/usr/local/bin/trivy")]
    pub trivy_path: PathBuf,
    /// The list of prices for providers that do not tell theirs. Leave it empty to do without.
    #[arg(long, env, default_value = CATALOG_URL)]
    pub price_catalog_url: String,
}

/// The GitHub App that the environment names.
#[derive(Debug)]
pub(crate) struct EnvAppValues {
    pub client_id: String,
    pub private_key_path: PathBuf,
    pub webhook_secret: SecretString,
}

impl Config {
    /// Returns nothing when the App is connected in the panel. Half an App is a mistake.
    pub(crate) fn github_app(&self) -> Result<Option<EnvAppValues>> {
        let client_id = self.github_client_id.trim();
        let path = self.github_private_key_path.trim();
        // Anyone can sign a webhook with an empty secret.
        let secret = self.github_webhook_secret.as_ref();
        let secret = secret.filter(|secret| !secret.expose_secret().trim().is_empty());
        let is_mounted = !client_id.is_empty() && secret.is_some();
        let path = if path.is_empty() && is_mounted && Path::new(MOUNTED_KEY).exists() {
            MOUNTED_KEY
        } else {
            path
        };
        let values = [
            ("GITHUB_CLIENT_ID", !client_id.is_empty()),
            ("GITHUB_PRIVATE_KEY_PATH", !path.is_empty()),
            ("GITHUB_WEBHOOK_SECRET", secret.is_some()),
        ];
        let missing: Vec<&str> = values
            .into_iter()
            .filter_map(|(name, is_set)| (!is_set).then_some(name))
            .collect();
        match secret {
            _ if missing.len() == values.len() => Ok(None),
            Some(secret) if missing.is_empty() => Ok(Some(EnvAppValues {
                client_id: client_id.to_owned(),
                private_key_path: path.into(),
                webhook_secret: secret.clone(),
            })),
            _ => bail!(
                "the GitHub App is only named in part: {} missing. Set GITHUB_CLIENT_ID, \
                 GITHUB_PRIVATE_KEY_PATH and GITHUB_WEBHOOK_SECRET together, or none of them to \
                 connect the App in the panel. With Docker, the key file also needs \
                 compose.pem.yaml",
                match &missing[..] {
                    [one] => format!("{one} is"),
                    names => format!("{} are", names.join(" and ")),
                }
            ),
        }
    }

    pub(crate) fn vault(&self) -> Result<Option<Vault>> {
        let is_set = |secret: &&SecretString| !secret.expose_secret().trim().is_empty();
        let secret = self.knightsaber_secret_key.as_ref().filter(is_set);
        let old = self.punkbit_secret_key.as_ref().filter(is_set);
        if let (Some(secret), Some(old)) = (secret, old) {
            ensure!(
                secret.expose_secret().trim() == old.expose_secret().trim(),
                "KNIGHTSABER_SECRET_KEY and its old name PUNKBIT_SECRET_KEY differ. Keep only the \
                 value that your saved keys were encrypted with"
            );
        }
        Ok(secret.or(old).map(Vault::new).transpose()?)
    }

    /// Finds values that are present but unusable, without repeating a secret in the message.
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            self.admin_password.expose_secret().chars().count() >= MIN_PASSWORD_CHARS,
            "ADMIN_PASSWORD needs at least {MIN_PASSWORD_CHARS} characters"
        );
        ensure!(
            !is_easy_to_guess(self.admin_password.expose_secret()),
            "ADMIN_PASSWORD is too easy to guess. Use a random one, such as the output of: openssl \
             rand -hex 16"
        );
        Ok(())
    }
}

/// Finds only what a guesser tries first. The panel is open to the internet, and nothing but this
/// password protects it.
fn is_easy_to_guess(password: &str) -> bool {
    let mut rest = password.to_lowercase();
    for word in COMMON_WORDS {
        rest = rest.replace(word, "");
    }
    let mut before = None;
    let fresh: Vec<char> = rest
        .chars()
        .filter(|&character| {
            let last = before.replace(u32::from(character));
            last.is_none_or(|last| last.abs_diff(u32::from(character)) > 1)
        })
        .collect();
    let different: HashSet<&char> = fresh.iter().collect();
    fresh.len() < MIN_FRESH_CHARS || different.len() < MIN_DIFFERENT_CHARS
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn arguments_are_well_formed() {
        Config::command().debug_assert();
    }

    #[test]
    fn passwords_that_are_guessed_first_are_refused() {
        for easy in [
            "aaaaaaaaaaaaaaaa",
            "1234567890123456",
            "abcdefghijklmnop",
            "password12345678",
            "passwordpassword",
            "Knightsaber-Admin-2026",
            "xzxzxzxzxzxzxzxz",
        ] {
            assert!(is_easy_to_guess(easy), "{easy}");
        }
        for good in [
            "correct horse battery",
            // What deploy/setup.sh and openssl make.
            "3f9c0b7a51e2d84c66b1a09f",
            "Vq7mZt2LxR9pKc4w",
        ] {
            assert!(!is_easy_to_guess(good), "{good}");
        }
    }

    fn vault(secret: &str, old: &str) -> Result<Option<Vault>> {
        let config = Config::try_parse_from([
            "knightsaber-server",
            "--database-url=x",
            "--admin-password=x",
            &format!("--knightsaber-secret-key={secret}"),
            &format!("--punkbit-secret-key={old}"),
        ]);
        config.unwrap().vault()
    }

    #[test]
    fn the_secret_key_also_works_under_its_old_name() {
        let (one, other) = ("a".repeat(32), "b".repeat(32));
        assert!(vault("", " ").unwrap().is_none());
        assert!(vault(&one, "").unwrap().is_some());
        assert!(vault("", &one).unwrap().is_some());
        assert!(vault(&one, &one).unwrap().is_some());
        // Quietly taking one of them could make every saved key unreadable.
        let error = vault(&one, &other).unwrap_err().to_string();
        assert!(error.contains("PUNKBIT_SECRET_KEY"), "{error}");
        assert!(!error.contains(&one) && !error.contains(&other), "{error}");
    }

    fn app(client_id: &str, path: &str, secret: &str) -> Result<Option<EnvAppValues>> {
        let config = Config::try_parse_from([
            "knightsaber-server",
            "--database-url=x",
            "--admin-password=x",
            &format!("--github-client-id={client_id}"),
            &format!("--github-private-key-path={path}"),
            &format!("--github-webhook-secret={secret}"),
        ]);
        config.unwrap().github_app()
    }

    #[test]
    fn the_github_app_is_named_as_a_whole_or_not_at_all() {
        let named = app("Iv1.a", "/key.pem", "hush").unwrap().unwrap();
        assert_eq!(named.client_id, "Iv1.a");
        assert!(app("", " ", "").unwrap().is_none());
        for (values, missing) in [
            (
                ("Iv1.a", "", ""),
                "GITHUB_PRIVATE_KEY_PATH and GITHUB_WEBHOOK_SECRET are missing",
            ),
            (("", "/key.pem", "hush"), "GITHUB_CLIENT_ID is missing"),
            (("Iv1.a", "", "hush"), "GITHUB_PRIVATE_KEY_PATH is missing"),
            (
                ("Iv1.a", "/key.pem", " "),
                "GITHUB_WEBHOOK_SECRET is missing",
            ),
        ] {
            let error = app(values.0, values.1, values.2).unwrap_err().to_string();
            assert!(error.contains(missing), "{error}");
            assert!(!error.contains("hush"), "{error}");
        }
    }
}

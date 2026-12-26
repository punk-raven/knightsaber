use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, PoisonError, RwLock};

use anyhow::{Result, ensure};
use knightsaber_github::RepoName;

/// Whether GitHub could have an account with this name.
pub(crate) fn is_account_name(name: &str) -> bool {
    let is_allowed = |c: u8| c.is_ascii_alphanumeric() || b"-_".contains(&c);
    (1..=MAX_NAME).contains(&name.len()) && name.bytes().all(is_allowed)
}

/// GitHub's limit.
const MAX_NAME: usize = 39;

/// The GitHub accounts this server works for. Anyone can install a public App, and the owner of the
/// server would pay for their reviews.
#[derive(Debug, Default)]
pub struct AllowedAccounts {
    /// From `ALLOWED_ACCOUNTS`. In lower case, because GitHub ignores case in names.
    names: HashSet<String>,
    /// Those that were allowed in the panel, also in lower case.
    saved: RwLock<HashSet<String>>,
    /// Those that were turned away, so that each is logged only once.
    refused: Mutex<HashSet<String>>,
}

impl AllowedAccounts {
    /// Reads names with commas in between.
    pub fn parse(list: &str) -> Result<Self> {
        let names = list.split(',').map(|name| name.trim().to_lowercase());
        let names: HashSet<String> = names.filter(|name| !name.is_empty()).collect();
        ensure!(
            !names.is_empty(),
            "ALLOWED_ACCOUNTS is empty. Name the GitHub users and organizations whose \
             repositories this server may review, for example ALLOWED_ACCOUNTS=my-org"
        );
        for name in &names {
            ensure!(
                is_account_name(name),
                "ALLOWED_ACCOUNTS: {name:?} is not a GitHub account name"
            );
        }
        Ok(Self {
            names,
            ..Self::default()
        })
    }

    /// Takes over which accounts the panel allows.
    pub(crate) fn set_saved(&self, names: Vec<String>) {
        let names: HashSet<String> = names.into_iter().collect();
        let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.retain(|name| !names.contains(name));
        *self.saved.write().unwrap_or_else(PoisonError::into_inner) = names;
    }

    /// All that are allowed, by name.
    pub(crate) fn names(&self) -> Vec<String> {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        let names: BTreeSet<_> = self.names.union(&saved).cloned().collect();
        names.into_iter().collect()
    }

    /// Whether `ALLOWED_ACCOUNTS` names the account, so that the panel cannot change it.
    pub(crate) fn is_in_env(&self, account: &str) -> bool {
        self.names.contains(&account.to_lowercase())
    }

    pub(crate) fn is_allowed(&self, account: &str) -> bool {
        let saved = self.saved.read().unwrap_or_else(PoisonError::into_inner);
        self.is_in_env(account) || saved.contains(&account.to_lowercase())
    }

    /// Like [`Self::is_allowed`], and logs an account that is turned away.
    pub(crate) fn allows(&self, account: &str) -> bool {
        let is_allowed = self.is_allowed(account);
        if !is_allowed {
            let account = account.to_lowercase();
            let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
            if !refused.contains(&account) {
                tracing::warn!(
                    account,
                    "ignoring an account that is not allowed, neither in the panel nor in ALLOWED_ACCOUNTS"
                );
                refused.insert(account);
            }
        }
        is_allowed
    }

    pub(crate) fn allows_repo(&self, repo: &RepoName) -> bool {
        self.allows(repo.owner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_named_accounts_are_allowed_whatever_their_case() {
        let accounts = AllowedAccounts::parse(" Acme, some-user ,").unwrap();
        for (account, expected) in [
            ("acme", true),
            ("ACME", true),
            ("some-user", true),
            ("acme-2", false),
            ("", false),
        ] {
            assert_eq!(accounts.allows(account), expected, "{account}");
        }
        assert!(!accounts.allows("acme-2"));
        accounts.set_saved(vec!["acme-2".to_owned()]);
        assert!(accounts.allows("Acme-2") && !accounts.is_in_env("acme-2"));
        accounts.set_saved(Vec::new());
        assert!(!accounts.allows("acme-2") && accounts.allows("acme"));
        for unusable in ["", " , ", "acme web", "*", "https://github.com/acme"] {
            assert!(AllowedAccounts::parse(unusable).is_err(), "{unusable}");
        }
    }
}

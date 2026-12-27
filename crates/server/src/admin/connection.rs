//! How this server stands with GitHub, for the button at the top of Home.

use std::cmp::Reverse;
use std::time::Duration;

use super::pages::connection::{AccountRepos, Connection, Picker, RepoChoice};
use super::pages::github::AccountState;
use super::{Admin, PageError};
use crate::github_app::Account;
use crate::repos::KnownRepo;

/// Home shows the last answer and asks beside it, so this never makes anyone wait.
const RECENT: Duration = Duration::from_secs(10);

impl Admin {
    pub(super) async fn github_connection(&self) -> Result<Connection, PageError> {
        let github = &self.github;
        let Some(app) = github.app() else {
            return Ok(Connection::NoApp {
                unreadable: github.unreadable().map(|app| app.name),
            });
        };
        let overview = github.last_overview(RECENT).await;
        if overview.is_none() && github.is_app_gone() {
            return Ok(Connection::Gone {
                is_from_env: app.is_from_env(),
            });
        }
        let known = self.knowledge.repos().await?;
        let is_allowed = |account: &str| github.accounts().is_allowed(account);
        let Some(overview) = overview else {
            let mut accounts: Vec<AccountRepos> = Vec::new();
            for repo in &known {
                let owner = owner(&repo.repo);
                let is_listed = accounts.iter().any(|account| account.is_named(owner));
                if !is_listed && is_allowed(owner) {
                    accounts.push(AccountRepos::new(owner, stored(&known, owner)));
                }
            }
            return Ok(if accounts.is_empty() {
                Connection::NoAnswer
            } else {
                Connection::Connected(Picker {
                    accounts,
                    others: Vec::new(),
                    has_answer: false,
                })
            });
        };
        let mut accounts = Vec::new();
        let mut others = Vec::new();
        for account in &overview.accounts {
            let name = account.name.as_str();
            if !is_allowed(name) {
                others.push((name.to_owned(), AccountState::NotAllowed));
            } else if account.is_suspended {
                others.push((name.to_owned(), AccountState::Suspended));
            } else {
                accounts.push(AccountRepos::new(name, repos_of(account, &known)));
            }
        }
        accounts.sort_by_key(|account| account.name.to_lowercase());
        // What can be fixed for an account that already works comes first.
        others.sort_by_key(|(_, state)| Reverse(*state == AccountState::Suspended));
        if !accounts.is_empty() {
            return Ok(Connection::Connected(Picker {
                accounts,
                others,
                has_answer: true,
            }));
        }
        Ok(match others.into_iter().next() {
            Some((account, AccountState::Suspended)) => Connection::Suspended { account },
            Some((account, _)) => Connection::NotAllowed { account },
            None => match overview.requests.first() {
                Some(account) => Connection::Asked {
                    account: account.clone(),
                },
                None => Connection::NotInstalled,
            },
        })
    }
}

/// GitHub's list, or what is stored when it could not be read.
fn repos_of(account: &Account, known: &[KnownRepo]) -> Vec<RepoChoice> {
    match &account.repos {
        Some(repos) => {
            let repos = repos.iter().map(|repo| RepoChoice {
                id: repo.id,
                name: repo.full_name.clone(),
            });
            repos.collect()
        }
        None => stored(known, &account.name),
    }
}

fn stored(known: &[KnownRepo], account: &str) -> Vec<RepoChoice> {
    let repos = known.iter();
    let repos = repos.filter(|repo| owner(&repo.repo).eq_ignore_ascii_case(account));
    let repos = repos.map(|repo| RepoChoice {
        id: repo.repo_id,
        name: repo.repo.clone(),
    });
    repos.collect()
}

fn owner(repo: &str) -> &str {
    repo.split('/').next().unwrap_or_default()
}

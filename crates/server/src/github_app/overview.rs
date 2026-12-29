//! What GitHub says about the App: where it is installed, on which repositories, and who asked for it.

use std::collections::HashSet;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use knightsaber_github::{GitHubApp, GitHubError, InstalledRepo};
use time::OffsetDateTime;

use super::{ConnectedApp, GitHubLink, Identity};

/// Someone waits for the page.
const LOOK_TIME: Duration = Duration::from_secs(8);
/// The same on a page that is about something else.
const SHORT_LOOK_TIME: Duration = Duration::from_secs(2);
/// A failed look is not repeated at once, so that a page does not hang each time.
const FAILURE_KEPT: Duration = Duration::from_secs(10);
/// The repositories of more accounts are not listed, only their names.
const MAX_LISTED: usize = 20;
/// Of so many accounts at the same time.
const LISTED_TOGETHER: usize = 4;

#[derive(Debug)]
pub(crate) struct Overview {
    pub identity: Identity,
    pub accounts: Vec<Account>,
    /// Accounts in which someone asked an owner for the App.
    pub requests: Vec<String>,
    /// Whether GitHub does not tell this App about replies to its comments.
    pub misses_replies: bool,
}

/// An account that installed the App.
#[derive(Debug)]
pub(crate) struct Account {
    pub name: String,
    /// Where an owner changes the repositories.
    pub manage_url: Option<String>,
    pub installed_at: OffsetDateTime,
    pub is_suspended: bool,
    /// Missing for an account that is not allowed, and when GitHub did not list them.
    pub repos: Option<Vec<InstalledRepo>>,
}

/// Why there is no overview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Silence {
    NoAnswer,
    /// GitHub does not know the App, or its key.
    UnknownApp,
}

#[derive(Clone)]
struct Kept {
    client: Arc<GitHubApp>,
    asked_at: Instant,
    answered_at: Instant,
    answer: Result<Arc<Overview>, Silence>,
}

#[derive(Default)]
pub(super) struct LastAnswer {
    kept: Option<Kept>,
    /// Whatever GitHub was asked before this time may have changed since.
    outdated_at: Option<Instant>,
}

impl LastAnswer {
    fn is_outdated(&self, kept: &Kept) -> bool {
        self.outdated_at.is_some_and(|at| kept.asked_at <= at)
    }
}

impl GitHubLink {
    /// Asks GitHub, unless it did so within `max_age`. Returns nothing without an App or an answer.
    pub async fn overview(&self, max_age: Duration) -> Option<Arc<Overview>> {
        let app = self.app()?;
        let _asking = self.0.asking.lock().await;
        if let Some((kept, true)) = self.kept(&app, max_age) {
            return kept.answer.ok();
        }
        let asked_at = Instant::now();
        let answer = match tokio::time::timeout(LOOK_TIME, self.ask(&app)).await {
            Ok(Ok(overview)) => Ok(Arc::new(overview)),
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not read where the GitHub App is installed");
                Err(if error.is_unknown_app() {
                    Silence::UnknownApp
                } else {
                    Silence::NoAnswer
                })
            }
            Err(_) => {
                tracing::warn!("GitHub took too long to say where the App is installed");
                Err(Silence::NoAnswer)
            }
        };
        self.last_answer().kept = Some(Kept {
            client: Arc::clone(&app.client),
            asked_at,
            answered_at: Instant::now(),
            answer: answer.clone(),
        });
        answer.ok()
    }

    /// Like [`Self::overview`], for pages that are about something else. Hands out the last answer
    /// at once and asks again beside it. Without one, or when it is known to be outdated, it waits
    /// a short time for a new one.
    pub async fn last_overview(&self, max_age: Duration) -> Option<Arc<Overview>> {
        let app = self.app()?;
        let last = self.kept(&app, max_age);
        if let Some((kept, true)) = last {
            return kept.answer.ok();
        }
        let link = self.clone();
        let asking = tokio::spawn(async move { link.overview(max_age).await });
        let last = last.map(|(kept, _)| kept);
        if let Some(kept) = &last
            && !self.last_answer().is_outdated(kept)
        {
            return kept.answer.clone().ok();
        }
        match tokio::time::timeout(SHORT_LOOK_TIME, asking).await {
            Ok(answer) => answer.ok()?,
            Err(_) => last?.answer.ok(),
        }
    }

    /// The last answer about this App, and whether it is recent enough.
    fn kept(&self, app: &ConnectedApp, max_age: Duration) -> Option<(Kept, bool)> {
        let last = self.last_answer();
        let kept = last.kept.as_ref()?;
        if !Arc::ptr_eq(&kept.client, &app.client) {
            return None;
        }
        let max_age = match kept.answer {
            Ok(_) => max_age,
            Err(_) => max_age.min(FAILURE_KEPT),
        };
        let is_recent = kept.answered_at.elapsed() < max_age && !last.is_outdated(kept);
        Some((kept.clone(), is_recent))
    }

    fn last_answer(&self) -> MutexGuard<'_, LastAnswer> {
        let last = self.0.last_answer.lock();
        last.unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether GitHub said last that it does not know the App, for example because it was deleted.
    pub fn is_app_gone(&self) -> bool {
        self.app().is_some_and(|app| {
            let kept = self.kept(&app, Duration::MAX);
            kept.is_some_and(|(kept, _)| matches!(kept.answer, Err(Silence::UnknownApp)))
        })
    }

    /// Notes that something may have changed on GitHub, so that the next page asks again.
    pub fn outdate_overview(&self) {
        self.last_answer().outdated_at = Some(Instant::now());
    }

    /// None of the three needs what the others say, and a slow one must not hold up the search for
    /// pull requests that the accounts start.
    async fn ask(&self, app: &ConnectedApp) -> Result<Overview, GitHubError> {
        let client = &app.client;
        let identity = async {
            let info = client.info().await;
            let misses_replies = info.as_ref().is_ok_and(|info| !info.hears_replies());
            let identity = match &app.identity {
                Some(identity) => identity.clone(),
                None => Identity::from(&info?),
            };
            Ok((identity, misses_replies))
        };
        // Only shown, so it is no reason to show nothing.
        let requests = async { Ok(client.requesting_accounts().await.unwrap_or_default()) };
        let ((identity, misses_replies), accounts, requests) =
            futures_util::try_join!(identity, self.ask_accounts(client), requests)?;
        Ok(Overview {
            identity,
            accounts,
            requests,
            misses_replies,
        })
    }

    async fn ask_accounts(&self, client: &Arc<GitHubApp>) -> Result<Vec<Account>, GitHubError> {
        let installations = client.installations().await?;
        let accounts = installations.into_iter().enumerate();
        let accounts = accounts.map(|(index, installation)| async move {
            let is_listed = index < MAX_LISTED
                && !installation.is_suspended()
                && self.accounts().is_allowed(installation.account());
            let repos = if is_listed {
                let repos = client.installed_repos(installation.id).await;
                repos
                    .inspect_err(|error| tracing::warn!(%error, "could not list the repositories"))
                    .ok()
            } else {
                None
            };
            Account {
                name: installation.account().to_owned(),
                manage_url: installation.html_url().map(str::to_owned),
                installed_at: installation.created_at,
                is_suspended: installation.is_suspended(),
                repos,
            }
        });
        let accounts = stream::iter(accounts).buffered(LISTED_TOGETHER);
        let accounts: Vec<Account> = accounts.collect().await;
        self.announce(&accounts);
        Ok(accounts)
    }

    /// Lets the search for pull requests begin when the panel sees a repository first. GitHub may
    /// not reach this server, and the other pages only know what the search has found.
    fn announce(&self, accounts: &[Account]) {
        let repos = accounts.iter().filter_map(|account| account.repos.as_ref());
        let now: HashSet<i64> = repos.flatten().map(|repo| repo.id).collect();
        let mut announced = self
            .0
            .announced
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let has_new = !now.is_subset(&announced);
        *announced = now;
        if has_new {
            self.look_for_changes();
        }
    }

    pub fn install_url(&self, identity: &Identity) -> String {
        format!(
            "{}/apps/{}/installations/new",
            self.urls().web(),
            identity.slug
        )
    }

    /// Where the owner of the App changes it.
    pub fn settings_url(&self, identity: &Identity) -> String {
        let web = self.urls().web();
        let slug = &identity.slug;
        match &identity.owner {
            Some(owner) if identity.owned_by_organization => {
                format!("{web}/organizations/{owner}/settings/apps/{slug}")
            }
            _ => format!("{web}/settings/apps/{slug}"),
        }
    }
}

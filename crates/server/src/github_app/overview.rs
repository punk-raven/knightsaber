//! What GitHub says about the App: where it is installed, on which repositories, and who asked for it.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use knightsaber_github::{GitHubApp, GitHubError, Installation};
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
    pub repos: Option<Vec<String>>,
}

pub(super) struct Kept {
    client: Arc<GitHubApp>,
    at: Instant,
    /// Nothing when GitHub did not answer.
    overview: Option<Arc<Overview>>,
}

impl GitHubLink {
    /// Asks GitHub, unless it did so within `max_age`. Returns nothing without an App or an answer.
    pub async fn overview(&self, max_age: Duration) -> Option<Arc<Overview>> {
        let app = self.app()?;
        let mut kept = self.0.overview.lock().await;
        if let Some(kept) = &*kept
            && Arc::ptr_eq(&kept.client, &app.client)
        {
            let max_age = match kept.overview {
                Some(_) => max_age,
                None => max_age.min(FAILURE_KEPT),
            };
            if kept.at.elapsed() < max_age {
                return kept.overview.clone();
            }
        }
        let overview = match tokio::time::timeout(LOOK_TIME, self.ask(&app)).await {
            Ok(Ok(overview)) => Some(Arc::new(overview)),
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not read where the GitHub App is installed");
                None
            }
            Err(_) => {
                tracing::warn!("GitHub took too long to say where the App is installed");
                None
            }
        };
        *kept = Some(Kept {
            client: Arc::clone(&app.client),
            at: Instant::now(),
            overview: overview.clone(),
        });
        overview
    }

    /// Like [`Self::overview`], for pages that are about something else. Hands out the last answer
    /// at once and asks again beside it, and without one it does not wait for long.
    pub async fn last_overview(&self, max_age: Duration) -> Option<Arc<Overview>> {
        let app = self.app()?;
        let last = self.0.overview.try_lock().ok().and_then(|kept| {
            let kept = kept.as_ref()?;
            let is_current = Arc::ptr_eq(&kept.client, &app.client);
            Some((kept.at, kept.overview.clone().filter(|_| is_current)?))
        });
        if let Some((at, overview)) = &last
            && at.elapsed() < max_age
        {
            return Some(Arc::clone(overview));
        }
        let link = self.clone();
        let asking = tokio::spawn(async move { link.overview(max_age).await });
        if let Some((_, overview)) = last {
            return Some(overview);
        }
        tokio::time::timeout(SHORT_LOOK_TIME, asking)
            .await
            .ok()?
            .ok()?
    }

    pub async fn forget_overview(&self) {
        *self.0.overview.lock().await = None;
    }

    async fn ask(&self, app: &ConnectedApp) -> Result<Overview, GitHubError> {
        let client = &app.client;
        let info = client.info().await;
        let misses_replies = info.as_ref().is_ok_and(|info| !info.hears_replies());
        let identity = match &app.identity {
            Some(identity) => identity.clone(),
            None => Identity::from(&info?),
        };
        let installations = client.installations().await?;
        let mut accounts = Vec::with_capacity(installations.len());
        for (index, installation) in installations.iter().enumerate() {
            let is_listed = index < MAX_LISTED
                && !installation.is_suspended()
                && self.accounts().is_allowed(installation.account());
            let repos = if is_listed {
                self.announce(app, installation);
                let repos = client.installed_repos(installation.id).await;
                repos
                    .map(|repos| repos.into_iter().map(|repo| repo.full_name).collect())
                    .inspect_err(|error| tracing::warn!(%error, "could not list the repositories"))
                    .ok()
            } else {
                None
            };
            accounts.push(Account {
                name: installation.account().to_owned(),
                manage_url: installation.html_url().map(str::to_owned),
                installed_at: installation.created_at,
                is_suspended: installation.is_suspended(),
                repos,
            });
        }
        // Only shown, so it is no reason to show nothing.
        let requests = client.requesting_accounts().await.unwrap_or_default();
        Ok(Overview {
            identity,
            accounts,
            requests,
            misses_replies,
        })
    }

    /// Lets the search for pull requests begin when someone sees an installation first.
    fn announce(&self, app: &ConnectedApp, installation: &Installation) {
        if !app.waits_for_install {
            return;
        }
        let mut announced = self
            .0
            .announced
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if announced.insert(installation.id.0) {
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

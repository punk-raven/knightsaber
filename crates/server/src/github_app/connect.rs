//! Connects an App: one that GitHub creates on the way, or one that someone already has.

use std::time::Duration;

use anyhow::{Context, Result};
use knightsaber_github::{CreatedApp, GitHubApp, GitHubError, fetch_created_app};
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use sqlx::PgExecutor;

use super::{GitHubLink, Identity, WEBHOOK_PATH, public_address};
use crate::look::PublicUrl;
use crate::panics::without_message;
use crate::vault::{AppSecret, random_secret};

/// GitHub hands out the keys of a new App for one hour.
const CREATION_MINUTES: i32 = 60;
/// After this time, whoever fetched the keys is gone, for example because the server stopped.
const CLAIM_SECONDS: i32 = 60;
/// The keys cannot be fetched again, so a short trouble with the database is waited out.
const SAVE_TRIES: u32 = 4;
const SAVE_DELAY: Duration = Duration::from_secs(1);
const CHECK_TIME: Duration = Duration::from_secs(20);

fn hash(text: &str) -> [u8; 32] {
    Sha256::digest(text).into()
}

/// What someone wants GitHub to create.
pub(crate) struct NewCreation<'a> {
    /// The hash of the session that began, which is the only one that may finish.
    pub session: &'a [u8],
    /// Missing when GitHub cannot reach this server.
    pub address: Option<&'a PublicUrl>,
    /// The client ID of the App that the new one takes the place of.
    pub replaces: Option<&'a str>,
}

/// What came of the way back from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Arrival {
    Connected,
    /// The page was loaded again after everything had worked.
    AlreadyConnected,
    /// Another tab is fetching the keys right now.
    Busy,
    /// Nobody began this here, or it was another session.
    Unknown,
    Expired,
    /// The code was used, and no App came of it.
    Used,
    /// Another App was connected since this one was begun.
    Overtaken,
    /// GitHub does not hand out the keys, now or ever.
    Refused,
    /// GitHub could not be asked. The same address can be tried again.
    NoAnswer,
    /// The App exists, but it cannot be used.
    Unusable,
}

/// The values of an App that someone already has.
pub(crate) struct OwnApp {
    pub client_id: String,
    pub private_key: SecretString,
    pub webhook_secret: SecretString,
}

/// Why an App that someone already has was not connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OwnProblem {
    NotAKey,
    /// The key does not belong to the client ID.
    Refused,
    NoAnswer,
    /// Permissions and events that a review needs.
    Lacks(Vec<String>),
    Overtaken,
}

struct NewApp {
    client_id: String,
    identity: Identity,
    private_key: SecretString,
    webhook_secret: SecretString,
    address: Option<PublicUrl>,
}

#[derive(sqlx::FromRow)]
struct CreationRow {
    address: Option<String>,
    replaces: Option<String>,
    is_expired: bool,
    is_finished: bool,
}

impl GitHubLink {
    /// Remembers that this session wants an App, and returns the state that has to come back with
    /// it. Only its hash is kept.
    pub async fn begin_creation(&self, new: NewCreation<'_>) -> Result<String> {
        let state = random_secret()?;
        let pool = &self.0.pool;
        sqlx::query("DELETE FROM github_app_creations WHERE expires_at < now() - interval '1 day'")
            .execute(pool)
            .await?;
        sqlx::query(
            "INSERT INTO github_app_creations
                 (state_hash, session_hash, address, replaces, expires_at)
             VALUES ($1, $2, $3, $4, now() + make_interval(mins => $5))",
        )
        .bind(hash(&state))
        .bind(new.session)
        .bind(new.address.map(PublicUrl::as_str))
        .bind(new.replaces)
        .bind(CREATION_MINUTES)
        .execute(pool)
        .await?;
        Ok(state)
    }

    /// Fetches and saves the App that GitHub has created. Goes on when the browser has left, because
    /// GitHub tells the keys only once.
    pub async fn finish_creation(
        &self,
        session: [u8; 32],
        state: String,
        code: String,
    ) -> Result<Arrival> {
        let link = self.clone();
        let work = tokio::spawn(async move { link.finish(&session, &state, &code).await });
        work.await
            .map_err(|error| without_message(&error))
            .context("connecting the App stopped")?
    }

    async fn finish(&self, session: &[u8], state: &str, code: &str) -> Result<Arrival> {
        let pool = &self.0.pool;
        let state = hash(state);
        let found: Option<CreationRow> = sqlx::query_as(
            "SELECT address, replaces, expires_at <= now() AS is_expired,
                    finished_at IS NOT NULL AS is_finished
             FROM github_app_creations WHERE state_hash = $1 AND session_hash = $2",
        )
        .bind(state)
        .bind(session)
        .fetch_optional(pool)
        .await?;
        let Some(creation) = found else {
            return Ok(Arrival::Unknown);
        };
        if creation.is_finished {
            // The App that should have been replaced says nothing about the new one.
            let current = self.saved_client_id();
            return Ok(if current.is_some() && current != creation.replaces {
                Arrival::AlreadyConnected
            } else {
                Arrival::Used
            });
        }
        if creation.is_expired {
            return Ok(Arrival::Expired);
        }
        let claimed = sqlx::query(
            "UPDATE github_app_creations SET code_hash = $2, claimed_at = now()
             WHERE state_hash = $1 AND finished_at IS NULL
               AND (code_hash IS NULL OR code_hash = $2)
               AND (claimed_at IS NULL OR claimed_at < now() - make_interval(secs => $3))",
        )
        .bind(state)
        .bind(hash(code))
        .bind(f64::from(CLAIM_SECONDS))
        .execute(pool)
        .await?;
        if claimed.rows_affected() == 0 {
            let is_same: Option<bool> = sqlx::query_scalar(
                "SELECT code_hash = $2 FROM github_app_creations WHERE state_hash = $1",
            )
            .bind(state)
            .bind(hash(code))
            .fetch_optional(pool)
            .await?;
            let is_same = is_same.unwrap_or_default();
            return Ok(if is_same {
                Arrival::Busy
            } else {
                Arrival::Unknown
            });
        }
        let arrival = self.fetch_and_save(&creation, state, code).await;
        let is_open = matches!(arrival, Ok(Arrival::NoAnswer));
        let settle = if is_open {
            "UPDATE github_app_creations SET claimed_at = NULL WHERE state_hash = $1"
        } else {
            "UPDATE github_app_creations SET finished_at = now()
             WHERE state_hash = $1 AND finished_at IS NULL"
        };
        sqlx::query(settle).bind(state).execute(pool).await?;
        arrival
    }

    async fn fetch_and_save(
        &self,
        creation: &CreationRow,
        state: [u8; 32],
        code: &str,
    ) -> Result<Arrival> {
        let current = self.saved_app().await?.map(|app| app.client_id);
        if self.is_from_env() || current != creation.replaces {
            return Ok(Arrival::Overtaken);
        }
        let created = match fetch_created_app(self.0.urls.api(), code).await {
            Ok(created) => created,
            Err(error) => {
                let is_transient = error.is_transient();
                tracing::warn!(%error, "could not fetch the new GitHub App");
                return Ok(if is_transient {
                    Arrival::NoAnswer
                } else {
                    Arrival::Refused
                });
            }
        };
        let address = creation.address.as_deref().map(public_address).transpose();
        let Ok(address) = address else {
            return Ok(Arrival::Unusable);
        };
        let new = match self.usable(created, address).await {
            Ok(new) => new,
            Err(error) => {
                tracing::warn!(%error, "the new GitHub App cannot be used");
                return Ok(Arrival::Unusable);
            }
        };
        let is_saved = self
            .save(&new, creation.replaces.as_deref(), Some(state))
            .await?;
        Ok(if is_saved {
            Arrival::Connected
        } else {
            Arrival::Overtaken
        })
    }

    /// Makes sure that the App has a webhook secret, which GitHub may leave out.
    async fn usable(
        &self,
        created: CreatedApp,
        address: Option<PublicUrl>,
    ) -> Result<NewApp, GitHubError> {
        let CreatedApp {
            info,
            private_key,
            webhook_secret,
        } = created;
        let client = GitHubApp::new(self.0.urls.api(), &info.client_id, &private_key)?;
        let given = webhook_secret.filter(|secret| !secret.expose_secret().trim().is_empty());
        let webhook_secret = match given {
            Some(secret) => secret,
            None => {
                let secret = random_secret().expect("the system has random numbers");
                let secret = SecretString::from(secret);
                let url = address
                    .as_ref()
                    .map(|address| format!("{}{WEBHOOK_PATH}", address.as_str()));
                let is_set = client.set_webhook(url.as_deref(), &secret).await;
                // A webhook that is off is no reason to give up the App.
                if let Err(error) = is_set {
                    if url.is_some() {
                        return Err(error);
                    }
                    tracing::warn!(%error, "could not set the secret of the webhook that is off");
                }
                secret
            }
        };
        Ok(NewApp {
            identity: Identity::from(&info),
            client_id: info.client_id,
            private_key,
            webhook_secret,
            address,
        })
    }

    /// Asks GitHub whether the values fit together, and saves them only then.
    pub async fn connect_own(
        &self,
        own: OwnApp,
        replaces: Option<&str>,
    ) -> Result<Result<(), OwnProblem>> {
        let api = self.0.urls.api();
        let Ok(client) = GitHubApp::new(api, own.client_id.trim(), &own.private_key) else {
            return Ok(Err(OwnProblem::NotAKey));
        };
        let ask = async {
            let info = client.info().await?;
            // Only to show the address and to find it again. GitHub never tells the secret.
            let url = client.webhook_url().await;
            Ok::<_, GitHubError>((info, url))
        };
        let (info, url) = match tokio::time::timeout(CHECK_TIME, ask).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => {
                let is_transient = error.is_transient();
                tracing::warn!(%error, "could not check a GitHub App");
                return Ok(Err(if is_transient {
                    OwnProblem::NoAnswer
                } else {
                    OwnProblem::Refused
                }));
            }
            Err(_) => return Ok(Err(OwnProblem::NoAnswer)),
        };
        let lacks = info.lacks();
        if !lacks.is_empty() {
            return Ok(Err(OwnProblem::Lacks(lacks)));
        }
        let address = match url {
            Ok(url) => {
                let url = url.as_deref();
                let address = url.and_then(|url| url.strip_suffix(WEBHOOK_PATH));
                address.and_then(|address| public_address(address).ok())
            }
            Err(error) => {
                tracing::warn!(%error, "could not read the address of the webhook");
                // For the same App, the saved one is as good as before.
                let is_same = self.saved_client_id().as_ref() == Some(&info.client_id);
                self.state().address.filter(|_| is_same)
            }
        };
        let new = NewApp {
            identity: Identity::from(&info),
            address,
            client_id: info.client_id,
            private_key: own.private_key,
            webhook_secret: own.webhook_secret,
        };
        let is_saved = self.save(&new, replaces, None).await?;
        Ok(if is_saved {
            Ok(())
        } else {
            Err(OwnProblem::Overtaken)
        })
    }

    /// Returns false when the App in use is not the one that should be replaced.
    async fn save(
        &self,
        new: &NewApp,
        replaces: Option<&str>,
        creation: Option<[u8; 32]>,
    ) -> Result<bool> {
        let mut tries = 1;
        let is_saved = loop {
            match self.try_to_save(new, replaces, creation).await {
                Err(error) if tries < SAVE_TRIES => {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "could not save the GitHub App"
                    );
                    tokio::time::sleep(SAVE_DELAY * tries).await;
                    tries += 1;
                }
                result => break result?,
            }
        };
        if is_saved {
            tracing::info!(app = new.identity.name, "GitHub App connected");
            self.outdate_overview();
            self.reload().await?;
            self.look_for_changes();
        }
        Ok(is_saved)
    }

    /// Writes everything together, so that there is never half an App.
    async fn try_to_save(
        &self,
        new: &NewApp,
        replaces: Option<&str>,
        creation: Option<[u8; 32]>,
    ) -> Result<bool> {
        let vault = self.0.vault.as_ref();
        let vault = vault.context("there is no KNIGHTSABER_SECRET_KEY to encrypt the App with")?;
        let seal = |kind, secret| vault.seal_app(kind, &new.client_id, secret);
        let Identity {
            name,
            slug,
            owner,
            owned_by_organization,
        } = &new.identity;
        let mut transaction = self.0.pool.begin().await?;
        sqlx::query("LOCK TABLE github_app IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        let current: Option<(String, Vec<u8>, Vec<u8>)> =
            sqlx::query_as("SELECT client_id, private_key, webhook_secret FROM github_app")
                .fetch_optional(&mut *transaction)
                .await?;
        // An earlier try may have been saved without its answer getting through. The keys of a new
        // App are told only once, but anyone can have entered others for one that exists.
        let has = |kind, sealed: &[u8], secret: &SecretString| {
            let saved = vault.open_app(kind, &new.client_id, sealed);
            saved.is_ok_and(|saved| saved.expose_secret() == secret.expose_secret())
        };
        let is_overtaken = current.as_ref().map(|(id, ..)| id.as_str()) != replaces;
        let is_there = current.is_some_and(|(id, private_key, webhook_secret)| {
            id == new.client_id
                && (creation.is_some()
                    || is_overtaken
                        && has(AppSecret::PrivateKey, &private_key, &new.private_key)
                        && has(
                            AppSecret::WebhookSecret,
                            &webhook_secret,
                            &new.webhook_secret,
                        ))
        });
        if is_overtaken || is_there {
            return Ok(is_there);
        }
        sqlx::query(
            "INSERT INTO github_app (client_id, slug, name, owner, owned_by_organization,
                                     private_key, webhook_secret)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (is_only) DO UPDATE
             SET client_id = excluded.client_id, slug = excluded.slug, name = excluded.name,
                 owner = excluded.owner, owned_by_organization = excluded.owned_by_organization,
                 private_key = excluded.private_key, webhook_secret = excluded.webhook_secret,
                 connected_at = now(),
                 waits_for_install = github_app.client_id <> excluded.client_id
                                     OR github_app.waits_for_install",
        )
        .bind(&new.client_id)
        .bind(slug)
        .bind(name)
        .bind(owner)
        .bind(owned_by_organization)
        .bind(seal(AppSecret::PrivateKey, &new.private_key))
        .bind(seal(AppSecret::WebhookSecret, &new.webhook_secret))
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE server_setup SET address = $1")
            .bind(new.address.as_ref().map(PublicUrl::as_str))
            .execute(&mut *transaction)
            .await?;
        // The account that an App belongs to needs no further question.
        if let Some(owner) = owner {
            allow(&mut *transaction, owner).await?;
        }
        if let Some(state) = creation {
            sqlx::query(
                "UPDATE github_app_creations SET finished_at = now() WHERE state_hash = $1",
            )
            .bind(state)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }
}

pub(super) async fn allow(database: impl PgExecutor<'_>, account: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO allowed_accounts (name) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(account.to_lowercase())
        .execute(database)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::PgPool;

    use super::super::GitHubUrls;
    use super::*;
    use crate::vault::Vault;

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_second_try_finds_what_the_first_one_has_saved(pool: PgPool) {
        let vault = Vault::new(&"a".repeat(32).into()).unwrap();
        let urls = GitHubUrls::parse("http://127.0.0.1:9", "https://github.com").unwrap();
        let link = GitHubLink::load(pool, Some(vault), urls, None, None, Arc::default());
        let link = link.await.unwrap();
        let app = |webhook_secret: &str| NewApp {
            client_id: "Iv1.a".into(),
            identity: Identity {
                name: "Mine".into(),
                slug: "mine".into(),
                owner: None,
                owned_by_organization: false,
            },
            private_key: "key".into(),
            webhook_secret: webhook_secret.into(),
            address: None,
        };
        for (secret, is_saved) in [("hush", true), ("hush", true), ("another", false)] {
            let saved = link.try_to_save(&app(secret), None, None).await.unwrap();
            assert_eq!(saved, is_saved, "{secret}");
        }
    }
}

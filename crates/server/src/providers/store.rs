use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use knightsaber_llm::{
    CallProblem, CallRecord, Connection, GatewayKind, HttpClient, ListedModel, Price,
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor, PgPool};

use super::env::{EnvKeys, key_end};
use super::retention::{Promise, Promises};
use super::{KeySource, Model, Provider, ProviderLimits, ProviderRow};
use crate::settings::{ModelChoice, Settings};
use crate::vault::Vault;

const MODEL_COLUMNS: &str = "id, name, context, max_output, can_think, listed_price, own_price,
    is_on, is_listed, is_refused";
/// A month never has more days, so this limit changes nothing for a server that had none.
const DAYS_IN_MONTH: f64 = 31.0;

/// Stores the providers and adds those of the environment.
#[derive(Debug, Clone)]
pub(crate) struct Providers {
    pub(super) pool: PgPool,
    pub(super) http: HttpClient,
    env: Arc<EnvKeys>,
    /// Missing without `KNIGHTSABER_SECRET_KEY`. Then no key can be saved.
    vault: Option<Vault>,
    promises: Arc<Promises>,
}

/// What came of switching a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switched {
    Done,
    NoPrice,
    Unknown,
}

impl Providers {
    pub fn new(pool: PgPool, http: HttpClient, env: EnvKeys, vault: Option<Vault>) -> Self {
        Self {
            pool,
            http,
            env: Arc::new(env),
            vault,
            promises: Arc::default(),
        }
    }

    pub fn can_save_keys(&self) -> bool {
        self.vault.is_some()
    }

    pub fn is_in_env(&self, kind: GatewayKind) -> bool {
        self.env.connection(kind).is_some()
    }

    /// Adds the providers of the environment that are new, and switches on the models that the steps
    /// already use, so that everything goes on as before.
    pub async fn take_over(&self, settings: &Settings) -> sqlx::Result<()> {
        for kind in self.env.kinds() {
            let daily_usd = settings.limits.daily_usd;
            sqlx::query(
                "INSERT INTO providers (id, day_usd, month_usd) VALUES ($1, $2, $3)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(kind.id())
            .bind(daily_usd)
            .bind(daily_usd * DAYS_IN_MONTH)
            .execute(&self.pool)
            .await?;
            // Without a price they count at the cautious one until a list has arrived.
            sqlx::query(
                "INSERT INTO provider_models (provider, id, name, is_on)
                 SELECT DISTINCT $1, id, id, true FROM unnest($2::text[]) AS id
                 ON CONFLICT (provider, id) DO UPDATE SET is_on = true",
            )
            .bind(kind.id())
            .bind(settings.used_models(kind).collect::<Vec<_>>())
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Lists the connected providers in their usual order, each with the models that are on.
    pub async fn list(&self) -> Result<Vec<Provider>> {
        let rows: Vec<ProviderRow> = sqlx::query_as(
            "SELECT *, (SELECT count(*) FROM provider_models WHERE provider = providers.id)
                 AS model_count
             FROM providers",
        )
        .fetch_all(&self.pool)
        .await?;
        #[derive(sqlx::FromRow)]
        struct ModelOf {
            provider: String,
            #[sqlx(flatten)]
            model: Model,
        }
        let models: Vec<ModelOf> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT provider, {MODEL_COLUMNS} FROM provider_models WHERE is_on
             ORDER BY lower(name), id"
        )))
        .fetch_all(&self.pool)
        .await?;
        let mut models_of: BTreeMap<String, Vec<Model>> = BTreeMap::new();
        for ModelOf { provider, model } in models {
            models_of.entry(provider).or_default().push(model);
        }
        let mut found: Vec<Provider> = rows
            .into_iter()
            .filter_map(|row| {
                let models = models_of.remove(&row.id).unwrap_or_default();
                self.provider(row, models)
            })
            .collect();
        found.sort_by_key(|provider| provider.kind);
        let settings = Promises::settings(&self.pool).await?;
        for provider in &mut found {
            // Nobody else is ever called.
            if provider.is_on
                && let Some(connection) = &provider.connection
            {
                let promise =
                    self.promises
                        .of(&self.http, &settings, connection, &provider.key_end);
                provider.promise = promise.await;
            }
        }
        Ok(found)
    }

    /// Tells which of these models are on, for every page. It does not ask what a provider promises,
    /// and does not open its key.
    pub async fn models_on(
        &self,
        choices: impl IntoIterator<Item = &ModelChoice>,
    ) -> Result<Vec<ModelChoice>> {
        let (providers, models): (Vec<&str>, Vec<&str>) = choices
            .into_iter()
            .map(|choice| (choice.provider().id(), choice.model()))
            .unzip();
        let on: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT p.id, m.id, p.is_saved
             FROM providers AS p JOIN provider_models AS m ON m.provider = p.id
             WHERE p.is_on AND m.is_on
               AND (p.id, m.id) IN (SELECT * FROM unnest($1::text[], $2::text[]))",
        )
        .bind(providers)
        .bind(models)
        .fetch_all(&self.pool)
        .await?;
        let on = on.into_iter().filter_map(|(provider, model, is_saved)| {
            let kind = GatewayKind::from_id(&provider)?;
            let has_key = is_saved || self.env.connection(kind).is_some();
            ModelChoice::new(kind, &model).ok().filter(|_| has_key)
        });
        Ok(on.collect())
    }

    pub async fn find(&self, kind: GatewayKind) -> Result<Option<Provider>> {
        let mut all = self.list().await?.into_iter();
        Ok(all.find(|provider| provider.kind == kind))
    }

    /// Returns `None` for one that lost its key in the environment.
    fn provider(&self, row: ProviderRow, models: Vec<Model>) -> Option<Provider> {
        let kind = GatewayKind::from_id(&row.id)?;
        let from_env = || {
            let connection = self.env.connection(kind)?;
            let end = connection.api_key.as_ref().map(key_end).unwrap_or_default();
            Some((KeySource::Env, Some(connection), end))
        };
        let (source, connection, key_end) = if row.is_saved {
            let end = row.key_end.unwrap_or_default();
            let connect = |api_key| Connection {
                kind,
                // The key of an own server belongs to the address that was entered with it.
                base_url: row.address.unwrap_or_else(|| self.env.base_url(kind)),
                api_key,
            };
            match row.api_key {
                None => (KeySource::NotNeeded, Some(connect(None)), end),
                Some(sealed) => {
                    let key = self.vault.as_ref().map(|vault| vault.open(kind, &sealed));
                    match key {
                        Some(Ok(key)) => (KeySource::Saved, Some(connect(Some(key))), end),
                        Some(Err(_)) | None => {
                            from_env().unwrap_or((KeySource::Unreadable, None, end))
                        }
                    }
                }
            }
        } else {
            from_env()?
        };
        Some(Provider {
            kind,
            source,
            connection,
            key_end,
            is_on: row.is_on,
            limits: ProviderLimits {
                day_usd: row.day_usd,
                month_usd: row.month_usd,
                waits: row.waits_at_limit,
            },
            accepted_at: row.accepted_at,
            problem: row.problem.map(|problem| problem.0),
            listed_at: row.listed_at,
            model_count: row.model_count,
            models,
            promise: Promise::NotOffered,
        })
    }

    /// Lets the next list ask a provider again what it promises about data.
    pub async fn ask_again(&self, kind: GatewayKind) {
        self.promises.forget(kind).await;
    }

    /// How to reach a provider with a key that is not saved yet.
    pub fn connection(
        &self,
        kind: GatewayKind,
        api_key: Option<SecretString>,
        address: Option<String>,
    ) -> Connection {
        Connection {
            kind,
            base_url: address.unwrap_or_else(|| self.env.base_url(kind)),
            api_key,
        }
    }

    /// Saves a connection that has just been tested. Limits and models of an earlier one stay.
    pub async fn save(&self, connection: &Connection) -> Result<()> {
        let kind = connection.kind;
        let sealed = match (&connection.api_key, &self.vault) {
            (None, _) => None,
            (Some(key), Some(vault)) => Some(vault.seal(kind, key)),
            (Some(_), None) => {
                anyhow::bail!("there is no KNIGHTSABER_SECRET_KEY to encrypt a key with")
            }
        };
        let address = (kind == GatewayKind::OwnServer).then_some(&connection.base_url);
        sqlx::query(
            "INSERT INTO providers (id, address, api_key, key_end, is_saved)
             VALUES ($1, $2, $3, $4, true)
             ON CONFLICT (id) DO UPDATE
             SET address = $2, api_key = $3, key_end = $4, is_saved = true, is_on = true,
                 problem = NULL",
        )
        .bind(kind.id())
        .bind(address)
        .bind(sealed)
        .bind(connection.api_key.as_ref().map(key_end))
        .execute(&self.pool)
        .await?;
        // What the old key was not allowed to use may be open to this one.
        sqlx::query("UPDATE provider_models SET is_refused = false WHERE provider = $1")
            .bind(kind.id())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes a saved key. A provider that is also in the environment goes on with that key, and any
    /// other is gone with its models and limits.
    pub async fn remove(
        &self,
        database: impl PgExecutor<'_>,
        kind: GatewayKind,
    ) -> sqlx::Result<()> {
        let query = if self.is_in_env(kind) {
            // What the saved key was not allowed to use may be open to the other one.
            "WITH allowed AS (
                 UPDATE provider_models SET is_refused = false WHERE provider = $1
             )
             UPDATE providers
             SET address = NULL, api_key = NULL, key_end = NULL, is_saved = false, problem = NULL,
                 accepted_at = NULL
             WHERE id = $1"
        } else {
            "DELETE FROM providers WHERE id = $1"
        };
        sqlx::query(query).bind(kind.id()).execute(database).await?;
        Ok(())
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn switch(
        &self,
        database: impl PgExecutor<'_>,
        kind: GatewayKind,
        is_on: bool,
    ) -> sqlx::Result<()> {
        sqlx::query("UPDATE providers SET is_on = $2 WHERE id = $1")
            .bind(kind.id())
            .bind(is_on)
            .execute(database)
            .await?;
        Ok(())
    }

    pub async fn set_limits(&self, kind: GatewayKind, limits: ProviderLimits) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE providers SET day_usd = $2, month_usd = $3, waits_at_limit = $4 WHERE id = $1",
        )
        .bind(kind.id())
        .bind(limits.day_usd)
        .bind(limits.month_usd)
        .bind(limits.waits)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether calls still go this way, and keeps it so until the transaction ends. An answer to a key
    /// or an address that was replaced meanwhile says nothing about the new one.
    async fn is_current(
        &self,
        database: &mut PgConnection,
        asked: &Connection,
    ) -> sqlx::Result<bool> {
        let row: Option<ProviderRow> = sqlx::query_as(
            "SELECT *, 0::int8 AS model_count FROM providers WHERE id = $1 FOR UPDATE",
        )
        .bind(asked.kind.id())
        .fetch_optional(database)
        .await?;
        let provider = row.and_then(|row| self.provider(row, Vec::new()));
        let key = |connection: &Connection| {
            let key = connection.api_key.as_ref();
            key.map(|key| key.expose_secret().to_owned())
        };
        Ok(provider
            .and_then(|provider| provider.connection)
            .is_some_and(|now| now.base_url == asked.base_url && key(&now) == key(asked)))
    }

    /// Notes what a provider said to a key. Other failures say nothing about the key.
    pub async fn note_key(
        &self,
        asked: &Connection,
        problem: Option<CallProblem>,
    ) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        if self.is_current(&mut transaction, asked).await? {
            note(&mut transaction, asked.kind, problem).await?;
        }
        transaction.commit().await
    }

    /// Lists all models of a provider by name.
    pub async fn models(&self, kind: GatewayKind) -> sqlx::Result<Vec<Model>> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {MODEL_COLUMNS} FROM provider_models WHERE provider = $1
             ORDER BY lower(name), id"
        )))
        .bind(kind.id())
        .fetch_all(&self.pool)
        .await
    }

    /// Takes over a new list. What someone chose stays, also for models that are no longer listed.
    pub async fn save_models(
        &self,
        asked: &Connection,
        models: &[ListedModel],
    ) -> sqlx::Result<()> {
        let kind = asked.kind;
        let rows = models.iter().map(|model| {
            json!({
                "id": model.id, "name": model.name, "context": model.context,
                "max_output": model.max_output, "can_think": model.can_think.unwrap_or(false),
                "listed_price": model.price,
            })
        });
        let rows = Json(rows.collect::<Vec<_>>());
        let mut transaction = self.pool.begin().await?;
        // It also locks the provider, so that two servers never mix their lists.
        if !self.is_current(&mut transaction, asked).await? {
            return Ok(());
        }
        sqlx::query("UPDATE providers SET listed_at = now() WHERE id = $1")
            .bind(kind.id())
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "DELETE FROM provider_models
             WHERE provider = $1 AND NOT is_on AND own_price IS NULL
               AND id NOT IN (SELECT item ->> 'id' FROM jsonb_array_elements($2) AS item)",
        )
        .bind(kind.id())
        .bind(&rows)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE provider_models SET is_listed = false WHERE provider = $1")
            .bind(kind.id())
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT INTO provider_models
                 (provider, id, name, context, max_output, can_think, listed_price)
             SELECT DISTINCT ON (id) $1, id, name, context, max_output, can_think,
                    NULLIF(listed_price, 'null')
             FROM jsonb_to_recordset($2) AS item
                 (id text, name text, context bigint, max_output bigint, can_think boolean,
                  listed_price jsonb)
             WHERE EXISTS (SELECT FROM providers WHERE providers.id = $1)
             ON CONFLICT (provider, id) DO UPDATE
             SET name = excluded.name, context = excluded.context,
                 max_output = excluded.max_output, can_think = excluded.can_think,
                 -- A price that is gone from the list is still the best guess.
                 listed_price = COALESCE(excluded.listed_price, provider_models.listed_price),
                 is_listed = true",
        )
        .bind(kind.id())
        .bind(&rows)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }

    /// A model without a price cannot be switched on, because no limit would hold it.
    pub async fn switch_model(
        &self,
        database: impl PgExecutor<'_>,
        kind: GatewayKind,
        model: &str,
        is_on: bool,
    ) -> sqlx::Result<Switched> {
        let has_price: Option<bool> = sqlx::query_scalar(
            "UPDATE provider_models
             SET is_on = $3 AND COALESCE(own_price, listed_price) IS NOT NULL
             WHERE provider = $1 AND id = $2
             RETURNING COALESCE(own_price, listed_price) IS NOT NULL",
        )
        .bind(kind.id())
        .bind(model)
        .bind(is_on)
        .fetch_optional(database)
        .await?;
        Ok(match has_price {
            None => Switched::Unknown,
            Some(false) if is_on => Switched::NoPrice,
            Some(_) => Switched::Done,
        })
    }

    /// Switches on exactly these models, as far as they have a price, and those that `used` names.
    pub async fn choose_models(
        &self,
        kind: GatewayKind,
        chosen: &[String],
        used: &[&str],
    ) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE provider_models
             SET is_on = is_on AND id = ANY($3)
                      OR id = ANY($2) AND COALESCE(own_price, listed_price) IS NOT NULL
             WHERE provider = $1",
        )
        .bind(kind.id())
        .bind(chosen)
        .bind(used)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Without a price, what the provider or the catalog says counts again.
    pub async fn set_price(
        &self,
        kind: GatewayKind,
        model: &str,
        price: Option<&Price>,
    ) -> sqlx::Result<()> {
        sqlx::query("UPDATE provider_models SET own_price = $3 WHERE provider = $1 AND id = $2")
            .bind(kind.id())
            .bind(model)
            .bind(price.map(Json))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Learns from a call whether keys and models still work. It follows every call, so it writes
    /// nothing when nothing changes.
    pub async fn learn_from(&self, call: &CallRecord, asked: &[Connection]) -> Result<()> {
        for share in call.shares.iter().filter(|share| share.turns > 0) {
            let kind = share.gateway;
            let Some(asked) = asked.iter().find(|connection| connection.kind == kind) else {
                continue;
            };
            let is_refused = match share.problem {
                Some(CallProblem::ModelUnavailable) => Some(true),
                None => Some(false),
                // It says nothing about the model.
                Some(_) => None,
            };
            let is_known: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM providers
                     WHERE id = $1 AND problem IS NOT DISTINCT FROM $2 AND accepted_at IS NOT NULL)
                 AND NOT EXISTS (SELECT FROM provider_models
                     WHERE provider = $1 AND id = $3 AND is_refused <> $4)",
            )
            .bind(kind.id())
            .bind(share.problem.map(CallProblem::name))
            .bind(&share.model)
            .bind(is_refused)
            .fetch_one(&self.pool)
            .await?;
            if is_known {
                continue;
            }
            let mut transaction = self.pool.begin().await?;
            if self.is_current(&mut transaction, asked).await? {
                note(&mut transaction, kind, share.problem).await?;
                sqlx::query(
                    "UPDATE provider_models SET is_refused = $3
                     WHERE provider = $1 AND id = $2 AND is_refused <> $3",
                )
                .bind(kind.id())
                .bind(&share.model)
                .bind(is_refused)
                .execute(&mut *transaction)
                .await
                .context("could not note whether a model works")?;
            }
            transaction.commit().await?;
        }
        Ok(())
    }
}

async fn note(
    database: &mut PgConnection,
    kind: GatewayKind,
    problem: Option<CallProblem>,
) -> sqlx::Result<()> {
    if !matches!(
        problem,
        None | Some(CallProblem::KeyRefused | CallProblem::OutOfCredit)
    ) {
        return Ok(());
    }
    sqlx::query(
        "UPDATE providers
         SET problem = $2, accepted_at = CASE WHEN $2 IS NULL THEN now() ELSE accepted_at END
         WHERE id = $1",
    )
    .bind(kind.id())
    .bind(problem.map(CallProblem::name))
    .execute(database)
    .await?;
    Ok(())
}

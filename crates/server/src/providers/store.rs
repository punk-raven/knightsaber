use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use knightsaber_llm::{
    CallProblem, CallRecord, Connection, GatewayKind, HttpClient, KeyHeader, ListedModel,
    OwnServer, Price,
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor, PgPool};

use super::env::{EnvKeys, key_end};
use super::names::Names;
use super::retention::{Promise, Promises};
use super::{KeySource, Model, Provider, ProviderLimits, ProviderRow};
use crate::settings::{ModelChoice, Settings};
use crate::vault::Vault;

const MODEL_COLUMNS: &str = "id, name, context, max_output, can_think, listed_price, own_price,
    is_on, is_listed, is_by_hand, is_refused";
/// A month never has more days, so this limit changes nothing for a server that had none.
const DAYS_IN_MONTH: f64 = 31.0;

/// The part of a limit that is left.
fn left(spent_usd: f64, limit_usd: f64) -> f64 {
    if limit_usd > 0.0 {
        (1.0 - spent_usd / limit_usd).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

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
            "SELECT providers.*,
                 (SELECT count(*) FROM provider_models WHERE provider = providers.id)
                     AS model_count,
                 held.usd + COALESCE(spent.today, 0) AS spent_today,
                 held.usd + COALESCE(spent.month, 0) AS spent_month
             FROM providers,
                 LATERAL (SELECT COALESCE(sum(usd), 0) AS usd FROM reservations
                          WHERE gateway = providers.id) AS held,
                 LATERAL (SELECT sum(usd) FILTER (WHERE day = utc_today()) AS today,
                                 sum(usd) AS month
                          FROM spending
                          WHERE gateway = providers.id
                            AND day >= date_trunc('month', utc_today())::date) AS spent",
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
        let names = Names::load(&self.pool).await?;
        let mut found: Vec<Provider> = rows
            .into_iter()
            .filter_map(|row| {
                let models = models_of.remove(&row.id).unwrap_or_default();
                self.provider(row, models, &names)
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
        let (providers, models): (Vec<_>, Vec<_>) = choices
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
    fn provider(&self, row: ProviderRow, models: Vec<Model>, names: &Names) -> Option<Provider> {
        let kind = GatewayKind::from_id(&row.id)?;
        let from_env = || {
            let connection = self.env.connection(kind)?;
            let end = connection.api_key.as_ref().map(key_end).unwrap_or_default();
            Some((KeySource::Env, Some(connection), end))
        };
        let (source, connection, key_end) = if row.is_saved {
            let end = row.key_end.unwrap_or_default();
            let key_header = row.key_header.as_deref();
            let key_header = key_header.and_then(|name| KeyHeader::parse(name).ok());
            let connect = |api_key| Connection {
                key_header,
                // The key of an own server belongs to the address that was entered with it.
                ..self.connection(kind, api_key, row.address)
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
        let connection = connection.map(|connection| Connection {
            name: names.own(kind).cloned(),
            ..connection
        });
        Some(Provider {
            kind,
            name: names.of(kind).into_owned(),
            source,
            connection,
            key_end,
            is_on: row.is_on,
            limits: ProviderLimits {
                day_usd: row.day_usd,
                month_usd: row.month_usd,
                waits: row.waits_at_limit,
            },
            room: left(row.spent_today, row.day_usd).min(left(row.spent_month, row.month_usd)),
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
        let address = address.unwrap_or_else(|| self.env.base_url(kind));
        Connection::new(kind, address, api_key)
    }

    /// Gives a new own server its number, which no other one ever had.
    pub async fn number_server(&self, name: &str) -> Result<GatewayKind> {
        let number: i32 =
            sqlx::query_scalar("INSERT INTO own_servers (name) VALUES ($1) RETURNING number")
                .bind(name)
                .fetch_one(&self.pool)
                .await?;
        let server = u32::try_from(number).ok().and_then(OwnServer::new);
        let server = server.context("the number of a server is not positive")?;
        Ok(GatewayKind::OwnServer(server))
    }

    /// Changes what an own server is called. Every other provider keeps its name.
    pub async fn rename(&self, kind: GatewayKind, name: &str) -> sqlx::Result<()> {
        let Some(number) = Names::number(kind) else {
            return Ok(());
        };
        sqlx::query(
            "INSERT INTO own_servers (number, name) VALUES ($1, $2)
             ON CONFLICT (number) DO UPDATE SET name = excluded.name",
        )
        .bind(number)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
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
        let address = kind.is_own_server().then_some(&connection.base_url);
        let key_header = connection.key_header.as_ref().map(KeyHeader::as_str);
        sqlx::query(
            "INSERT INTO providers (id, address, api_key, key_end, key_header, is_saved)
             VALUES ($1, $2, $3, $4, $5, true)
             ON CONFLICT (id) DO UPDATE
             SET address = $2, api_key = $3, key_end = $4, key_header = $5, is_saved = true,
                 is_on = true, problem = NULL",
        )
        .bind(kind.id())
        .bind(address)
        .bind(sealed)
        .bind(connection.api_key.as_ref().map(key_end))
        .bind(key_header)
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
             SET address = NULL, api_key = NULL, key_end = NULL, key_header = NULL,
                 is_saved = false, problem = NULL, accepted_at = NULL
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
            "SELECT *, 0::int8 AS model_count, 0::float8 AS spent_today, 0::float8 AS spent_month
             FROM providers WHERE id = $1 FOR UPDATE",
        )
        .bind(asked.kind.id())
        .fetch_optional(database)
        .await?;
        let provider = row.and_then(|row| self.provider(row, Vec::new(), &Names::default()));
        let key = |connection: &Connection| {
            let key = connection.api_key.as_ref();
            key.map(|key| key.expose_secret().to_owned())
        };
        Ok(provider
            .and_then(|provider| provider.connection)
            .is_some_and(|now| {
                now.base_url == asked.base_url
                    && now.key_header == asked.key_header
                    && key(&now) == key(asked)
            }))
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
             WHERE provider = $1 AND NOT is_on AND own_price IS NULL AND NOT is_by_hand
               AND id NOT IN (SELECT item ->> 'id' FROM jsonb_array_elements($2) AS item)",
        )
        .bind(kind.id())
        .bind(&rows)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE provider_models SET is_listed = is_by_hand WHERE provider = $1")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIGRATIONS;
    use crate::settings::{SettingsStore, StepModels, store};

    /// Until 0033 there was only one, and nobody could give it a name.
    #[sqlx::test(migrations = false)]
    async fn the_only_own_server_from_before_goes_on_with_its_key_and_models(pool: PgPool) {
        MIGRATIONS.run_to(32, &pool).await.unwrap();
        let own = GatewayKind::OwnServer(OwnServer::FIRST);
        let vault = Vault::new(&"0123456789abcdef0123456789abcdef".into()).unwrap();
        sqlx::query(
            "INSERT INTO providers (id, address, api_key, key_end, is_saved, day_usd)
             VALUES ('own_server', 'http://localhost:8000/v1', $1, 'wxyz', true, 7)",
        )
        .bind(vault.seal(own, &"the-old-key".into()))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO provider_models (provider, id, name, is_on)
             VALUES ('own_server', 'coder', 'Coder', true)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let step = knightsaber_llm::CallStep::Find;
        let first = ModelChoice::new(own, "coder").unwrap();
        let mut settings = Settings::default();
        settings.share_models(step, StepModels::try_from((first, None)).unwrap());
        assert!(
            json!(settings)
                .to_string()
                .contains(r#"["own_server","coder"]"#)
        );
        store(&pool, &settings).await.unwrap();
        MIGRATIONS.run(&pool).await.unwrap();

        let http = HttpClient::new().unwrap();
        let providers = Providers::new(pool.clone(), http, EnvKeys::default(), Some(vault));
        let all = providers.list().await.unwrap();
        let [old] = &all[..] else { panic!("{all:?}") };
        assert_eq!((old.kind, old.name.as_str()), (own, "Your own server"));
        assert_eq!(old.source, KeySource::Saved);
        assert!((old.limits.day_usd - 7.0).abs() < f64::EPSILON);
        let connection = old.connection.as_ref().unwrap();
        let key = connection.api_key.as_ref().unwrap();
        assert_eq!(key.expose_secret(), "the-old-key");
        assert_eq!(connection.base_url, "http://localhost:8000/v1");
        assert_eq!(connection.key_header, None);

        let settings = SettingsStore::new(pool).load().await.unwrap();
        let gateways = settings.gateways(step, &all).unwrap();
        assert_eq!(gateways[0].model, "coder");
        assert_eq!(gateways[0].connection.kind, own);

        // A new one never gets the number of the old one.
        let next = providers.number_server("Laptop").await.unwrap();
        assert_eq!(next.id(), "own_server_2");
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn the_tighter_limit_says_how_much_room_a_provider_has(pool: PgPool) {
        sqlx::raw_sql(
            "INSERT INTO providers (id, address, is_saved, day_usd, month_usd) VALUES
                 ('groq', '', true, 10, 100), ('mistral', '', true, 10, 100),
                 ('deep_infra', '', true, 10, 100);
             INSERT INTO spending (day, gateway, model, usd, estimated_usd) VALUES
                 (utc_today(), 'groq', 'coder', 1, 0), (utc_today(), 'groq', 'other', 1, 0),
                 (utc_today() - 40, 'groq', 'coder', 90, 0),
                 (utc_today(), 'mistral', 'coder', 500, 0);
             INSERT INTO reservations (gateway, model, usd) VALUES ('groq', 'coder', 3)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let http = HttpClient::new().unwrap();
        let providers = Providers::new(pool.clone(), http, EnvKeys::default(), None);
        let list = providers.list().await.unwrap();
        let room = |kind| list.iter().find(|it| it.kind == kind).unwrap().room;
        assert!((room(GatewayKind::Groq) - 0.5).abs() < 1e-9);
        assert!(room(GatewayKind::Mistral).abs() < 1e-9);
        assert!((room(GatewayKind::DeepInfra) - 1.0).abs() < 1e-9);

        sqlx::query("UPDATE providers SET month_usd = 6.25 WHERE id = 'groq'")
            .execute(&pool)
            .await
            .unwrap();
        let list = providers.list().await.unwrap();
        let groq = list.iter().find(|it| it.kind == GatewayKind::Groq).unwrap();
        assert!((groq.room - 0.2).abs() < 1e-9);
    }
}

use std::time::Duration;

use anyhow::Result;
use futures_util::future;
use knightsaber_llm::{Catalog, Connection, GatewayKind, LlmError};
use sqlx::types::Json;

use super::Providers;

const REFRESH_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Keeps the lists of models and prices up to date.
#[derive(Debug, Clone)]
pub(crate) struct Refresher {
    pub providers: Providers,
    /// Where the price catalog is. Without one, only the providers tell prices.
    pub catalog_url: Option<String>,
}

impl Refresher {
    /// Runs until it is dropped, and begins at once.
    pub async fn run(&self) {
        let mut round = tokio::time::interval(REFRESH_EVERY);
        loop {
            round.tick().await;
            if let Err(error) = self.refresh_all().await {
                let error = format!("{error:#}");
                tracing::error!(error, "could not update the lists of models");
            }
        }
    }

    async fn refresh_all(&self) -> Result<()> {
        self.update_catalog().await?;
        let connected = self.providers.list().await?;
        let updates = connected
            .iter()
            .filter_map(|provider| provider.connection.as_ref())
            .map(|connection| async {
                match self.providers.update(connection).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(provider = %connection.kind, %error, "could not update the list of models");
                    }
                    Err(error) => {
                        let error = format!("{error:#}");
                        tracing::error!(error, "could not store a list of models");
                    }
                }
            });
        future::join_all(updates).await;
        Ok(())
    }

    /// Keeps the old copy when there is no new one.
    async fn update_catalog(&self) -> sqlx::Result<()> {
        let Some(url) = &self.catalog_url else {
            return Ok(());
        };
        match self.providers.http.fetch_catalog(url).await {
            Ok(catalog) => self.providers.save_catalog(&catalog).await,
            Err(error) => {
                tracing::warn!(%error, "could not update the prices, using the last ones");
                Ok(())
            }
        }
    }
}

impl Providers {
    /// Tests a connection and notes the answer about the key, if there is one.
    pub async fn check(&self, connection: &Connection) -> sqlx::Result<Result<(), LlmError>> {
        let answer = self.http.check_key(connection).await;
        let problem = answer.as_ref().err().map(LlmError::problem);
        self.note_key(connection.kind, problem).await?;
        Ok(answer)
    }

    /// Asks a connection that is not saved yet whether it takes the key.
    pub async fn try_key(&self, connection: &Connection) -> Result<(), LlmError> {
        self.http.check_key(connection).await
    }

    /// Tests the key and gets the list of models. The outer error is about the database.
    pub async fn update(&self, connection: &Connection) -> Result<Result<(), LlmError>> {
        // A provider without credit still lists its models.
        if let Err(error) = self.check(connection).await?
            && !matches!(error, LlmError::OutOfCredit { .. })
        {
            return Ok(Err(error));
        }
        self.update_models(connection).await
    }

    /// Gets the list of models. The outer error is about the database.
    pub async fn update_models(&self, connection: &Connection) -> Result<Result<(), LlmError>> {
        let models = match self.http.list_models(connection).await {
            Ok(models) => models,
            Err(error) => return Ok(Err(error)),
        };
        let kind: GatewayKind = connection.kind;
        let models = self.catalog().await?.complete(kind, models);
        self.save_models(kind, &models).await?;
        Ok(Ok(()))
    }

    async fn save_catalog(&self, catalog: &Catalog) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO price_catalog (data) VALUES ($1)
             ON CONFLICT (is_only) DO UPDATE SET data = excluded.data, fetched_at = now()",
        )
        .bind(Json(catalog))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns an empty one when none was ever read, or by a version that stored it differently.
    async fn catalog(&self) -> sqlx::Result<Catalog> {
        let stored: Option<Json<serde_json::Value>> =
            sqlx::query_scalar("SELECT data FROM price_catalog")
                .fetch_optional(&self.pool)
                .await?;
        let catalog = stored.map(|Json(data)| serde_json::from_value(data));
        Ok(catalog.and_then(Result::ok).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::HttpClient;
    use serde_json::json;
    use sqlx::PgPool;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::providers::EnvKeys;
    use crate::settings::Settings;

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn prices_come_from_the_catalog_and_outlive_a_failed_update(pool: PgPool) {
        let outside = MockServer::start().await;
        let models = json!({"object": "list", "data": [{"id": "coder"}, {"id": "unknown"}]});
        Mock::given(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(models))
            .mount(&outside)
            .await;
        let catalog = json!({"mistral": {"models": {"coder": {
            "name": "Coder", "structured_output": true, "cost": {"input": 0.4, "output": 2},
        }}}});
        Mock::given(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(catalog))
            .up_to_n_times(1)
            .mount(&outside)
            .await;
        let url = outside.uri();
        let env = EnvKeys::default().with(GatewayKind::Mistral, "key", Some(&url));
        let providers = Providers::new(pool.clone(), HttpClient::new().unwrap(), env, None);
        providers.take_over(&Settings::default()).await.unwrap();
        let refresher = Refresher {
            providers: providers.clone(),
            catalog_url: Some(format!("{url}/api.json")),
        };
        // The second time there is no catalog any more.
        for _ in 0..2 {
            refresher.refresh_all().await.unwrap();
            sqlx::query("DELETE FROM provider_models WHERE id = 'unknown'")
                .execute(&pool)
                .await
                .unwrap();
            let found = providers.models(GatewayKind::Mistral).await.unwrap();
            let [coder] = &found[..] else {
                panic!("{found:?}");
            };
            let rates = coder.price().unwrap().rates;
            assert_eq!(
                (coder.name.as_str(), rates.input, rates.output),
                ("Coder", 0.4, 2.0)
            );
        }
    }
}

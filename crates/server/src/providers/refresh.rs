use std::collections::HashSet;
use std::fmt::Display;
use std::time::Duration;

use anyhow::Result;
use futures_util::future;
use knightsaber_llm::{Catalog, Connection, GatewayKind, LlmError};
use sqlx::types::Json;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::Providers;

const REFRESH_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// What fails is tried again after this time. Every further failure doubles it.
const FIRST_RETRY: Duration = Duration::from_secs(10);
/// Someone may be waiting for prices in the setup when the network comes back.
const LONGEST_RETRY: Duration = Duration::from_secs(10 * 60);

/// Keeps the lists of models and prices up to date.
#[derive(Debug, Clone)]
pub(crate) struct Refresher {
    pub providers: Providers,
    /// Where the price catalog is. Without one, only the providers tell prices.
    pub catalog_url: Option<String>,
}

/// What one daily update has done so far. Only the rest is tried again.
#[derive(Debug, Default)]
struct Round {
    has_catalog: bool,
    /// The providers whose lists need no other try.
    done: HashSet<GatewayKind>,
    is_retry: bool,
}

impl Round {
    /// Only the first failure is a warning. The same ones after it would fill the log.
    fn report(&self, error: &dyn Display, problem: &str) {
        if self.is_retry {
            tracing::debug!(%error, "{problem}");
        } else {
            tracing::warn!(%error, "{problem}, trying again soon");
        }
    }
}

impl Refresher {
    /// Runs until it is dropped, and begins at once. What still fails after a day is tried again in
    /// the next round, so that it never keeps the rest from being updated.
    pub async fn run(&self) {
        loop {
            let next = Instant::now() + REFRESH_EVERY;
            let _ = timeout_at(next, self.finish_round(FIRST_RETRY)).await;
            sleep_until(next).await;
        }
    }

    /// Tries until everything is up to date, with longer and longer breaks.
    async fn finish_round(&self, first_retry: Duration) {
        let mut round = Round::default();
        let mut wait = first_retry;
        loop {
            match self.refresh(&mut round).await {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    round.report(
                        &format!("{error:#}"),
                        "could not update the lists of models",
                    );
                }
            }
            round.is_retry = true;
            tokio::time::sleep(wait).await;
            wait = longer(wait);
        }
        if round.is_retry {
            tracing::info!("the prices and lists of models are up to date again");
        }
    }

    /// Tells whether nothing is left to try again.
    async fn refresh(&self, round: &mut Round) -> Result<bool> {
        if !round.has_catalog && self.update_catalog(round).await? {
            round.has_catalog = true;
            // Lists from before it lack its prices.
            round.done.clear();
        }
        let connected = self.providers.list().await?;
        let open: Vec<_> = connected
            .iter()
            .filter_map(|provider| provider.connection.as_ref())
            .filter(|connection| !round.done.contains(&connection.kind))
            .collect();
        let updates = open.iter().map(|connection| async {
            let is_done = self.update_list(connection, round).await;
            is_done.then_some(connection.kind)
        });
        let done = future::join_all(updates).await;
        let is_done = done.iter().all(Option::is_some);
        round.done.extend(done.into_iter().flatten());
        Ok(is_done && round.has_catalog)
    }

    /// Tells whether another try is needless, also because only a person can help.
    async fn update_list(&self, connection: &Connection, round: &Round) -> bool {
        let kind = connection.kind;
        match self.providers.update(connection).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) if error.is_transient() => {
                let problem = format!("could not update the list of models of {kind}");
                round.report(&error, &problem);
                false
            }
            // Its models were entered by hand, or somebody has to do that.
            Ok(Err(error)) if kind.is_own_server() && error.is_missing_list() => true,
            Ok(Err(error)) => {
                tracing::warn!(provider = %kind, %error, "could not update the list of models");
                true
            }
            Err(error) => {
                let problem = format!("could not store the list of models of {kind}");
                round.report(&format!("{error:#}"), &problem);
                false
            }
        }
    }

    /// Keeps the old copy when there is no new one, and tells whether that is all there is to do.
    async fn update_catalog(&self, round: &Round) -> sqlx::Result<bool> {
        let Some(url) = &self.catalog_url else {
            return Ok(true);
        };
        match self.providers.http.fetch_catalog(url).await {
            Ok(catalog) => {
                self.providers.save_catalog(&catalog).await?;
                Ok(true)
            }
            Err(error) => {
                round.report(&error, "could not update the prices, using the last ones");
                Ok(false)
            }
        }
    }
}

fn longer(wait: Duration) -> Duration {
    (wait * 2).min(LONGEST_RETRY)
}

impl Providers {
    /// Asks about the key and notes the answer, if there is one.
    async fn check(&self, connection: &Connection) -> sqlx::Result<Result<(), LlmError>> {
        let answer = self.http.check_key(connection).await;
        let problem = answer.as_ref().err().map(LlmError::problem);
        self.note_key(connection, problem).await?;
        Ok(answer)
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
        self.save_models(connection, &models).await?;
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
    use knightsaber_llm::{CallProblem, HttpClient, OwnServer};
    use serde_json::json;
    use sqlx::PgPool;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::providers::EnvKeys;
    use crate::settings::Settings;
    use crate::vault::Vault;

    /// Asks only this Mistral.
    async fn refresher(pool: PgPool, url: &str, catalog_url: Option<String>) -> Refresher {
        let env = EnvKeys::default().with(GatewayKind::Mistral, "key", Some(url));
        let providers = Providers::new(pool, HttpClient::new().unwrap(), env, None);
        providers.take_over(&Settings::default()).await.unwrap();
        Refresher {
            providers,
            catalog_url,
        }
    }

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
        let refresher = refresher(pool.clone(), &url, Some(format!("{url}/api.json"))).await;
        // The second time there is no catalog any more.
        for _ in 0..2 {
            refresher.refresh(&mut Round::default()).await.unwrap();
            sqlx::query("DELETE FROM provider_models WHERE id = 'unknown'")
                .execute(&pool)
                .await
                .unwrap();
            let found = refresher.providers.models(GatewayKind::Mistral);
            let found = found.await.unwrap();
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

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn what_fails_is_soon_tried_again_until_it_works(pool: PgPool) {
        let outside = MockServer::start().await;
        let trouble = |place: &'static str, times| {
            Mock::given(path(place))
                .respond_with(ResponseTemplate::new(503))
                .up_to_n_times(times)
                .with_priority(1)
        };
        trouble("/api.json", 3).mount(&outside).await;
        trouble("/models", 1).mount(&outside).await;
        for (place, answer) in [
            (
                "/models",
                json!({"object": "list", "data": [{"id": "coder"}]}),
            ),
            (
                "/api.json",
                json!({"mistral": {"models": {"coder": {
                    "name": "Coder", "structured_output": true, "cost": {"input": 0.4, "output": 2},
                }}}}),
            ),
        ] {
            Mock::given(path(place))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&outside)
                .await;
        }
        let url = outside.uri();
        let refresher = refresher(pool, &url, Some(format!("{url}/api.json"))).await;
        let work = refresher.finish_round(Duration::from_millis(5));
        let in_time = tokio::time::timeout(Duration::from_secs(120), work).await;
        in_time.expect("it does not wait for the next day");
        let found = refresher.providers.models(GatewayKind::Mistral);
        let found = found.await.unwrap();
        assert!(found[0].price().is_some(), "{found:?}");
        // A price list that has arrived is not fetched again.
        let asked = outside.received_requests().await.unwrap();
        let prices = asked.iter().filter(|one| one.url.path() == "/api.json");
        assert_eq!(prices.count(), 4);
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_refused_key_waits_for_a_person(pool: PgPool) {
        let outside = MockServer::start().await;
        Mock::given(path("/models"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&outside)
            .await;
        let refresher = refresher(pool, &outside.uri(), None).await;
        assert!(refresher.refresh(&mut Round::default()).await.unwrap());
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_provider_that_stays_unreachable_holds_up_no_other(pool: PgPool) {
        let (outside, own) = (MockServer::start().await, MockServer::start().await);
        let list = json!({"object": "list", "data": [{"id": "coder"}]});
        let prices = json!({"mistral": {"models": {"coder": {
            "name": "Coder", "structured_output": true, "cost": {"input": 0.4, "output": 2},
        }}}});
        for (server, place, answer) in [
            (
                &outside,
                "/models",
                ResponseTemplate::new(200).set_body_json(list),
            ),
            (
                &outside,
                "/api.json",
                ResponseTemplate::new(200).set_body_json(prices),
            ),
            (&own, "/models", ResponseTemplate::new(503)),
        ] {
            Mock::given(path(place))
                .respond_with(answer)
                .mount(server)
                .await;
        }
        let url = outside.uri();
        let own_server = GatewayKind::OwnServer(OwnServer::FIRST);
        let env = EnvKeys::default()
            .with(GatewayKind::Mistral, "key", Some(&url))
            .with(own_server, "key", Some(&own.uri()));
        let providers = Providers::new(pool, HttpClient::new().unwrap(), env, None);
        providers.take_over(&Settings::default()).await.unwrap();
        let refresher = Refresher {
            providers,
            catalog_url: Some(format!("{url}/api.json")),
        };
        let count = async |server: &MockServer, place: &str| {
            let asked = server.received_requests().await.unwrap();
            asked.iter().filter(|one| one.url.path() == place).count()
        };
        // How often each of the three was asked, once that no longer changes.
        let settled = async |prices: usize| {
            let mut last = (0, 0, 0);
            for _ in 0..30 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let now = (
                    count(&outside, "/api.json").await,
                    count(&outside, "/models").await,
                    count(&own, "/models").await,
                );
                if now == last && now.0 == prices {
                    break;
                }
                last = now;
            }
            last
        };
        let days = async {
            let (prices, healthy, broken) = settled(1).await;
            assert_eq!(prices, 1);
            assert!(healthy > 0 && broken > 0, "{healthy} {broken}");
            tokio::time::pause();
            tokio::time::advance(REFRESH_EVERY).await;
            tokio::time::resume();
            let next = settled(2).await;
            assert_eq!((next.0, next.1), (2, 2 * healthy));
            assert!(next.2 > broken, "it is tried again too");
        };
        tokio::select! {
            () = refresher.run() => unreachable!("it goes on for good"),
            () = days => {}
        }
    }

    #[test]
    fn the_breaks_grow_up_to_a_limit() {
        let waits = std::iter::successors(Some(FIRST_RETRY), |wait| Some(longer(*wait)));
        let seconds: Vec<_> = waits.take(8).map(|wait| wait.as_secs()).collect();
        assert_eq!(seconds, [10, 20, 40, 80, 160, 320, 600, 600]);
    }

    /// An admin can replace a key or an address while the provider still thinks about the old one.
    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn late_answers_to_a_replaced_connection_change_nothing(pool: PgPool) {
        let own = GatewayKind::OwnServer(OwnServer::FIRST);
        let vault = Vault::new(&"0123456789abcdef0123456789abcdef".into()).unwrap();
        let http = HttpClient::new().unwrap();
        let providers = Providers::new(pool.clone(), http, EnvKeys::default(), Some(vault));
        let server = async |model: &str| {
            let server = MockServer::start().await;
            let models = json!({"object": "list", "data": [{"id": model}]});
            Mock::given(path("/models"))
                .respond_with(ResponseTemplate::new(200).set_body_json(models))
                .mount(&server)
                .await;
            server
        };
        let (first, second) = (server("old").await, server("new").await);
        let connect = |key: &str, server: &MockServer| {
            providers.connection(own, Some(key.into()), Some(server.uri()))
        };
        let current = connect("new-key", &second);
        providers.save(&current).await.unwrap();
        providers.update_models(&current).await.unwrap().unwrap();

        let refused = Some(CallProblem::KeyRefused);
        for replaced in [connect("new-key", &first), connect("old-key", &second)] {
            providers.note_key(&replaced, refused).await.unwrap();
            let found = providers.find(own).await.unwrap().unwrap();
            assert_eq!(found.problem, None);
        }
        let replaced = connect("old-key", &first);
        providers.update_models(&replaced).await.unwrap().unwrap();
        let models = providers.models(own).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "new");

        providers.note_key(&current, refused).await.unwrap();
        let found = providers.find(own).await.unwrap().unwrap();
        assert_eq!(found.problem, refused);
    }
}

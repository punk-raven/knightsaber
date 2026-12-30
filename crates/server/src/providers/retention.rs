//! Zero data retention: the switch, what the operator confirmed, and what that means for each call.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use knightsaber_llm::{
    Assurance, Connection, GatewayKind, HttpClient, LlmError, Retention, RetentionControl,
    ZeroRoutes,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Mutex;

/// Companies change what they offer, so nothing found out about it counts for long.
const FRESH_FOR: Duration = Duration::from_secs(60 * 60);
/// How long nobody is asked again after there was no answer.
const PAUSE: Duration = Duration::from_secs(60);
/// Pages and reviews wait for the answer.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Whether code may only go to providers that do not keep it. Stored with the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZeroRetentionSettings {
    #[serde(default)]
    pub is_on: bool,
    /// The accounts that have it, as the operator says, by the id of the provider.
    #[serde(default)]
    confirmed: BTreeMap<String, String>,
}

impl ZeroRetentionSettings {
    pub(crate) fn confirm(&mut self, connection: &Connection, key_end: &str) {
        let account = account(connection, key_end);
        self.confirmed
            .insert(connection.kind.id().into_owned(), account);
    }

    pub(crate) fn withdraw(&mut self, kind: GatewayKind) {
        self.confirmed.remove(&*kind.id());
    }

    fn is_confirmed(&self, connection: &Connection, key_end: &str) -> bool {
        let confirmed = self.confirmed.get(&*connection.kind.id());
        confirmed.is_some_and(|confirmed| *confirmed == account(connection, key_end))
    }
}

/// Stands for an account. With another key or address, a confirmation does not count any more.
fn account(connection: &Connection, key_end: &str) -> String {
    format!("{} {key_end}", connection.base_url)
}

/// What one provider promises about the data that it is sent.
#[derive(Debug, Clone)]
pub(crate) enum Promise {
    /// Nobody asks for one, because the switch is off.
    NotNeeded,
    /// Every call demands it, as far as the model can be called like that.
    PerCall(Arc<ZeroRoutes>),
    /// The provider did not say which models can be called like that.
    NoList,
    /// The operator says that the account has it.
    Confirmed,
    NotConfirmed,
    /// The provider says that the account does not have it, whatever the operator says.
    Denied,
    /// It is the default there.
    Documented,
    NotOffered,
}

/// Why a model cannot be used while the switch is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoPromise {
    NoRoute,
    NoList,
    NotConfirmed,
    Denied,
    NotOffered,
}

impl Promise {
    /// The only place that decides what a call may be sent with. Everything that asks a model gets
    /// here through [`crate::settings::ModelChoice`].
    pub fn for_model(&self, model: &str) -> Result<Retention, NoPromise> {
        let assurance = match self {
            Self::NotNeeded => return Ok(Retention::Any),
            Self::PerCall(routes) => {
                let route = routes.of(model).ok_or(NoPromise::NoRoute)?;
                Assurance::Asked(route.clone())
            }
            Self::Confirmed => Assurance::Confirmed,
            Self::Documented => Assurance::Documented,
            Self::NoList => return Err(NoPromise::NoList),
            Self::NotConfirmed => return Err(NoPromise::NotConfirmed),
            Self::Denied => return Err(NoPromise::Denied),
            Self::NotOffered => return Err(NoPromise::NotOffered),
        };
        Ok(Retention::Zero(assurance))
    }

    /// Whether other models of the provider can be used, but not this one.
    pub fn leaves_out(&self, model: &str) -> bool {
        matches!(self.for_model(model), Err(NoPromise::NoRoute))
    }
}

/// Finds out what the providers promise, and remembers it for a while.
#[derive(Debug, Default)]
pub(super) struct Promises(Mutex<BTreeMap<GatewayKind, Asked>>);

/// The last answer of a provider.
#[derive(Debug)]
struct Asked {
    account: String,
    at: Instant,
    /// Missing when it did not answer.
    promise: Option<Promise>,
}

impl Promises {
    /// Reads the switch. What cannot be read counts as on, because off would send everything.
    pub async fn settings(pool: &PgPool) -> sqlx::Result<ZeroRetentionSettings> {
        let stored: Option<Option<Value>> =
            sqlx::query_scalar("SELECT data -> 'zero_retention' FROM settings")
                .fetch_optional(pool)
                .await?;
        let Some(stored) = stored.flatten() else {
            return Ok(ZeroRetentionSettings::default());
        };
        Ok(serde_json::from_value(stored).unwrap_or_else(|error| {
            tracing::error!(%error, "the setting for zero data retention is unreadable, so it counts as on");
            ZeroRetentionSettings {
                is_on: true,
                ..ZeroRetentionSettings::default()
            }
        }))
    }

    pub async fn of(
        &self,
        http: &HttpClient,
        settings: &ZeroRetentionSettings,
        connection: &Connection,
        key_end: &str,
    ) -> Promise {
        if !settings.is_on {
            return Promise::NotNeeded;
        }
        match connection.kind.zero_retention().control {
            RetentionControl::PerCall => {
                let asked = self.ask(http, connection, key_end).await;
                asked.unwrap_or(Promise::NoList)
            }
            RetentionControl::ByAccount if settings.is_confirmed(connection, key_end) => {
                let asked = self.ask(http, connection, key_end).await;
                // Without an answer, the word of the operator is all there is.
                asked.unwrap_or(Promise::Confirmed)
            }
            RetentionControl::ByAccount => Promise::NotConfirmed,
            RetentionControl::ByDefault => Promise::Documented,
            RetentionControl::Unavailable => Promise::NotOffered,
        }
    }

    /// Lets the next look ask the provider again.
    pub async fn forget(&self, kind: GatewayKind) {
        self.0.lock().await.remove(&kind);
    }

    async fn ask(
        &self,
        http: &HttpClient,
        connection: &Connection,
        key_end: &str,
    ) -> Option<Promise> {
        // Others wait meanwhile, so that nobody is asked twice.
        let mut known = self.0.lock().await;
        let account = account(connection, key_end);
        let last = known.get(&connection.kind);
        if let Some(asked) = last.filter(|asked| asked.account == account) {
            let lasts = if asked.promise.is_some() {
                FRESH_FOR
            } else {
                PAUSE
            };
            if asked.at.elapsed() < lasts {
                return asked.promise.clone();
            }
        }
        let promise = match tokio::time::timeout(TIMEOUT, find_out(http, connection)).await {
            Ok(Ok(promise)) => Some(promise),
            Ok(Err(error)) => {
                tracing::warn!(provider = %connection.kind, %error, "could not ask about zero data retention");
                None
            }
            Err(_) => {
                tracing::warn!(provider = %connection.kind, "no answer about zero data retention in time");
                None
            }
        };
        let asked = Asked {
            account,
            at: Instant::now(),
            promise: promise.clone(),
        };
        known.insert(connection.kind, asked);
        promise
    }
}

async fn find_out(http: &HttpClient, connection: &Connection) -> Result<Promise, LlmError> {
    if connection.kind.zero_retention().control == RetentionControl::PerCall {
        let routes = http.zero_routes(connection).await?;
        return Ok(Promise::PerCall(Arc::new(routes)));
    }
    let is_denied = http.denies_zero_retention(connection).await?;
    Ok(if is_denied {
        Promise::Denied
    } else {
        Promise::Confirmed
    })
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::{CallStep, ModelClient, Prompt, Purpose};
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::providers::{EnvKeys, Provider, Providers};
    use crate::settings::{ModelChoice, Settings, SettingsStore, StepModels};

    const MODEL: &str = "vendor/model";

    /// Every provider at once, each below its own path, and all of them connected.
    struct Outside {
        server: MockServer,
        store: SettingsStore,
        providers: Providers,
        http: HttpClient,
    }

    impl Outside {
        async fn start(pool: PgPool) -> Self {
            let server = MockServer::start().await;
            let endpoint = |model, tag, safety| {
                json!({
                    "model_id": model, "tag": tag, "safety_retention": safety, "service_tier": null,
                    "supported_parameters": ["response_format", "structured_outputs", "max_tokens"],
                })
            };
            let endpoints = json!({"data": [
                endpoint(MODEL, "strict", false), endpoint(MODEL, "lenient", true),
                endpoint("vendor/lenient", "lenient", true),
            ]});
            let models = json!({"data": [{"id": MODEL, "zdr": "some"}]});
            for (place, body) in [
                ("/open_router/endpoints/zdr", endpoints),
                ("/vercel/models", models),
            ] {
                Mock::given(method("GET"))
                    .and(path(place))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            // What comes back does not matter here, and this is never asked for again.
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(400))
                .mount(&server)
                .await;
            let mut env = EnvKeys::default();
            for kind in GatewayKind::ALL {
                let address = format!("{}/{}", server.uri(), kind.id());
                env = env.with(kind, "a-key-that-is-long-enough", Some(&address));
            }
            let http = HttpClient::new().unwrap();
            Self {
                server,
                store: SettingsStore::new(pool.clone()),
                providers: Providers::new(pool, http.clone(), env, None),
                http,
            }
        }

        /// Lets every step use one model of one provider.
        async fn choose(&self, kind: GatewayKind, model: &str) -> Settings {
            let mut settings = self.store.load().await.unwrap();
            let models = StepModels::try_from((ModelChoice::new(kind, model).unwrap(), None));
            let models = models.unwrap();
            for step in CallStep::ALL {
                settings.models.insert(*step, models.clone());
            }
            self.store.save(&settings).await.unwrap();
            self.providers.take_over(&settings).await.unwrap();
            settings
        }

        async fn find(&self, kind: GatewayKind) -> Provider {
            self.providers.find(kind).await.unwrap().unwrap()
        }

        /// Asks for one step, like all work does, and returns what was sent, or why nothing was.
        async fn ask(&self, settings: &Settings, step: CallStep) -> Result<Vec<Value>, String> {
            let list = self.providers.list().await.unwrap();
            let gateways = settings.gateways(step, &list);
            let gateways = gateways.map_err(|missing| missing.to_string())?;
            let prompt = Prompt {
                purpose: Purpose::of(step),
                system: "system",
                user: "user",
                max_output_tokens: 10,
            };
            let before = self.posts().await.len();
            let client = ModelClient::new(self.http.clone(), gateways);
            client.complete::<String>(&prompt).await.unwrap_err();
            Ok(self.posts().await.split_off(before))
        }

        async fn switch_off(&self, kind: GatewayKind) {
            sqlx::query("UPDATE providers SET is_on = false WHERE id = $1")
                .bind(kind.id())
                .execute(&self.providers.pool)
                .await
                .unwrap();
        }

        async fn posts(&self) -> Vec<Value> {
            let requests = self.server.received_requests().await.unwrap();
            let posts = requests
                .iter()
                .filter(|request| request.method.as_str() == "POST");
            posts.map(|request| request.body_json().unwrap()).collect()
        }
    }

    /// Whether the call itself demands that nothing is kept.
    fn demands(kind: GatewayKind, body: &Value) -> bool {
        match kind {
            GatewayKind::OpenRouter => {
                body["provider"]["zdr"] == true && body["provider"]["only"] == json!(["strict"])
            }
            GatewayKind::Vercel => body["providerOptions"]["gateway"]["zeroDataRetention"] == true,
            _ => false,
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn no_step_can_reach_a_provider_that_does_not_promise_it(pool: PgPool) {
        let outside = Outside::start(pool).await;
        for kind in GatewayKind::ALL {
            let control = kind.zero_retention().control;
            outside
                .store
                .change(|settings| settings.zero_retention.is_on = true)
                .await
                .unwrap();
            let settings = outside.choose(kind, MODEL).await;
            for step in CallStep::ALL {
                let sent = outside.ask(&settings, *step).await;
                match control {
                    RetentionControl::PerCall => {
                        let sent = sent.unwrap();
                        assert_eq!(sent.len(), 1, "{kind} {step:?}");
                        assert!(demands(kind, &sent[0]), "{kind} {step:?} {}", sent[0]);
                    }
                    RetentionControl::ByDefault => assert_eq!(sent.unwrap().len(), 1),
                    RetentionControl::ByAccount => {
                        let why = sent.unwrap_err();
                        assert!(why.contains("nobody confirmed it"), "{why}");
                    }
                    RetentionControl::Unavailable => {
                        let why = sent.unwrap_err();
                        assert!(why.contains("does not offer it"), "{why}");
                    }
                }
            }
            if control == RetentionControl::ByAccount {
                let provider = outside.find(kind).await;
                let connection = provider.connection.unwrap();
                let confirm = |settings: &mut Settings| {
                    let zero = &mut settings.zero_retention;
                    zero.confirm(&connection, &provider.key_end);
                };
                outside.store.change(confirm).await.unwrap();
                for step in CallStep::ALL {
                    assert_eq!(outside.ask(&settings, *step).await.unwrap().len(), 1);
                }
            }
            // While it is off, everybody gets what they always got.
            outside
                .store
                .change(|settings| settings.zero_retention.is_on = false)
                .await
                .unwrap();
            let sent = outside.ask(&settings, CallStep::Find).await.unwrap();
            assert_eq!(sent.len(), 1);
            assert!(!demands(kind, &sent[0]));
            // Otherwise it would step in for the next one, which has the same model.
            outside.switch_off(kind).await;
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_backup_only_steps_in_when_it_promises_it_too(pool: PgPool) {
        let outside = Outside::start(pool).await;
        let on = |settings: &mut Settings| settings.zero_retention.is_on = true;
        outside.store.change(on).await.unwrap();
        outside.choose(GatewayKind::MeshApi, MODEL).await;
        let mut settings = outside
            .choose(GatewayKind::OpenRouter, "vendor/lenient")
            .await;
        let mut with_backup = |backup| {
            let first = ModelChoice::new(GatewayKind::OpenRouter, "vendor/lenient").unwrap();
            let backup = ModelChoice::new(backup, MODEL).unwrap();
            let models = StepModels::try_from((first, Some(backup))).unwrap();
            settings.models.insert(CallStep::Find, models);
            settings.clone()
        };
        let settings = with_backup(GatewayKind::MeshApi);
        let why = outside.ask(&settings, CallStep::Find).await.unwrap_err();
        assert_eq!(
            why,
            "Find cannot run: zero data retention is on, and OpenRouter cannot give it for \
             vendor/lenient"
        );
        // The same model at a provider that promises it stands in for a backup that does not.
        let backups = [GatewayKind::MeshApi, GatewayKind::DeepInfra].map(&mut with_backup);
        outside.choose(GatewayKind::DeepInfra, MODEL).await;
        let list = outside.providers.list().await.unwrap();
        for settings in backups {
            let gateways = settings.gateways(CallStep::Find, &list).unwrap();
            let kinds: Vec<_> = gateways.iter().map(|to| to.connection.kind).collect();
            assert_eq!(kinds, [GatewayKind::DeepInfra]);
            let sent = outside.ask(&settings, CallStep::Find).await.unwrap();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["model"], MODEL);
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_list_that_cannot_be_read_stops_everything_that_needs_it(pool: PgPool) {
        let outside = Outside::start(pool).await;
        let on = |settings: &mut Settings| settings.zero_retention.is_on = true;
        outside.store.change(on).await.unwrap();
        let settings = outside.choose(GatewayKind::OpenRouter, MODEL).await;
        outside.server.reset().await;
        let list = outside.providers.list().await.unwrap();
        let missing = settings.gateways(CallStep::Find, &list).unwrap_err();
        assert!(missing.is_about_data() && missing.can_recover());
        assert!(missing.to_string().contains("did not say which models"));
    }

    #[sqlx::test(migrator = "crate::MIGRATIONS")]
    async fn a_switch_that_cannot_be_read_counts_as_on(pool: PgPool) {
        assert!(!Promises::settings(&pool).await.unwrap().is_on);
        let store = SettingsStore::new(pool.clone());
        store.save(&Settings::default()).await.unwrap();
        assert!(!Promises::settings(&pool).await.unwrap().is_on);
        sqlx::query("UPDATE settings SET data = data - 'zero_retention'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            !Promises::settings(&pool).await.unwrap().is_on,
            "older data"
        );
        sqlx::query(r#"UPDATE settings SET data = data || '{"zero_retention": {"is_on": "x"}}'"#)
            .execute(&pool)
            .await
            .unwrap();
        assert!(Promises::settings(&pool).await.unwrap().is_on);
    }

    #[test]
    fn a_confirmation_belongs_to_one_key_and_address() {
        let connection =
            |base_url: &str| Connection::new(GatewayKind::Groq, base_url.to_owned(), None);
        let mut settings = ZeroRetentionSettings::default();
        settings.confirm(&connection("https://a"), "wxyz");
        assert!(settings.is_confirmed(&connection("https://a"), "wxyz"));
        assert!(!settings.is_confirmed(&connection("https://a"), "abcd"));
        assert!(!settings.is_confirmed(&connection("https://b"), "wxyz"));
        settings.withdraw(GatewayKind::Groq);
        assert!(!settings.is_confirmed(&connection("https://a"), "wxyz"));
    }
}

//! Asks a provider whether it takes a key and which models it has. None of this costs anything.

mod shapes;

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::{StatusCode, Url};
use serde_json::Value;

use crate::client::{HttpClient, read_text};
use crate::error::LlmError;
use crate::gateway::{Connection, GatewayGroup, GatewayKind};
use crate::price::Price;
use crate::provider::Rejection;

pub(crate) use shapes::{Shape, amount, is_for_reviews};

const TIMEOUT: Duration = Duration::from_secs(60);
/// More pages than any provider has. It ends a list that never does.
const MOST_PAGES: usize = 50;

/// Where something is, which is always on the host that the key belongs to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Endpoint {
    /// Below the address that the calls go to.
    Base(&'static str),
    /// On the same host, but elsewhere.
    Host(&'static str),
}

pub(crate) struct List {
    pub endpoint: Endpoint,
    pub paging: Paging,
    pub shape: Shape,
}

pub(crate) enum Paging {
    None,
    /// Continues after the last model of the page, as long as the answer says that there is more.
    AfterLast {
        size: Option<(&'static str, &'static str)>,
        cursor: &'static str,
    },
    PageToken {
        size: &'static str,
    },
}

/// A model that a key can use for reviews, as far as the provider tells.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedModel {
    /// What calls name it.
    pub id: String,
    pub name: String,
    /// How many tokens it reads and writes at most, together.
    pub context: Option<u64>,
    pub max_output: Option<u64>,
    pub can_think: Option<bool>,
    /// Whether it can be held to a schema, which reviews need.
    pub takes_schema: Option<bool>,
    pub price: Option<Price>,
}

impl HttpClient {
    /// Asks whether the provider takes the key.
    ///
    /// # Errors
    ///
    /// [`LlmError::KeyRefused`] when it does not, and [`LlmError::OutOfCredit`] when it does but says
    /// that nothing can be called.
    pub async fn check_key(&self, connection: &Connection) -> Result<(), LlmError> {
        let provider = connection.kind.provider();
        let Some(endpoint) = provider.key_check else {
            let first = provider.lists.first().map(|list| list.endpoint);
            let Some(endpoint) = first else {
                return Ok(());
            };
            return self.ask(connection, endpoint, &[]).await.map(drop);
        };
        let answer = self.ask(connection, endpoint, &[]).await?;
        let is_true = |name: &str| answer[name].as_bool() == Some(true);
        match connection.kind {
            GatewayKind::Xai
                if ["api_key_blocked", "api_key_disabled", "team_blocked"]
                    .into_iter()
                    .any(is_true) =>
            {
                Err(LlmError::KeyRefused {
                    gateway: connection.kind,
                })
            }
            GatewayKind::DeepSeek if answer["is_available"].as_bool() == Some(false) => {
                Err(LlmError::OutOfCredit {
                    gateway: connection.kind,
                    message: "the balance is empty".to_owned(),
                    retry_after: None,
                })
            }
            _ => Ok(()),
        }
    }

    /// Lists the models that can review code, in the order of their names.
    ///
    /// # Errors
    ///
    /// Fails when the provider does not take the key or gives no list that can be read.
    pub async fn list_models(&self, connection: &Connection) -> Result<Vec<ListedModel>, LlmError> {
        let mut lists = connection.kind.provider().lists.iter();
        let mut models = BTreeMap::new();
        if let Some(list) = lists.next() {
            for entry in self.read_list(connection, list).await? {
                if let Some(model) = list.shape.model(&entry) {
                    models.insert(model.id.clone(), model);
                }
            }
        }
        for list in lists {
            match self.read_list(connection, list).await {
                Ok(entries) => entries
                    .iter()
                    .for_each(|entry| list.shape.describe(entry, &mut models)),
                // The first list is enough to go on, only less is known about the models.
                Err(error) => {
                    tracing::warn!(gateway = %connection.kind, %error, "could not read more about the models");
                }
            }
        }
        let is_platform = connection.kind.group() == GatewayGroup::Platform;
        let mut models: Vec<_> = models
            .into_values()
            .filter(|model| model.takes_schema != Some(false) && is_for_reviews(&model.id))
            .filter(|model| !is_platform || GatewayKind::owner_of(&model.id).is_none())
            .collect();
        models.sort_by_cached_key(|model| (model.name.to_lowercase(), model.id.clone()));
        Ok(models)
    }

    async fn read_list(
        &self,
        connection: &Connection,
        list: &List,
    ) -> Result<Vec<Value>, LlmError> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut next: Option<(&str, String)> = None;
        for _ in 0..MOST_PAGES {
            let mut query = Vec::new();
            match list.paging {
                Paging::AfterLast {
                    size: Some((name, size)),
                    ..
                } => query.push((name, size.to_owned())),
                Paging::PageToken { size } => query.push(("pageSize", size.to_owned())),
                _ => {}
            }
            query.extend(next.take());
            let mut page = self.ask(connection, list.endpoint, &query).await?;
            let cursor = match list.paging {
                Paging::None => None,
                Paging::AfterLast { cursor, .. } => {
                    let last = page["data"].as_array().and_then(|data| data.last());
                    let last = last.and_then(|last| last["id"].as_str());
                    last.filter(|_| page["has_more"].as_bool() == Some(true))
                        .map(|last| (cursor, last.to_owned()))
                }
                Paging::PageToken { .. } => page["nextPageToken"]
                    .as_str()
                    .filter(|token| !token.is_empty())
                    .map(|token| ("pageToken", token.to_owned())),
            };
            // Some send the models themselves, and others put them under a name.
            let name = ["data", "models"]
                .into_iter()
                .find(|name| page[name].is_array());
            let page = match name {
                Some(name) => page[name].take(),
                None => page,
            };
            let Value::Array(page) = page else {
                return Err(LlmError::NotAList);
            };
            entries.extend(page);
            match cursor {
                Some((name, cursor)) if seen.insert(cursor.clone()) => next = Some((name, cursor)),
                _ => return Ok(entries),
            }
        }
        Ok(entries)
    }

    pub(crate) async fn ask(
        &self,
        connection: &Connection,
        endpoint: Endpoint,
        query: &[(&str, String)],
    ) -> Result<Value, LlmError> {
        let (_, answer) = self.fetch(connection, endpoint, query).await?;
        Ok(answer)
    }

    /// Like [`Self::ask`], with the headers of the answer.
    pub(crate) async fn fetch(
        &self,
        connection: &Connection,
        endpoint: Endpoint,
        query: &[(&str, String)],
    ) -> Result<(HeaderMap, Value), LlmError> {
        let url = endpoint.on(&connection.base_url)?;
        let request = self.get(url)?.query(query).timeout(TIMEOUT);
        let provider = connection.kind.provider();
        let key = connection.api_key.as_ref();
        let response = provider
            .authorize(request, key)
            .send()
            .await
            .map_err(LlmError::Transport)?;
        let status = response.status();
        let headers = response.headers().clone();
        let text = read_text(response).await?;
        if status == StatusCode::FORBIDDEN {
            // Here it can only be about the key, because nothing else was sent.
            return Err(LlmError::KeyRefused {
                gateway: connection.kind,
            });
        }
        if !status.is_success() {
            let rejection = Rejection::new(status, None, &text);
            return Err(match rejection.into_error(connection.kind, "", key) {
                LlmError::ModelUnavailable { message, .. } => LlmError::Rejected {
                    status,
                    message,
                    retry_after: None,
                },
                error => error,
            });
        }
        let answer = serde_json::from_str(&text).map_err(|_| LlmError::NotAList)?;
        Ok((headers, answer))
    }
}

impl Endpoint {
    pub(crate) fn on(self, base_url: &str) -> Result<Url, LlmError> {
        let parse = |text: &str| Url::parse(text).map_err(|_| LlmError::BadAddress);
        match self {
            Self::Base(path) => parse(&format!("{base_url}{path}")),
            Self::Host(path) => {
                let mut url = parse(base_url)?;
                url.set_path(path);
                Ok(url)
            }
        }
    }
}

/// How long a provider asks to be left alone, in seconds, in milliseconds or as a date.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let text = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    if let Some(millis) = text("retry-after-ms").and_then(|millis| millis.parse().ok()) {
        return Some(Duration::from_millis(millis));
    }
    let asked = text("retry-after")?;
    if let Ok(seconds) = asked.parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let date = httpdate::parse_http_date(asked).ok()?;
    // A date in the past means that the wait is over.
    Some(
        date.duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn a_pause_can_be_asked_for_in_three_ways() {
        let read = |name: &'static str, value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            retry_after(&headers)
        };
        assert_eq!(read("retry-after", "7"), Some(Duration::from_secs(7)));
        assert_eq!(
            read("retry-after-ms", "1500"),
            Some(Duration::from_millis(1500))
        );
        let later = SystemTime::now() + Duration::from_secs(100);
        let wait = read("retry-after", &httpdate::fmt_http_date(later)).unwrap();
        assert!((98..=100).contains(&wait.as_secs()), "{wait:?}");
        let past = "Wed, 21 Oct 2015 07:28:00 GMT";
        assert_eq!(read("retry-after", past), Some(Duration::ZERO));
        assert_eq!(read("retry-after", "soon"), None);
        assert_eq!(read("retry-after", "-1"), None);
    }

    #[test]
    fn endpoints_stay_on_the_host_of_the_key() {
        let base = "https://api.fireworks.ai/inference/v1";
        let url = |endpoint: Endpoint| endpoint.on(base).unwrap().to_string();
        assert_eq!(
            url(Endpoint::Base("/models")),
            "https://api.fireworks.ai/inference/v1/models"
        );
        assert_eq!(
            url(Endpoint::Host("/v1/accounts/fireworks/models")),
            "https://api.fireworks.ai/v1/accounts/fireworks/models"
        );
    }
}

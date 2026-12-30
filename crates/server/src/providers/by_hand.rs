//! Models whose names someone has entered, because their server does not list them.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use knightsaber_llm::{CallProblem, Connection, GatewayKind, LlmError, OwnServer};

use super::Providers;
use crate::settings::{InvalidStep, ModelChoice};

/// Each one is asked while a person waits.
const MOST_MODELS: usize = 20;
const MOST_CHARS: usize = 200;
/// For all of them together. A server may have to load a model first.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Why a list of names cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BadModels {
    TooMany,
    NotAName(String),
    NotAllowed(String, InvalidStep),
}

impl fmt::Display for BadModels {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany => write!(formatter, "Enter at most {MOST_MODELS} models."),
            Self::NotAName(name) => write!(formatter, "{name} is not the name of a model."),
            Self::NotAllowed(name, reason) => write!(formatter, "{name}: {reason}"),
        }
    }
}

/// Reads one name from each line. Commas separate them too.
pub(crate) fn read_models(text: &str) -> Result<Vec<String>, BadModels> {
    let mut seen = HashSet::new();
    let names = text.split(['\n', ',']).map(str::trim);
    let names: Vec<_> = names
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect();
    if names.len() > MOST_MODELS {
        return Err(BadModels::TooMany);
    }
    let read = |name: &str| {
        let count = name.chars().count();
        if count > MOST_CHARS || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            let start = name.chars().filter(|c| !c.is_control()).take(40);
            return Err(BadModels::NotAName(start.collect()));
        }
        // The rule for models of certain makers is the same for every own server.
        let kind = GatewayKind::OwnServer(OwnServer::FIRST);
        match ModelChoice::new(kind, name) {
            Ok(_) => Ok(name.to_owned()),
            Err(reason) => Err(BadModels::NotAllowed(name.to_owned(), reason)),
        }
    };
    names.into_iter().map(read).collect()
}

/// What went wrong in a test.
#[derive(Debug)]
pub(crate) enum TestFailure {
    Connection(LlmError),
    Model {
        name: String,
        /// Missing when there was no answer in time.
        error: Option<LlmError>,
    },
}

impl Providers {
    /// Tests a connection. The models in `by_hand` that the server does not list are asked themselves,
    /// and then it needs no list.
    pub async fn test(
        &self,
        connection: &Connection,
        by_hand: &[String],
    ) -> Result<(), TestFailure> {
        if by_hand.is_empty() {
            let answer = self.http.check_key(connection).await;
            return answer.map_err(TestFailure::Connection);
        }
        let listed = match self.http.list_models(connection).await {
            Ok(models) => models,
            Err(error) if error.is_missing_list() => Vec::new(),
            Err(error) => return Err(TestFailure::Connection(error)),
        };
        let mut unlisted = by_hand.to_vec();
        unlisted.retain(|name| !listed.iter().any(|model| model.id == *name));
        let ends = tokio::time::Instant::now() + TIMEOUT;
        // One after the other, because a small server has room for only one model.
        for name in unlisted {
            let asked = self.http.try_model(connection, &name);
            let answer = tokio::time::timeout_at(ends, asked).await;
            let error = match answer {
                Ok(Ok(())) => continue,
                Ok(Err(error)) => Some(error),
                Err(_) => None,
            };
            return Err(match error {
                Some(error)
                    if matches!(
                        error.problem(),
                        CallProblem::KeyRefused | CallProblem::OutOfCredit
                    ) =>
                {
                    TestFailure::Connection(error)
                }
                error => TestFailure::Model { name, error },
            });
        }
        Ok(())
    }

    /// Lists the names that someone has entered.
    pub async fn by_hand(&self, kind: GatewayKind) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT id FROM provider_models WHERE provider = $1 AND is_by_hand ORDER BY id",
        )
        .bind(kind.id())
        .fetch_all(&self.pool)
        .await
    }

    /// Takes over all names at once. One that is left out goes, or stays as not listed while it is on.
    pub async fn save_by_hand(&self, kind: GatewayKind, names: &[String]) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM provider_models
             WHERE provider = $1 AND is_by_hand AND NOT is_on AND id <> ALL($2)",
        )
        .bind(kind.id())
        .bind(names)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE provider_models SET is_by_hand = false, is_listed = false
             WHERE provider = $1 AND is_by_hand AND id <> ALL($2)",
        )
        .bind(kind.id())
        .bind(names)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO provider_models (provider, id, name, is_by_hand)
             SELECT $1, id, id, true FROM unnest($2::text[]) AS id
             WHERE EXISTS (SELECT FROM providers WHERE providers.id = $1)
             ON CONFLICT (provider, id) DO UPDATE
             SET is_by_hand = true, is_listed = true, is_refused = false",
        )
        .bind(kind.id())
        .bind(names)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_from_lines_and_each_one_counts_once() {
        let names = read_models(" coder-large\r\n\nteam/helper:7b, coder-large\n").unwrap();
        assert_eq!(names, ["coder-large", "team/helper:7b"]);
        assert_eq!(read_models(" \n").unwrap(), [""; 0]);
    }

    #[test]
    fn what_cannot_be_a_model_here_is_refused() {
        let many = (0..=MOST_MODELS).map(|number| format!("m{number}\n"));
        assert_eq!(
            read_models(&many.collect::<String>()),
            Err(BadModels::TooMany)
        );
        for text in ["two words", &"a".repeat(MOST_CHARS + 1)] {
            let refused = read_models(text);
            assert!(matches!(refused, Err(BadModels::NotAName(_))), "{text}");
        }
        for text in ["claude-sonnet-5-6", "google/gemini-3-pro"] {
            let refused = read_models(text);
            assert!(
                matches!(refused, Err(BadModels::NotAllowed(..))),
                "{text}: {refused:?}"
            );
        }
    }
}

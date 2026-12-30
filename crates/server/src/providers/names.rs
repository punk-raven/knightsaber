use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use knightsaber_llm::{GatewayKind, OwnServer};
use sqlx::PgExecutor;

/// What the operator calls the own servers, also those that are removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Names(BTreeMap<OwnServer, Arc<str>>);

impl Names {
    pub async fn load(database: impl PgExecutor<'_>) -> sqlx::Result<Self> {
        let rows: Vec<(i32, String)> = sqlx::query_as("SELECT number, name FROM own_servers")
            .fetch_all(database)
            .await?;
        Ok(Self::from_rows(rows))
    }

    pub fn from_rows(rows: impl IntoIterator<Item = (i32, String)>) -> Self {
        let names = rows.into_iter().filter_map(|(number, name)| {
            Some((OwnServer::new(u32::try_from(number).ok()?)?, name.into()))
        });
        Self(names.collect())
    }

    /// How the database numbers an own server. Every other provider has none.
    pub fn number(kind: GatewayKind) -> Option<i32> {
        match kind {
            GatewayKind::OwnServer(server) => i32::try_from(server.number()).ok(),
            _ => None,
        }
    }

    /// Missing for one that nobody has given a name.
    pub fn own(&self, kind: GatewayKind) -> Option<&Arc<str>> {
        match kind {
            GatewayKind::OwnServer(server) => self.0.get(&server),
            _ => None,
        }
    }

    pub fn of(&self, kind: GatewayKind) -> Cow<'_, str> {
        match self.own(kind) {
            Some(name) => Cow::Borrowed(name),
            None => kind.name(),
        }
    }

    /// The name for people of what is stored. Whatever is unknown stays as it is.
    pub fn of_id(&self, id: &str) -> String {
        GatewayKind::from_id(id).map_or_else(|| id.to_owned(), |kind| self.of(kind).into_owned())
    }
}

const MOST_CHARS: usize = 40;

/// Why a server cannot be called like this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BadName {
    #[error("Give the server a name.")]
    Missing,
    #[error("The name can have at most {MOST_CHARS} characters.")]
    TooLong,
    #[error("Another provider has this name. Choose another one.")]
    Taken,
}

/// Reads what an own server shall be called. `others` has the names of all other connected ones.
pub(crate) fn read_name(text: &str, others: &[String]) -> Result<String, BadName> {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    let name = words.join(" ");
    if name.is_empty() {
        return Err(BadName::Missing);
    }
    if name.chars().count() > MOST_CHARS {
        return Err(BadName::TooLong);
    }
    let is_same = |other: &str| other.to_lowercase() == name.to_lowercase();
    let mut makers = GatewayKind::ALL
        .into_iter()
        .filter(|kind| !kind.is_own_server());
    if makers.any(|kind| is_same(&kind.name())) || others.iter().any(|other| is_same(other)) {
        return Err(BadName::Taken);
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_short_and_nobody_else_has_it() {
        let read = |text: &str| read_name(text, &["Laptop".to_owned()]);
        assert_eq!(read("  Team \n GPU ").as_deref(), Ok("Team GPU"));
        assert_eq!(read(" \t"), Err(BadName::Missing));
        assert_eq!(read(&"a".repeat(41)), Err(BadName::TooLong));
        assert_eq!(read("laptop"), Err(BadName::Taken));
        assert_eq!(read("openai"), Err(BadName::Taken));
    }
}

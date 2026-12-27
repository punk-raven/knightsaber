//! For which repositories something of the setup is. Prompts, knowledge and proofs all store it in
//! the same way.

use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection};

use crate::draft::Invalid;

const MAX_CHOSEN: usize = 50;

/// A repository that the App is installed on.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct KnownRepo {
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
}

/// A repository with the name it had when it was chosen. GitHub never gives its id to another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RepoRef {
    id: i64,
    name: String,
    /// What was kept about it is deleted. An entry whose repositories are all gone still names them,
    /// so that it never becomes one for all repositories.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    gone: bool,
}

/// The chosen repositories. None of them means all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ChosenRepos(Vec<RepoRef>);

/// How it is stored.
pub(crate) type StoredRepos = Json<ChosenRepos>;

/// For how many repositories an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Common,
    One,
    Several(usize),
}

impl ChosenRepos {
    /// Finds the repositories that a form names. Those that were `stored` before can be kept when
    /// knightsaber is not installed there at the moment, but not when they are gone.
    pub fn read(names: &[String], known: &[KnownRepo], stored: &Self) -> Result<Self, Invalid> {
        let mut chosen: Vec<RepoRef> = Vec::new();
        for wanted in names.iter().map(|name| name.trim()) {
            if wanted.is_empty() {
                continue;
            }
            let is_wanted = |name: &str| name.eq_ignore_ascii_case(wanted);
            let now = known.iter().find(|repo| is_wanted(&repo.repo));
            let now = now.map(|repo| RepoRef {
                id: repo.repo_id,
                name: repo.repo.clone(),
                gone: false,
            });
            let mut before = stored.0.iter();
            let mut before = || before.find(|repo| !repo.gone && is_wanted(&repo.name));
            let repo = now.or_else(|| before().cloned());
            let repo = repo.ok_or_else(|| Invalid::UnknownRepo(wanted.to_owned()))?;
            if chosen.iter().all(|other| other.id != repo.id) {
                chosen.push(repo);
            }
        }
        if chosen.len() > MAX_CHOSEN {
            return Err(Invalid::TooManyRepos(MAX_CHOSEN));
        }
        Ok(Self(chosen))
    }

    /// Whether it counts for a repository.
    pub fn includes(&self, repo_id: i64) -> bool {
        self.0.is_empty() || self.0.iter().any(|repo| repo.id == repo_id)
    }

    pub fn scope(&self) -> Scope {
        match self.0.len() {
            0 => Scope::Common,
            1 => Scope::One,
            count => Scope::Several(count),
        }
    }

    /// The last of the chosen repositories is gone, which has switched the entry off.
    pub fn are_gone(&self) -> bool {
        self.0.iter().any(|repo| repo.gone)
    }

    pub fn ids(&self) -> Vec<i64> {
        self.0.iter().map(|repo| repo.id).collect()
    }

    /// Their names, which can have changed since they were chosen.
    pub fn names(&self, known: &[KnownRepo]) -> Vec<String> {
        let repos = self.0.iter();
        repos
            .map(|repo| {
                let now = known.iter().find(|known| known.repo_id == repo.id);
                now.map_or(&repo.name, |now| &now.repo).clone()
            })
            .collect()
    }
}

/// Counts the entries that meet a condition where they are the most, among the `repos` that one more
/// is for. Those for all repositories count everywhere. The `except`ed one is that very entry.
pub(crate) async fn count_beside(
    connection: &mut PgConnection,
    table: &str,
    condition: &str,
    repos: &ChosenRepos,
    except: Option<i64>,
) -> sqlx::Result<usize> {
    let query = format!(
        "WITH entry AS (
             SELECT repos FROM {table} WHERE {condition} AND id IS DISTINCT FROM $2
         ), chosen AS (
             SELECT count(*) AS number FROM entry, jsonb_array_elements(repos) AS repo
             WHERE cardinality($1::int8[]) = 0 OR (repo ->> 'id')::int8 = ANY($1)
             GROUP BY repo ->> 'id'
         )
         SELECT (SELECT count(*) FROM entry WHERE repos = '[]')
              + COALESCE((SELECT max(number) FROM chosen), 0)"
    );
    let count: i64 = sqlx::query_scalar(AssertSqlSafe(query))
        .bind(repos.ids())
        .bind(except)
        .fetch_one(connection)
        .await?;
    Ok(usize::try_from(count).unwrap_or_default())
}

/// The tables with entries for chosen repositories.
const TABLES: [&str; 3] = ["custom_prompts", "own_knowledge", "own_proofs"];

/// Takes repositories out of all entries. One that has no other is switched off instead, because
/// without any it would be for all of them.
pub(crate) async fn forget(connection: &mut PgConnection, gone: &[i64]) -> sqlx::Result<()> {
    for table in TABLES {
        let query = format!(
            "UPDATE {table} AS entry
             SET repos = COALESCE(changed.kept, changed.gone),
                 is_on = is_on AND changed.kept IS NOT NULL
             FROM (
                 SELECT id, jsonb_agg(repo) FILTER (WHERE (repo ->> 'id')::int8 <> ALL($1)) AS kept,
                        jsonb_agg(repo || '{{\"gone\": true}}') AS gone
                 FROM {table}, jsonb_array_elements(repos) AS repo GROUP BY id
                 HAVING bool_or((repo ->> 'id')::int8 = ANY($1))
             ) AS changed
             WHERE entry.id = changed.id"
        );
        sqlx::query(AssertSqlSafe(query))
            .bind(gone)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// Notes that repositories are there again. What was switched off stays off until someone looks.
pub(crate) async fn welcome_back(connection: &mut PgConnection, back: &[i64]) -> sqlx::Result<()> {
    for table in TABLES {
        let query = format!(
            "UPDATE {table} AS entry SET repos = changed.back
             FROM (
                 SELECT id, jsonb_agg(repo - 'gone') FILTER (WHERE (repo ->> 'id')::int8 = ANY($1))
                            AS back
                 FROM {table}, jsonb_array_elements(repos) AS repo
                 WHERE repos @> '[{{\"gone\": true}}]' GROUP BY id
             ) AS changed
             WHERE entry.id = changed.id AND changed.back IS NOT NULL"
        );
        sqlx::query(AssertSqlSafe(query))
            .bind(back)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn known(repo_id: i64, repo: &str) -> KnownRepo {
        KnownRepo {
            installation_id: 5,
            repo_id,
            repo: repo.into(),
        }
    }

    fn read(names: &[&str], stored: &ChosenRepos) -> Result<ChosenRepos, Invalid> {
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        ChosenRepos::read(
            &names,
            &[known(9, "acme/web"), known(10, "acme/api")],
            stored,
        )
    }

    #[test]
    fn only_known_repositories_can_be_chosen_and_each_once() {
        let none = ChosenRepos::default();
        let both = read(&["acme/web", "ACME/web ", "", "acme/api"], &none).unwrap();
        assert_eq!((both.ids(), both.scope()), (vec![9, 10], Scope::Several(2)));
        assert!(both.includes(9) && !both.includes(11));
        let all = read(&[], &none).unwrap();
        assert!(all.includes(11) && all.scope() == Scope::Common);
        let unknown = read(&["acme/other"], &none);
        assert_eq!(unknown, Err(Invalid::UnknownRepo("acme/other".into())));
    }

    #[test]
    fn a_repository_that_is_away_can_stay_but_one_that_is_gone_cannot() {
        let away = json!([{"id": 11, "name": "acme/old"}]);
        let away: ChosenRepos = serde_json::from_value(away).unwrap();
        assert_eq!(read(&["acme/old"], &away).unwrap(), away);
        let gone = json!([{"id": 11, "name": "acme/old", "gone": true}]);
        let gone: ChosenRepos = serde_json::from_value(gone).unwrap();
        assert!(gone.are_gone() && !gone.includes(9));
        assert!(read(&["acme/old"], &gone).is_err());
    }

    #[test]
    fn a_renamed_repository_shows_its_new_name() {
        let old = json!([{"id": 9, "name": "acme/site"}]);
        let old: ChosenRepos = serde_json::from_value(old).unwrap();
        assert_eq!(old.names(&[known(9, "acme/web")]), ["acme/web"]);
        assert_eq!(old.names(&[]), ["acme/site"]);
    }
}

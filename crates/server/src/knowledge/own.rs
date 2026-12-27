//! What an admin wrote for reviews to know. It is trusted like their prompts, but it only ever
//! becomes a line in a list, so it cannot change what a review does.

use knightsaber_core::finding::RuleId;
use knightsaber_engine::knowledge::{ConfirmedRule, Fact};
use serde::{Deserialize, Serialize};
use sqlx::PgTransaction;
use sqlx::types::Json;

use super::store::KnowledgeStore;
use crate::draft::{self, Invalid, Refused, Thing, name_taken};
use crate::repos::{ChosenRepos, StoredRepos, count_beside};

/// Every entry goes along with the code to every matching review, so there can be only a few.
/// Together they take up less than one long file.
const MAX_ON: usize = 20;
const MAX_STORED: usize = 200;
pub(crate) const MAX_TEXT_CHARS: usize = 500;

pub(crate) const KNOWLEDGE: Thing = Thing {
    one: "entry",
    many: "entries",
    most: MAX_STORED,
    most_on: MAX_ON,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum OwnKind {
    /// Reviews report code that breaks it.
    #[default]
    Rule,
    /// Reviews know it, but report nothing for it.
    Background,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct OwnKnowledge {
    pub id: i64,
    pub repos: StoredRepos,
    pub kind: OwnKind,
    pub title: String,
    pub text: String,
    /// Empty for all files.
    pub patterns: Vec<String>,
    pub is_on: bool,
}

impl OwnKnowledge {
    pub fn state(&self) -> String {
        draft::state(&(
            self.kind,
            &self.title,
            &self.text,
            &self.repos,
            &self.patterns,
        ))
    }
}

/// What reviews get of it.
#[derive(Debug, Default)]
pub(super) struct ForReview {
    pub rules: Vec<ConfirmedRule>,
    pub background: Vec<Fact>,
}

impl FromIterator<OwnKnowledge> for ForReview {
    fn from_iter<T: IntoIterator<Item = OwnKnowledge>>(entries: T) -> Self {
        let mut all = Self::default();
        for entry in entries {
            let scope = draft::scope(&entry.patterns);
            match entry.kind {
                OwnKind::Rule => all.rules.push(ConfirmedRule {
                    id: RuleId(entry.id),
                    text: entry.text,
                    source: entry.title,
                    scope,
                    allowed: Vec::new(),
                    is_own: true,
                }),
                OwnKind::Background => all.background.push(Fact {
                    text: entry.text,
                    scope,
                }),
            }
        }
        all
    }
}

/// What the form says, once it is known to make sense.
#[derive(Debug, Clone)]
pub(crate) struct KnowledgeDraft {
    kind: OwnKind,
    title: String,
    text: String,
    repos: ChosenRepos,
    patterns: Vec<String>,
}

impl KnowledgeDraft {
    pub fn read(
        kind: OwnKind,
        title: &str,
        text: &str,
        repos: ChosenRepos,
        patterns: &[String],
    ) -> Result<Self, Invalid> {
        Ok(Self {
            kind,
            title: draft::read_name(title)?,
            text: draft::read_text(text, MAX_TEXT_CHARS, "Write what reviews should know.")?,
            repos,
            patterns: draft::read_patterns(patterns)?,
        })
    }

    pub fn repos(&self) -> &ChosenRepos {
        &self.repos
    }
}

impl KnowledgeStore {
    /// Lists what counts for a repository, or everything.
    pub async fn own_entries(&self, repo_id: Option<i64>) -> sqlx::Result<Vec<OwnKnowledge>> {
        sqlx::query_as(
            "SELECT * FROM own_knowledge WHERE $1::int8 IS NULL OR is_for(repos, $1)
             ORDER BY lower(title), id",
        )
        .bind(repo_id)
        .fetch_all(self.pool())
        .await
    }

    pub async fn own_entry(&self, id: i64) -> sqlx::Result<Option<OwnKnowledge>> {
        sqlx::query_as("SELECT * FROM own_knowledge WHERE id = $1")
            .bind(id)
            .fetch_optional(self.pool())
            .await
    }

    pub(super) async fn own_for_review(&self, repo_id: i64) -> sqlx::Result<ForReview> {
        let entries: Vec<OwnKnowledge> = sqlx::query_as(
            "SELECT * FROM own_knowledge WHERE is_on AND is_for(repos, $1) ORDER BY id",
        )
        .bind(repo_id)
        .fetch_all(self.pool())
        .await?;
        Ok(entries.into_iter().collect())
    }

    /// Stores a new entry and returns its number and whether it is on. It is off when too many are
    /// on already.
    pub async fn add_own(
        &self,
        draft: &KnowledgeDraft,
    ) -> sqlx::Result<Result<(i64, bool), Refused>> {
        let mut transaction = self.lock_own().await?;
        let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM own_knowledge")
            .fetch_one(&mut *transaction)
            .await?;
        if stored >= MAX_STORED as i64 {
            return Ok(Err(Refused::TooMany));
        }
        let is_on = has_room(&mut transaction, &draft.repos, None).await?;
        let added = sqlx::query_scalar(
            "INSERT INTO own_knowledge (repos, kind, title, text, patterns, is_on)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        )
        .bind(Json(&draft.repos))
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.text)
        .bind(&draft.patterns)
        .bind(is_on)
        .fetch_one(&mut *transaction)
        .await;
        let id = match name_taken(added)? {
            Ok(id) => id,
            Err(taken) => return Ok(Err(taken)),
        };
        transaction.commit().await?;
        Ok(Ok((id, is_on)))
    }

    /// `seen` is the state that the form was made from.
    pub async fn save_own(
        &self,
        id: i64,
        seen: &str,
        draft: &KnowledgeDraft,
    ) -> sqlx::Result<Result<(), Refused>> {
        let mut transaction = self.lock_own().await?;
        let stored = stored(&mut transaction, id).await?;
        let Some(stored) = stored else {
            return Ok(Err(Refused::Gone));
        };
        if stored.state() != seen {
            return Ok(Err(Refused::Changed));
        }
        // It can move to a repository where too many are on already.
        if stored.is_on && !has_room(&mut transaction, &draft.repos, Some(id)).await? {
            return Ok(Err(Refused::TooManyOn));
        }
        let saved = sqlx::query(
            "UPDATE own_knowledge
             SET repos = $2, kind = $3, title = $4, text = $5, patterns = $6, updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(Json(&draft.repos))
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.text)
        .bind(&draft.patterns)
        .execute(&mut *transaction)
        .await;
        if let Err(taken) = name_taken(saved)? {
            return Ok(Err(taken));
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub async fn switch_own(&self, id: i64, is_on: bool) -> sqlx::Result<Result<(), Refused>> {
        let mut transaction = self.lock_own().await?;
        let Some(stored) = stored(&mut transaction, id).await? else {
            return Ok(Err(Refused::Gone));
        };
        if is_on && stored.repos.are_gone() {
            return Ok(Err(Refused::ReposGone));
        }
        if is_on && !has_room(&mut transaction, &stored.repos, Some(id)).await? {
            return Ok(Err(Refused::TooManyOn));
        }
        sqlx::query("UPDATE own_knowledge SET is_on = $2 WHERE id = $1")
            .bind(id)
            .bind(is_on)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub async fn delete_own(&self, id: i64) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM own_knowledge WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Lets only one change at a time count what is there. Reviews go on reading.
    async fn lock_own(&self) -> sqlx::Result<PgTransaction<'static>> {
        let mut transaction = self.pool().begin().await?;
        sqlx::query("LOCK TABLE own_knowledge IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }
}

async fn stored(
    transaction: &mut PgTransaction<'_>,
    id: i64,
) -> sqlx::Result<Option<OwnKnowledge>> {
    sqlx::query_as("SELECT * FROM own_knowledge WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut **transaction)
        .await
}

/// Whether one more can be on, besides the `except`ed one.
async fn has_room(
    transaction: &mut PgTransaction<'_>,
    repos: &ChosenRepos,
    except: Option<i64>,
) -> sqlx::Result<bool> {
    let on = count_beside(transaction, "own_knowledge", "is_on", repos, except).await?;
    Ok(on < MAX_ON)
}

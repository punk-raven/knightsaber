//! What an admin wrote for reviews to know. It is trusted like their prompts, but it only ever
//! becomes a line in a list, so it cannot change what a review does.

use knightsaber_core::finding::RuleId;
use knightsaber_engine::knowledge::{
    ConfirmedRule, Fact, MAX_EXAMPLE_CHARS, MAX_REASON_CHARS, Rationale,
};
use serde::{Deserialize, Serialize};
use sqlx::PgTransaction;
use sqlx::types::Json;
use time::{Duration, OffsetDateTime};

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
    reason: Option<String>,
    bad_example: Option<String>,
    good_example: Option<String>,
    /// Empty for all files.
    pub patterns: Vec<String>,
    pub is_on: bool,
    updated_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
    counted_since: OffsetDateTime,
    files_checked_at: Option<OffsetDateTime>,
    files_seen_at: Option<OffsetDateTime>,
}

/// Why an admin may want to look at an entry again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stale {
    /// No file matches it any more.
    NoFiles,
    /// No review has needed it for long.
    Unused,
}

/// How long no file has to match. A folder can be gone for a day while somebody moves it.
const WITHOUT_FILES: Duration = Duration::days(7);
const WITHOUT_USE: Duration = Duration::days(90);

impl OwnKnowledge {
    /// Whether reviews report code that breaks it.
    pub fn is_used_rule(&self) -> bool {
        self.is_on && self.kind == OwnKind::Rule
    }

    pub fn stale(&self, now: OffsetDateTime) -> Option<Stale> {
        if !self.is_on {
            return None;
        }
        let seen = self.files_seen_at.max(Some(self.updated_at));
        if !self.patterns.is_empty() && self.files_checked_at > seen.map(|at| at + WITHOUT_FILES) {
            return Some(Stale::NoFiles);
        }
        let changed = self.updated_at.max(self.counted_since);
        let used = self.last_used_at.map_or(changed, |at| at.max(changed));
        (now - used > WITHOUT_USE).then_some(Stale::Unused)
    }

    /// Background can have one too, from when it was a rule. Reviews get it only for rules.
    pub fn rationale(&self) -> Rationale {
        Rationale {
            reason: self.reason.clone(),
            bad_example: self.bad_example.clone(),
            good_example: self.good_example.clone(),
        }
    }

    /// All that it says, for somebody who is about to replace it.
    pub fn whole_text(&self) -> String {
        let mut text = self.text.clone();
        for (name, part) in self.rationale().parts() {
            text.push_str(&format!("\n\n{name}: {part}"));
        }
        text
    }

    pub fn state(&self) -> String {
        draft::state(&(
            self.kind,
            &self.title,
            &self.text,
            self.rationale(),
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
    /// The number of every entry, with the files that it is about.
    pub entries: Vec<(i64, Vec<String>)>,
}

impl FromIterator<OwnKnowledge> for ForReview {
    fn from_iter<T: IntoIterator<Item = OwnKnowledge>>(entries: T) -> Self {
        let mut all = Self::default();
        for entry in entries {
            let scope = draft::scope(&entry.patterns);
            let rationale = entry.rationale();
            let key = Some(entry.key());
            all.entries.push((entry.id, entry.patterns));
            match entry.kind {
                OwnKind::Rule => all.rules.push(ConfirmedRule {
                    id: RuleId(entry.id),
                    text: entry.text,
                    rationale,
                    source: entry.title,
                    scope,
                    allowed: Vec::new(),
                    is_own: true,
                    pack: None,
                    key,
                    is_from_guide: false,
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
    rationale: Rationale,
    repos: ChosenRepos,
    patterns: Vec<String>,
}

impl KnowledgeDraft {
    pub fn read(
        kind: OwnKind,
        title: &str,
        text: &str,
        [reason, bad_example, good_example]: [&str; 3],
        repos: ChosenRepos,
        patterns: &[String],
    ) -> Result<Self, Invalid> {
        Ok(Self {
            kind,
            title: draft::read_name(title)?,
            text: draft::read_text(text, MAX_TEXT_CHARS, "Write what reviews should know.")?,
            rationale: Rationale {
                reason: draft::read_part(reason, MAX_REASON_CHARS, "reason")?,
                bad_example: draft::read_part(bad_example, MAX_EXAMPLE_CHARS, "bad example")?,
                good_example: draft::read_part(good_example, MAX_EXAMPLE_CHARS, "good example")?,
            },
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
        stored(self.pool(), id).await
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

    /// Notes that a review of these files has used the entries that are about one of them.
    pub async fn note_use(
        &self,
        entries: &[(i64, Vec<String>)],
        paths: &[&str],
    ) -> sqlx::Result<()> {
        let used = matching(entries, |matches| paths.iter().any(|path| matches(path)));
        sqlx::query("UPDATE own_knowledge SET last_used_at = now() WHERE id = ANY($1)")
            .bind(used)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Lists the entries whose files should be looked for in a repository. Once a day is enough.
    pub async fn files_to_check(&self, repo_id: i64) -> sqlx::Result<Vec<(i64, Vec<String>)>> {
        sqlx::query_as(
            "SELECT id, patterns FROM own_knowledge
             WHERE is_on AND patterns <> '{}' AND is_for(repos, $1)
               AND NOT EXISTS (SELECT FROM sweeps
                               WHERE repo_id = $1 AND files_checked_at > now() - interval '1 day')",
        )
        .bind(repo_id)
        .fetch_all(self.pool())
        .await
    }

    /// `paths` are the files of the repository, or `None` when GitHub did not list them all.
    pub async fn files_checked(
        &self,
        repo_id: i64,
        entries: &[(i64, Vec<String>)],
        paths: Option<&[String]>,
    ) -> sqlx::Result<()> {
        let all: Vec<i64> = entries.iter().map(|(id, _)| *id).collect();
        let seen = match paths {
            Some(paths) => matching(entries, |matches| paths.iter().any(|path| matches(path))),
            None => all.clone(),
        };
        sqlx::query(
            "WITH checked AS (
                 UPDATE sweeps SET files_checked_at = now() WHERE repo_id = $1
             )
             UPDATE own_knowledge
             SET files_checked_at = now(),
                 files_seen_at = CASE WHEN id = ANY($3) THEN now() ELSE files_seen_at END
             WHERE id = ANY($2)",
        )
        .bind(repo_id)
        .bind(all)
        .bind(seen)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Finds entries that share words with a suggestion, so that nobody adds the same twice.
    pub async fn similar_own(&self, text: &str) -> sqlx::Result<Vec<(i64, String)>> {
        sqlx::query_as(
            "SELECT id, title
             FROM own_knowledge CROSS JOIN LATERAL (
                 SELECT count(*) AS shared
                 FROM unnest(tsvector_to_array(to_tsvector('english', $1))) AS word
                 WHERE word = ANY(tsvector_to_array(to_tsvector('english', title || ' ' || text)))
             ) AS words
             WHERE shared >= 2 ORDER BY shared DESC, id LIMIT 3",
        )
        .bind(text)
        .fetch_all(self.pool())
        .await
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
            "INSERT INTO own_knowledge (repos, kind, title, text, patterns, is_on, reason,
                                        bad_example, good_example)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        )
        .bind(Json(&draft.repos))
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.text)
        .bind(&draft.patterns)
        .bind(is_on)
        .bind(&draft.rationale.reason)
        .bind(&draft.rationale.bad_example)
        .bind(&draft.rationale.good_example)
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
        let stored = stored(&mut *transaction, id).await?;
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
             SET repos = $2, kind = $3, title = $4, text = $5, patterns = $6, reason = $7,
                 bad_example = $8, good_example = $9, updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(Json(&draft.repos))
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.text)
        .bind(&draft.patterns)
        .bind(&draft.rationale.reason)
        .bind(&draft.rationale.bad_example)
        .bind(&draft.rationale.good_example)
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
        let Some(stored) = stored(&mut *transaction, id).await? else {
            return Ok(Err(Refused::Gone));
        };
        if is_on && stored.repos.are_gone() {
            return Ok(Err(Refused::ReposGone));
        }
        if is_on && !has_room(&mut transaction, &stored.repos, Some(id)).await? {
            return Ok(Err(Refused::TooManyOn));
        }
        // No review could use it while it was off, so that time does not count.
        sqlx::query(
            "UPDATE own_knowledge
             SET is_on = $2, counted_since = CASE WHEN $2 AND NOT is_on THEN now()
                                                  ELSE counted_since END
             WHERE id = $1",
        )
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

/// The numbers of the entries for which `is_there` finds a file. One without patterns is about all
/// files.
fn matching(
    entries: &[(i64, Vec<String>)],
    is_there: impl Fn(&dyn Fn(&str) -> bool) -> bool,
) -> Vec<i64> {
    let entries = entries.iter().filter(|(_, patterns)| {
        // A pattern that cannot be read is no reason to call the entry stale.
        patterns.is_empty()
            || draft::matcher(patterns)
                .is_none_or(|matcher| is_there(&|path| matcher.matches(path)))
    });
    entries.map(|(id, _)| *id).collect()
}

async fn stored(
    database: impl sqlx::PgExecutor<'_>,
    id: i64,
) -> sqlx::Result<Option<OwnKnowledge>> {
    sqlx::query_as("SELECT * FROM own_knowledge WHERE id = $1")
        .bind(id)
        .fetch_optional(database)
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

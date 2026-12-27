//! What an admin wants to be tried with every proof of a matching pull request.

use std::collections::HashMap;

use knightsaber_proof::{Gap, Judged, OwnProof, Verdict};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgTransaction};
use time::OffsetDateTime;

use super::store::{Proof, ProofStore};
use crate::draft::{self, Invalid, Refused, Thing, name_taken};
use crate::repos::{ChosenRepos, StoredRepos, count_beside};

/// For one repository. A proof tries only a few of them, so with many each has its turn seldom.
const MAX_STORED: usize = 20;
pub(crate) const MAX_TEXT_CHARS: usize = 1_000;

pub(crate) const PROOF: Thing = Thing {
    one: "proof",
    many: "proofs for this repository",
    most: MAX_STORED,
    most_on: MAX_STORED,
};

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct StoredOwn {
    pub id: i64,
    pub repos: StoredRepos,
    pub name: String,
    /// Empty for all files.
    pub patterns: Vec<String>,
    pub what_to_try: String,
    pub expected: String,
    pub is_on: bool,
    /// The last result in the repository that was asked for, or the newest of all.
    pub last_result: Option<Json<LastResult>>,
    pub last_tried_at: Option<OffsetDateTime>,
    /// Missing when that proof was deleted, together with its recordings.
    pub last_proof_id: Option<i64>,
}

/// What came of an own proof the last time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LastResult {
    pub repo: String,
    /// The number of the pull request.
    pub number: i64,
    pub verdict: Verdict,
    pub reason: String,
    /// Its number in the plan of that proof. Missing when no test could be made of it.
    pub item: Option<String>,
}

impl StoredOwn {
    pub fn state(&self) -> String {
        draft::state(&(
            &self.repos,
            &self.name,
            &self.patterns,
            &self.what_to_try,
            &self.expected,
        ))
    }

    pub(super) fn is_about(&self, paths: &[&str]) -> bool {
        let files = draft::matcher(&self.patterns);
        files.is_some_and(|files| paths.iter().any(|path| files.matches(path)))
    }
}

impl From<StoredOwn> for OwnProof {
    fn from(own: StoredOwn) -> Self {
        Self {
            id: own.id,
            name: own.name,
            what_to_try: own.what_to_try,
            expected: own.expected,
        }
    }
}

/// What the form says, once it is known to make sense.
#[derive(Debug, Clone)]
pub(crate) struct ProofDraft {
    repos: ChosenRepos,
    name: String,
    patterns: Vec<String>,
    what_to_try: String,
    expected: String,
}

/// Which text of the form is missing or too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProofField {
    Name,
    Repos,
    Patterns,
    WhatToTry,
    Expected,
}

impl ProofDraft {
    pub fn repos(&self) -> &ChosenRepos {
        &self.repos
    }

    pub fn read(
        repos: ChosenRepos,
        name: &str,
        patterns: &[String],
        what_to_try: &str,
        expected: &str,
    ) -> Result<Self, (ProofField, Invalid)> {
        let at = |field| move |reason| (field, reason);
        let text = |text, missing| draft::read_text(text, MAX_TEXT_CHARS, missing);
        Ok(Self {
            name: draft::read_name(name).map_err(at(ProofField::Name))?,
            repos,
            patterns: draft::read_patterns(patterns).map_err(at(ProofField::Patterns))?,
            what_to_try: text(what_to_try, "Write what to try.")
                .map_err(at(ProofField::WhatToTry))?,
            expected: text(expected, "Write what must happen.")
                .map_err(at(ProofField::Expected))?,
        })
    }
}

/// Own proofs with the last result in the repository `$1`, or with the newest one without it.
const OWN: &str = "
    SELECT own.*, last.result AS last_result, last.tried_at AS last_tried_at,
           last.proof_id AS last_proof_id
    FROM own_proofs AS own
    LEFT JOIN LATERAL (
        SELECT * FROM own_proof_results
        WHERE own_proof_id = own.id AND ($1::int8 IS NULL OR repo_id = $1)
        ORDER BY tried_at DESC LIMIT 1
    ) AS last ON true";

impl ProofStore {
    /// Lists the own proofs that count for a repository, or all of them.
    pub async fn own_proofs(&self, repo_id: Option<i64>) -> sqlx::Result<Vec<StoredOwn>> {
        sqlx::query_as(AssertSqlSafe(format!(
            "{OWN} WHERE $1 IS NULL OR is_for(own.repos, $1) ORDER BY lower(name), own.id"
        )))
        .bind(repo_id)
        .fetch_all(self.pool())
        .await
    }

    pub async fn own_proof(
        &self,
        id: i64,
        repo_id: Option<i64>,
    ) -> sqlx::Result<Option<StoredOwn>> {
        find(self.pool(), id, repo_id).await
    }

    /// Lists those that are on for the repository of a proof. The one that waits the longest is
    /// the first.
    pub(super) async fn own_to_try(&self, proof: &Proof) -> sqlx::Result<Vec<StoredOwn>> {
        sqlx::query_as(AssertSqlSafe(format!(
            "{OWN} WHERE is_on AND is_for(own.repos, $1) ORDER BY last.tried_at NULLS FIRST, own.id"
        )))
        .bind(proof.repo_id)
        .fetch_all(self.pool())
        .await
    }

    /// Keeps what a proof has shown about own ones, unless their test has changed since it began.
    pub(super) async fn keep_own_results(
        &self,
        proof: &Proof,
        items: &[Judged],
        gaps: &[Gap],
    ) -> sqlx::Result<()> {
        let tried = items.iter().filter_map(|one| {
            let result = LastResult {
                repo: proof.repo.clone(),
                number: proof.number,
                verdict: one.verdict,
                reason: one.reason.clone(),
                item: Some(one.item.id.clone()),
            };
            Some((one.item.own.as_ref()?.id, result))
        });
        let not_tried = gaps.iter().filter(|gap| !gap.waits).filter_map(|gap| {
            let result = LastResult {
                repo: proof.repo.clone(),
                number: proof.number,
                verdict: Verdict::NotChecked,
                reason: gap.reason.clone(),
                item: None,
            };
            Some((gap.own?, result))
        });
        let results: HashMap<i64, LastResult> = not_tried.chain(tried).collect();
        if results.is_empty() {
            return Ok(());
        }
        let (ids, results): (Vec<i64>, Vec<Json<LastResult>>) = results
            .into_iter()
            .map(|(id, result)| (id, Json(result)))
            .unzip();
        sqlx::query(
            "INSERT INTO own_proof_results AS last (own_proof_id, repo_id, result, proof_id)
             SELECT own.id, $2, seen.result, $1
             FROM own_proofs AS own
             JOIN unnest($3::int8[], $4::jsonb[]) AS seen (id, result) USING (id)
             WHERE is_for(own.repos, $2) AND own.worded_at <= $5
             ON CONFLICT (own_proof_id, repo_id) DO UPDATE
             SET result = excluded.result, tried_at = now(), proof_id = excluded.proof_id
             WHERE COALESCE(last.proof_id, 0) <= excluded.proof_id",
        )
        .bind(proof.id)
        .bind(proof.repo_id)
        .bind(ids)
        .bind(results)
        .bind(proof.created_at)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn add_own(&self, draft: &ProofDraft) -> sqlx::Result<Result<i64, Refused>> {
        let mut transaction = self.lock_own().await?;
        if !has_room(&mut transaction, &draft.repos, None).await? {
            return Ok(Err(Refused::TooMany));
        }
        let added = sqlx::query_scalar(
            "INSERT INTO own_proofs (repos, name, patterns, what_to_try, expected)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(Json(&draft.repos))
        .bind(&draft.name)
        .bind(&draft.patterns)
        .bind(&draft.what_to_try)
        .bind(&draft.expected)
        .fetch_one(&mut *transaction)
        .await;
        let id = match name_taken(added)? {
            Ok(id) => id,
            Err(taken) => return Ok(Err(taken)),
        };
        transaction.commit().await?;
        Ok(Ok(id))
    }

    /// `seen` is the state that the form was made from. With another test, the last results go.
    pub async fn save_own(
        &self,
        id: i64,
        seen: &str,
        draft: &ProofDraft,
    ) -> sqlx::Result<Result<(), Refused>> {
        let mut transaction = self.lock_own().await?;
        let Some(stored) = find(&mut *transaction, id, None).await? else {
            return Ok(Err(Refused::Gone));
        };
        if stored.state() != seen {
            return Ok(Err(Refused::Changed));
        }
        if !has_room(&mut transaction, &draft.repos, Some(id)).await? {
            return Ok(Err(Refused::TooMany));
        }
        let is_same_test =
            stored.what_to_try == draft.what_to_try && stored.expected == draft.expected;
        let saved = sqlx::query(
            "UPDATE own_proofs
             SET repos = $2, name = $3, patterns = $4, what_to_try = $5, expected = $6,
                 updated_at = now(), worded_at = CASE WHEN $7 THEN worded_at ELSE now() END
             WHERE id = $1",
        )
        .bind(id)
        .bind(Json(&draft.repos))
        .bind(&draft.name)
        .bind(&draft.patterns)
        .bind(&draft.what_to_try)
        .bind(&draft.expected)
        .bind(is_same_test)
        .execute(&mut *transaction)
        .await;
        if let Err(taken) = name_taken(saved)? {
            return Ok(Err(taken));
        }
        // Those of repositories that it is no longer for go too.
        sqlx::query(
            "DELETE FROM own_proof_results AS last USING own_proofs AS own
             WHERE own.id = $1 AND own_proof_id = $1
               AND NOT ($2 AND is_for(own.repos, last.repo_id))",
        )
        .bind(id)
        .bind(is_same_test)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub async fn switch_own(&self, id: i64, is_on: bool) -> sqlx::Result<Result<(), Refused>> {
        let mut transaction = self.lock_own().await?;
        let Some(stored) = find(&mut *transaction, id, None).await? else {
            return Ok(Err(Refused::Gone));
        };
        if is_on && stored.repos.are_gone() {
            return Ok(Err(Refused::ReposGone));
        }
        sqlx::query("UPDATE own_proofs SET is_on = $2 WHERE id = $1")
            .bind(id)
            .bind(is_on)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub async fn delete_own(&self, id: i64) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM own_proofs WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Lets only one change at a time count what is there. Workers go on reading.
    async fn lock_own(&self) -> sqlx::Result<PgTransaction<'static>> {
        let mut transaction = self.pool().begin().await?;
        sqlx::query("LOCK TABLE own_proofs IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }
}

async fn find(
    database: impl sqlx::PgExecutor<'_>,
    id: i64,
    repo_id: Option<i64>,
) -> sqlx::Result<Option<StoredOwn>> {
    sqlx::query_as(AssertSqlSafe(format!("{OWN} WHERE own.id = $2")))
        .bind(repo_id)
        .bind(id)
        .fetch_optional(database)
        .await
}

/// Whether there can be one more, besides the `except`ed one.
async fn has_room(
    transaction: &mut PgTransaction<'_>,
    repos: &ChosenRepos,
    except: Option<i64>,
) -> sqlx::Result<bool> {
    let stored = count_beside(transaction, "own_proofs", "true", repos, except).await?;
    Ok(stored < MAX_STORED)
}

//! Takes in merged pull requests, and forgets what was reverted.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use knightsaber_core::diff::FileStatus;
use knightsaber_engine::{Summary, hide_tokens};
use knightsaber_github::{GitHubApp, GitHubError, InstallationId, PatchFile, RepoClient};
use sqlx::types::Json;

use super::vectors::forget_vectors;
use super::{MAX_KEPT, MAX_SUMMARY_CHARS, Memories};

/// The most files of a pull request whose versions are kept.
const MAX_FILES: usize = 300;
/// How many merges one round looks at. When there may be more, the next one begins at once.
const TAKEN_AT_ONCE: usize = 10;

/// A pull request that was merged.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Merge {
    pub installation_id: i64,
    pub repo_id: i64,
    pub repo: String,
    pub number: i64,
}

enum Taken {
    Done,
    /// Its review is still under way.
    TooEarly,
}

/// Lists the pull requests of this repository that a description says it reverts, as GitHub writes
/// it: "Reverts acme/web#12" on a line of its own.
fn reverts(description: &str, repo: &str) -> Vec<i64> {
    let lines = description.lines();
    let numbers = lines.filter_map(|line| {
        let named = line.trim().strip_prefix("Reverts ")?;
        let (name, number) = named.trim().trim_end_matches('.').split_once('#')?;
        let is_here = name.is_empty() || name.eq_ignore_ascii_case(repo);
        is_here.then(|| number.parse().ok())?
    });
    numbers.collect()
}

impl Memories {
    /// Notes a merge, unless there is nothing to do: a pull request that nobody reviewed leaves no
    /// memory, and one that is known or forgotten stays as it is.
    pub async fn note_merge(&self, merge: &Merge, description: &str) -> sqlx::Result<()> {
        let noted = sqlx::query(
            "INSERT INTO merges (installation_id, repo_id, repo, number)
             SELECT $1, $2, $3, $4
             WHERE $5 OR (
                 EXISTS (SELECT FROM reviews WHERE repo_id = $2 AND number = $4)
                 AND NOT EXISTS (SELECT FROM memories WHERE repo_id = $2 AND number = $4)
             )
             ON CONFLICT DO NOTHING",
        )
        .bind(merge.installation_id)
        .bind(merge.repo_id)
        .bind(&merge.repo)
        .bind(merge.number)
        .bind(!reverts(description, &merge.repo).is_empty())
        .execute(&self.pool)
        .await?;
        if noted.rows_affected() > 0 {
            self.merged.notify_one();
        }
        Ok(())
    }

    /// Resolves when this process has noted a merge.
    pub async fn wait_for_merge(&self) {
        self.merged.notified().await;
    }

    /// Looks at the merges that are due. What fails is tried again for a day.
    pub async fn take_merges(&self, github: &Arc<GitHubApp>) -> sqlx::Result<()> {
        let due = self.due().await?;
        let may_have_more = due.len() == TAKEN_AT_ONCE;
        for merge in due {
            match self.take(&merge, github).await {
                Ok(Taken::Done) => {}
                Ok(Taken::TooEarly) => continue,
                Err(error) => {
                    let is_final = error
                        .downcast_ref::<GitHubError>()
                        .is_some_and(|error| !error.is_transient());
                    let error = format!("{error:#}");
                    let Merge { repo, number, .. } = &merge;
                    tracing::warn!(error, repo, number, "could not look at a merged change");
                    if !is_final {
                        continue;
                    }
                }
            }
            sqlx::query("DELETE FROM merges WHERE repo_id = $1 AND number = $2")
                .bind(merge.repo_id)
                .bind(merge.number)
                .execute(&self.pool)
                .await?;
        }
        if may_have_more {
            self.merged.notify_one();
        }
        Ok(())
    }

    async fn due(&self) -> sqlx::Result<Vec<Merge>> {
        sqlx::query("DELETE FROM merges WHERE created_at < now() - interval '1 day'")
            .execute(&self.pool)
            .await?;
        sqlx::query_as(
            "UPDATE merges SET available_at = now() + interval '1 minute'
             WHERE (repo_id, number) IN (
                 SELECT repo_id, number FROM merges WHERE available_at <= now()
                 ORDER BY available_at FOR UPDATE SKIP LOCKED LIMIT $1
             )
             RETURNING installation_id, repo_id, repo, number",
        )
        .bind(TAKEN_AT_ONCE as i64)
        .fetch_all(&self.pool)
        .await
    }

    async fn take(&self, merge: &Merge, github: &Arc<GitHubApp>) -> Result<Taken> {
        let repo = github
            .repo(InstallationId(merge.installation_id), merge.repo.parse()?)
            .await?;
        let info = repo.pull_request(merge.number).await?;
        let Some(merged) = info.merge else {
            return Ok(Taken::Done);
        };
        for number in reverts(&info.description, &merge.repo) {
            // Nobody can revert what came later.
            if number < merge.number {
                self.forget_reverted(merge, number, &info.base_ref).await?;
            }
        }
        let (is_under_way, summary): (bool, Option<Json<Summary>>) = sqlx::query_as(
            "SELECT EXISTS (SELECT FROM reviews WHERE repo_id = $1 AND number = $2
                            AND status IN ('queued', 'running', 'publishing')),
                    (SELECT summary FROM reviews
                     WHERE repo_id = $1 AND number = $2 AND summary ->> 'overview' <> ''
                     ORDER BY created_at DESC, id DESC LIMIT 1)",
        )
        .bind(merge.repo_id)
        .bind(merge.number)
        .fetch_one(&self.pool)
        .await?;
        if is_under_way {
            return Ok(Taken::TooEarly);
        }
        let Some(Json(summary)) = summary else {
            return Ok(Taken::Done);
        };
        let files = changed_files(&repo, merge.number, &merged.commit).await?;
        let summary = hide_tokens(summary.overview.trim());
        let summary: String = summary.chars().take(MAX_SUMMARY_CHARS).collect();
        sqlx::query(
            "INSERT INTO memories
                 (repo_id, number, installation_id, repo, base_ref, merged_at, summary, files)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             -- A revert on another branch may have come first. It says nothing about this one.
             ON CONFLICT (repo_id, number) DO UPDATE
             SET base_ref = excluded.base_ref, merged_at = excluded.merged_at,
                 summary = excluded.summary, files = excluded.files
             WHERE memories.summary IS NULL AND memories.base_ref <> excluded.base_ref",
        )
        .bind(merge.repo_id)
        .bind(merge.number)
        .bind(merge.installation_id)
        .bind(&merge.repo)
        .bind(&info.base_ref)
        .bind(merged.at)
        .bind(summary)
        .bind(Json(files))
        .execute(&self.pool)
        .await?;
        // What is forgotten already keeps its number.
        sqlx::query(
            "DELETE FROM memories WHERE (repo_id, number) IN (
                 SELECT repo_id, number FROM memories
                 WHERE repo_id = $1 AND summary IS NOT NULL
                 ORDER BY merged_at DESC, number DESC OFFSET $2
             )",
        )
        .bind(merge.repo_id)
        .bind(MAX_KEPT)
        .execute(&self.pool)
        .await?;
        Ok(Taken::Done)
    }

    /// Also when it is not known yet, because its own merge can still be waiting. A change that was
    /// merged into another branch still stands there.
    async fn forget_reverted(&self, by: &Merge, number: i64, base_ref: &str) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO memories (repo_id, number, installation_id, repo, base_ref, merged_at)
             VALUES ($1, $2, $3, $4, $5, now()) ON CONFLICT DO NOTHING",
        )
        .bind(by.repo_id)
        .bind(number)
        .bind(by.installation_id)
        .bind(&by.repo)
        .bind(base_ref)
        .execute(&self.pool)
        .await?;
        let merged_into: Option<String> =
            sqlx::query_scalar("SELECT base_ref FROM memories WHERE repo_id = $1 AND number = $2")
                .bind(by.repo_id)
                .bind(number)
                .fetch_optional(&self.pool)
                .await?;
        if merged_into.as_deref() == Some(base_ref) {
            self.forget(by.repo_id, &[number]).await?;
        }
        Ok(())
    }

    /// Deletes everything but the numbers, so that they do not come back.
    pub async fn forget(&self, repo_id: i64, numbers: &[i64]) -> sqlx::Result<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "UPDATE memories SET summary = NULL, files = '{}'
             WHERE repo_id = $1 AND number = ANY($2)",
        )
        .bind(repo_id)
        .bind(numbers)
        .execute(&mut *transaction)
        .await?;
        forget_vectors(&mut transaction, repo_id, numbers).await?;
        transaction.commit().await
    }
}

/// Returns the version of each file right after the merge, which is empty for a deleted one.
async fn changed_files(
    repo: &RepoClient,
    number: i64,
    commit: &str,
) -> Result<BTreeMap<String, String>, GitHubError> {
    let mut changed = repo.changed_files(number).await?;
    changed.truncate(MAX_FILES);
    let paths: HashSet<&str> = changed.iter().map(|file| file.diff.path.as_str()).collect();
    let after = repo.versions(commit, |path| paths.contains(path)).await?;
    let version = |file: &PatchFile| {
        if file.diff.status == FileStatus::Deleted {
            return String::new();
        }
        // A merge can also bring in other changes to the file, so its own version comes last.
        let merged = after.files.get(&file.diff.path);
        merged.unwrap_or(&file.blob_sha).clone()
    };
    let files = changed.iter();
    Ok(files
        .map(|file| (file.diff.path.clone(), version(file)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_line_as_github_writes_it_reverts_something() {
        let of = |text: &str| reverts(text, "acme/web");
        assert_eq!(of("Reverts acme/web#12"), [12]);
        assert_eq!(
            of("It broke the login.\r\n\r\nReverts #12.\r\nReverts Acme/Web#13"),
            [12, 13]
        );
        for other in [
            "",
            "Reverts acme/api#12",
            "This reverts #12",
            "Reverts #",
            "Reverts #12 in part",
            "> Reverts #12",
        ] {
            assert_eq!(of(other), [0_i64; 0], "{other:?}");
        }
    }
}

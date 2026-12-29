//! Rule files of other repositories. An admin chooses each one, and its text is stored as it was at
//! one commit. The other repository is only asked when an admin presses a button.

use std::collections::HashMap;
use std::fmt;

use anyhow::Result;
use knightsaber_engine::knowledge::{Guide, UnusableGuide};
use knightsaber_github::{DocumentAddress, Elsewhere, InstallationId, ReadError, RepoName};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::store::{KnowledgeStore, ReadingJob};
use crate::github_app::GitHubLink;
use crate::repos::KnownRepo;

/// For each repository. Every one costs a reading and room in the panel.
const MAX_GUIDES: i64 = 5;

/// A rule file of another repository, without its text.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct StoredGuide {
    pub id: i64,
    pub source: String,
    source_id: i64,
    pub path: String,
    followed: String,
    pub commit_sha: String,
    pub patterns: Vec<String>,
    pub is_private: bool,
    pub was_read: bool,
    pub newer_commit: Option<String>,
    pub looked_at: Option<OffsetDateTime>,
}

const COLUMNS: &str = "id, source, source_id, path, followed, commit_sha, patterns, is_private,
                       was_read, newer_commit, looked_at";

impl StoredGuide {
    /// Stands for the path in the rules that come from it.
    pub fn name(&self) -> String {
        name(&self.source, &self.path)
    }

    /// Such as `branch main`.
    pub fn followed(&self) -> String {
        match self.followed.split_once('/') {
            Some(("tags", tag)) => format!("tag {tag}"),
            Some((_, branch)) => format!("branch {branch}"),
            None => self.followed.clone(),
        }
    }
}

fn name(source: &str, path: &str) -> String {
    format!("{source}:{path}")
}

/// What an admin fills in.
#[derive(Debug, Default)]
pub(crate) struct GuideDraft {
    pub address: String,
    pub patterns: Vec<String>,
}

/// What came of looking for a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Looked {
    Newest,
    FoundNewer,
}

/// Why a guide was not added or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuideProblem {
    Address,
    /// Also for a private repository that cannot be read, so that nobody learns that it exists.
    NoRepo,
    SameRepo,
    /// Its rules would be shown to people who cannot read it.
    Reveals,
    NoVersion,
    NoFile,
    NoText,
    TooLong,
    NoRules,
    Scope,
    NoAnswer,
    AddedAlready,
    TooMany,
    /// Another repository has its name now.
    OtherRepo,
    Reading,
    /// Somebody else changed it.
    Changed,
}

impl From<UnusableGuide> for GuideProblem {
    fn from(reason: UnusableGuide) -> Self {
        match reason {
            UnusableGuide::TooLong => Self::TooLong,
            UnusableGuide::NoRules => Self::NoRules,
            UnusableGuide::Scope => Self::Scope,
        }
    }
}

impl fmt::Display for GuideProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::TooMany {
            return write!(
                formatter,
                "A repository can use at most {MAX_GUIDES} rule files of others. Remove one first."
            );
        }
        formatter.write_str(match self {
            Self::Address => {
                "Enter the address of a Markdown or text file as GitHub shows it in the browser, ending like owner/repository/blob/main/guide.md."
            }
            Self::NoRepo => {
                "knightsaber cannot read this repository. It has to be public, or belong to the same account and have the App installed."
            }
            Self::SameRepo => {
                "This file is in the repository itself. Its own rule files are read without being added here."
            }
            Self::Reveals => {
                "This rule file is in a private repository. Only a private repository can use it, because reviews show its rules."
            }
            Self::NoVersion => "That repository has no such branch, tag or commit.",
            Self::NoFile => "That repository has no such file in this version.",
            Self::NoText => "That file is not a text, or it is far too long.",
            Self::TooLong => "That file is over 160 KB.",
            Self::NoRules => "That file is empty.",
            Self::Scope => "The paths in the first lines of that file could not be read.",
            Self::NoAnswer => "GitHub did not answer. Try again.",
            Self::AddedAlready => "This repository uses that file already.",
            Self::TooMany => "",
            Self::OtherRepo => {
                "Another repository has that name now, so nothing was read. The confirmed rules stay."
            }
            Self::Reading => "Wait until the reading has ended, or cancel it.",
            Self::Changed => "Someone changed this meanwhile. Look at it again.",
        })
    }
}

type Outcome<T> = Result<Result<T, GuideProblem>>;

/// Passes on why something is not possible.
macro_rules! possible {
    ($outcome:expr) => {
        match $outcome {
            Ok(value) => value,
            Err(problem) => return Ok(Err(problem)),
        }
    };
}

fn no_answer(error: &ReadError) -> GuideProblem {
    tracing::warn!(%error, "could not read a rule file of another repository");
    GuideProblem::NoAnswer
}

/// Opens the repository of a guide for `repo`.
///
/// The admin of this server holds the key of the App, so they can already read every repository that
/// it is installed on. The people who read the reviews of `repo` cannot. So a private guide is only
/// for a private repository of the same account, and the admin confirms every sentence of it that
/// reviews may show.
async fn open(
    github: &GitHubLink,
    repo: &KnownRepo,
    source: &RepoName,
) -> Result<Result<Elsewhere, GuideProblem>> {
    let app = github.client()?;
    let installation = InstallationId(repo.installation_id);
    let own: RepoName = repo.repo.parse()?;
    let open = async |wanted| app.elsewhere(installation, &own, wanted).await;
    let found = possible!(open(source).await.map_err(|error| no_answer(&error)));
    let Some(found) = found else {
        return Ok(Err(GuideProblem::NoRepo));
    };
    if found.about.id == repo.repo_id {
        return Ok(Err(GuideProblem::SameRepo));
    }
    if found.about.is_private {
        let own = possible!(open(&own).await.map_err(|error| no_answer(&error)));
        if !own.is_some_and(|own| own.about.is_closed) {
            return Ok(Err(GuideProblem::Reveals));
        }
    }
    Ok(Ok(found))
}

/// Reads the text of a guide, if rules can be taken from it.
async fn text(
    from: &Elsewhere,
    commit: &str,
    path: &str,
    patterns: &[String],
) -> Result<Guide, GuideProblem> {
    let text = match from.text(commit, path).await {
        Ok(Some(text)) if !text.contains('\0') => text,
        Ok(Some(_)) | Err(ReadError::Unusable) => return Err(GuideProblem::NoText),
        Ok(None) => return Err(GuideProblem::NoFile),
        Err(error) => return Err(no_answer(&error)),
    };
    let guide = Guide {
        name: String::new(),
        patterns: patterns.to_vec(),
        text,
    };
    guide.blocks()?;
    Ok(guide)
}

impl KnowledgeStore {
    pub async fn guides(&self, repo_id: i64) -> sqlx::Result<Vec<StoredGuide>> {
        let query = format!("SELECT {COLUMNS} FROM rule_guides WHERE repo_id = $1 ORDER BY id");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id)
            .fetch_all(self.pool())
            .await
    }

    async fn guide(&self, repo_id: i64, id: i64) -> sqlx::Result<Option<StoredGuide>> {
        let guides = self.guides(repo_id).await?;
        Ok(guides.into_iter().find(|guide| guide.id == id))
    }

    /// Adds a guide at the commit that its address leads to now. Nothing is paid until somebody asks
    /// for a reading.
    pub async fn add_guide(
        &self,
        github: &GitHubLink,
        repo: &KnownRepo,
        draft: &GuideDraft,
        by: &str,
    ) -> Outcome<i64> {
        let web = github.urls().web();
        let address = DocumentAddress::read(web, &draft.address);
        let address = possible!(address.map_err(|_| GuideProblem::Address));
        let from = possible!(open(github, repo, &address.repo).await?);
        let place = from.find(&address).await;
        let place = possible!(place.map_err(|error| no_answer(&error)));
        let place = possible!(place.ok_or(GuideProblem::NoVersion));
        let guide = text(&from, &place.commit, &place.path, &draft.patterns).await;
        let guide = possible!(guide);

        let mut transaction = self.pool().begin().await?;
        // One at a time, so that nobody gets past the limit.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('rule_guides', $1))")
            .bind(repo.repo_id)
            .execute(&mut *transaction)
            .await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM rule_guides WHERE repo_id = $1")
            .bind(repo.repo_id)
            .fetch_one(&mut *transaction)
            .await?;
        if count >= MAX_GUIDES {
            return Ok(Err(GuideProblem::TooMany));
        }
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO rule_guides (repo_id, installation_id, source_id, source, path, followed,
                                      commit_sha, content, patterns, is_private, added_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (repo_id, source, path) DO NOTHING RETURNING id",
        )
        .bind(repo.repo_id)
        .bind(repo.installation_id)
        .bind(from.about.id)
        .bind(from.about.name.to_string())
        .bind(&place.path)
        .bind(&place.followed)
        .bind(&place.commit)
        .bind(&guide.text)
        .bind(&guide.patterns)
        .bind(from.about.is_private)
        .bind(by)
        .fetch_optional(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(id.ok_or(GuideProblem::AddedAlready))
    }

    /// Looks whether the text has changed where it comes from. Only notes it.
    pub async fn look_for_newer(
        &self,
        github: &GitHubLink,
        repo: &KnownRepo,
        id: i64,
    ) -> Outcome<Looked> {
        let Some(guide) = self.guide(repo.repo_id, id).await? else {
            return Ok(Err(GuideProblem::Changed));
        };
        let from = possible!(reopen(github, repo, &guide).await?);
        let newest = from.newest(&guide.followed).await;
        let newest = possible!(newest.map_err(|error| no_answer(&error)));
        let newest = possible!(newest.ok_or(GuideProblem::NoVersion));
        let mut newer = None;
        if newest != guide.commit_sha {
            let text = possible!(text(&from, &newest, &guide.path, &guide.patterns).await).text;
            let is_same: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM rule_guides WHERE id = $1 AND content = $2)",
            )
            .bind(id)
            .bind(text)
            .fetch_one(self.pool())
            .await?;
            newer = (!is_same).then_some(newest);
        }
        sqlx::query(
            "UPDATE rule_guides SET newer_commit = $3, looked_at = now()
             WHERE id = $1 AND commit_sha = $2",
        )
        .bind(id)
        .bind(&guide.commit_sha)
        .bind(&newer)
        .execute(self.pool())
        .await?;
        Ok(Ok(match newer {
            Some(_) => Looked::FoundNewer,
            None => Looked::Newest,
        }))
    }

    /// Replaces the text with the newer one that the admin saw. It still has to be read.
    pub async fn take_newer(
        &self,
        github: &GitHubLink,
        repo: &KnownRepo,
        id: i64,
        commit: &str,
    ) -> Outcome<()> {
        let guide = self.guide(repo.repo_id, id).await?;
        let guide = guide.filter(|guide| guide.newer_commit.as_deref() == Some(commit));
        let guide = possible!(guide.ok_or(GuideProblem::Changed));
        let from = possible!(reopen(github, repo, &guide).await?);
        let text = possible!(text(&from, commit, &guide.path, &guide.patterns).await).text;
        let mut transaction = self.pool().begin().await?;
        if is_reading(&mut transaction, repo.repo_id).await? {
            return Ok(Err(GuideProblem::Reading));
        }
        let done = sqlx::query(
            "UPDATE rule_guides SET commit_sha = $2, content = $3, is_private = $4,
                                    was_read = false, newer_commit = NULL
             WHERE id = $1 AND newer_commit = $2",
        )
        .bind(id)
        .bind(commit)
        .bind(text)
        .bind(from.about.is_private)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        let is_done = done.rows_affected() == 1;
        Ok(is_done.then_some(()).ok_or(GuideProblem::Changed))
    }

    /// Deletes a guide with all rules from it, also the confirmed ones.
    pub async fn remove_guide(
        &self,
        repo_id: i64,
        id: i64,
    ) -> sqlx::Result<Result<(), GuideProblem>> {
        let mut transaction = self.pool().begin().await?;
        if is_reading(&mut transaction, repo_id).await? {
            return Ok(Err(GuideProblem::Reading));
        }
        let gone: Option<(String, String, String, Vec<String>)> = sqlx::query_as(
            "DELETE FROM rule_guides WHERE repo_id = $1 AND id = $2
             RETURNING source, path, content, patterns",
        )
        .bind(repo_id)
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((source, path, text, patterns)) = gone else {
            return Ok(Ok(()));
        };
        let name = name(&source, &path);
        sqlx::query("DELETE FROM rules WHERE repo_id = $1 AND claim ->> 'path' = $2")
            .bind(repo_id)
            .bind(&name)
            .execute(&mut *transaction)
            .await?;
        // Without this, its text would count as read when somebody adds it again.
        let guide = Guide {
            name,
            patterns,
            text,
        };
        sqlx::query("DELETE FROM rule_blocks WHERE repo_id = $1 AND block = ANY($2)")
            .bind(repo_id)
            .bind(guide.blocks().unwrap_or_default())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// The guides with their texts, for a reading.
    pub(super) async fn guide_texts(&self, job: &ReadingJob) -> sqlx::Result<GuideTexts> {
        let rows: Vec<(i64, String, String, String, Vec<String>, String)> = sqlx::query_as(
            "SELECT id, commit_sha, source, path, patterns, content FROM rule_guides
             WHERE repo_id = $1 AND installation_id = $2 ORDER BY id",
        )
        .bind(job.repo_id)
        .bind(job.installation_id)
        .fetch_all(self.pool())
        .await?;
        let mut texts = GuideTexts::default();
        for (id, commit, source, path, patterns, text) in rows {
            texts.versions.ids.push(id);
            texts.versions.commits.push(commit);
            texts.guides.push(Guide {
                name: name(&source, &path),
                patterns,
                text,
            });
        }
        Ok(texts)
    }

    /// The names of the guides, and whether each one is private.
    pub(super) async fn guide_names(&self, repo_id: i64) -> sqlx::Result<HashMap<String, bool>> {
        let guides = self.guides(repo_id).await?;
        let names = guides.iter().map(|guide| (guide.name(), guide.is_private));
        Ok(names.collect())
    }
}

#[derive(Default)]
pub(super) struct GuideTexts {
    pub versions: GuideVersions,
    pub guides: Vec<Guide>,
}

/// The guides that a reading looks at, and the commit of each.
#[derive(Default)]
pub(super) struct GuideVersions {
    ids: Vec<i64>,
    commits: Vec<String>,
}

impl GuideVersions {
    /// Notes that these versions were read to their end.
    pub async fn were_read(&self, connection: &mut PgConnection) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE rule_guides AS g SET was_read = true
             FROM unnest($1::bigint[], $2::text[]) AS seen (id, commit_sha)
             WHERE g.id = seen.id AND g.commit_sha = seen.commit_sha",
        )
        .bind(&self.ids)
        .bind(&self.commits)
        .execute(connection)
        .await?;
        Ok(())
    }
}

/// Opens the repository of a stored guide again.
async fn reopen(
    github: &GitHubLink,
    repo: &KnownRepo,
    guide: &StoredGuide,
) -> Result<Result<Elsewhere, GuideProblem>> {
    let from = possible!(open(github, repo, &guide.source.parse()?).await?);
    if from.about.id != guide.source_id {
        return Ok(Err(GuideProblem::OtherRepo));
    }
    Ok(Ok(from))
}

/// A reading that is under way has the old texts, and would save rules of them.
async fn is_reading(connection: &mut PgConnection, repo_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM rule_readings
                        WHERE repo_id = $1 AND status IN ('queued', 'running'))",
    )
    .bind(repo_id)
    .fetch_one(connection)
    .await
}

//! Decisions of other pull requests that still count, because the code they are about is the same.

use std::collections::HashMap;

use knightsaber_engine::{ChangedFile, Settled, surroundings_id};
use knightsaber_github::RepoClient;
use sqlx::PgPool;

use super::{Decision, DecisionKind};
use crate::open::still_open;
use crate::queue::PullId;
use crate::record::StoredFinding;

/// The team, its code and its reasons change.
const MAX_AGE_DAYS: i32 = 180;
/// How many pull requests GitHub is asked about in one review.
const MAX_ASKED: usize = 20;

#[derive(sqlx::FromRow)]
struct Elsewhere {
    number: i64,
    is_merged: bool,
    #[sqlx(flatten)]
    decision: Decision,
}

/// Finds what was decided about the code of these files in merged pull requests of the repository,
/// the newest decision first.
///
/// "Fixed" says nothing about another pull request, so it is left out.
pub(crate) async fn settled_elsewhere(
    pool: &PgPool,
    pull: PullId,
    files: &[ChangedFile],
    repo: &RepoClient,
) -> sqlx::Result<Vec<Settled>> {
    let paths: Vec<&str> = files.iter().map(|file| file.diff.path.as_str()).collect();
    let decided: Vec<Elsewhere> = sqlx::query_as(
        "SELECT number, is_merged, kind, decided_by, finding, surroundings FROM finding_decisions
         WHERE repo_id = $1 AND number <> $2 AND kind IN ('wrong', 'set_aside')
           AND surroundings IS NOT NULL AND finding ->> 'path' = ANY($3)
           AND decided_at > now() - make_interval(days => $4)
         ORDER BY decided_at DESC, number DESC, fingerprint",
    )
    .bind(pull.repo_id)
    .bind(pull.number)
    .bind(paths)
    .bind(MAX_AGE_DAYS)
    .fetch_all(pool)
    .await?;
    let mut merged: HashMap<i64, bool> = HashMap::new();
    let mut settled = Vec::new();
    for own in decided {
        let Some(place) = own.decision.place(files) else {
            continue;
        };
        if !own.is_merged && !merged.contains_key(&own.number) {
            if merged.len() == MAX_ASKED {
                continue;
            }
            let is_merged = ask(pool, pull.repo_id, own.number, repo).await?;
            merged.insert(own.number, is_merged);
        }
        if own.is_merged || merged[&own.number] {
            settled.push(Settled {
                path: place.path,
                category: place.category,
                lines: Some(place.start_line..=place.end_line),
                title: place.title,
                explanation: place.explanation,
                decision: own.describe(),
            });
        }
    }
    Ok(settled)
}

/// Whether a pull request was merged. That stays true, so it is kept.
async fn ask(pool: &PgPool, repo_id: i64, number: i64, repo: &RepoClient) -> sqlx::Result<bool> {
    let is_merged = match repo.pull_request(number).await {
        Ok(info) => info.is_merged,
        Err(error) => {
            // Without an answer, the finding is reported once more.
            tracing::warn!(%error, number, "could not ask whether a pull request was merged");
            false
        }
    };
    if is_merged {
        sqlx::query(
            "UPDATE finding_decisions SET is_merged = true WHERE repo_id = $1 AND number = $2",
        )
        .bind(repo_id)
        .bind(number)
        .execute(pool)
        .await?;
    }
    Ok(is_merged)
}

impl Decision {
    /// Where the finding is in these files, if nothing around it has changed.
    fn place(&self, files: &[ChangedFile]) -> Option<StoredFinding> {
        let place = still_open(vec![self.finding.0.clone()], files, |_| false).pop()?;
        (surroundings(&place, files) == self.surroundings).then_some(place)
    }
}

impl Elsewhere {
    fn describe(&self) -> String {
        let Self {
            number, decision, ..
        } = self;
        let by = &decision.decided_by;
        match decision.kind {
            DecisionKind::SetAside => format!("Set aside in #{number} by {by}."),
            DecisionKind::Wrong | DecisionKind::Fixed => {
                format!("Dropped in #{number} after a reply by {by}.")
            }
        }
    }
}

/// `None` when the whole file is not known.
pub(super) fn surroundings(finding: &StoredFinding, files: &[ChangedFile]) -> Option<String> {
    let file = files.iter().find(|file| file.diff.path == finding.path)?;
    let content = file.content.as_ref()?;
    let lines = finding.start_line..=finding.end_line;
    Some(surroundings_id(&finding.path, content, &lines))
}

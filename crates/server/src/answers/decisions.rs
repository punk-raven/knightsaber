//! What people decided about findings of a pull request.

use std::collections::HashMap;

use knightsaber_engine::{ChangedFile, Fingerprint, Settled};
use sqlx::types::Json;
use sqlx::{PgExecutor, PgPool};

use crate::open::still_open;
use crate::queue::PullId;
use crate::record::StoredFinding;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum DecisionKind {
    /// The code disproves the finding.
    Wrong,
    Fixed,
    /// The problem is there, and the team lives with it. It still counts for the score.
    SetAside,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct Decision {
    pub kind: DecisionKind,
    pub decided_by: String,
    pub finding: Json<StoredFinding>,
    /// Identifies the code around the finding, for later pull requests. `None` when it was gone.
    pub surroundings: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Decisions(HashMap<Fingerprint, Decision>);

impl Decisions {
    pub async fn load(pool: &PgPool, pull: PullId) -> sqlx::Result<Self> {
        let all: Vec<Decision> = sqlx::query_as(
            "SELECT kind, decided_by, finding, surroundings FROM finding_decisions
             WHERE repo_id = $1 AND number = $2",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .fetch_all(pool)
        .await?;
        Ok(all.into_iter().collect())
    }

    pub fn of(&self, finding: &StoredFinding) -> Option<&Decision> {
        self.0.get(&finding.fingerprint)
    }

    pub fn kind(&self, finding: &StoredFinding) -> Option<DecisionKind> {
        self.of(finding).map(|decision| decision.kind)
    }

    /// Whether the finding no longer counts at all.
    pub fn ends(&self, finding: &StoredFinding) -> bool {
        let kind = self.kind(finding);
        kind.is_some_and(|kind| kind != DecisionKind::SetAside)
    }

    pub fn fingerprints(&self) -> impl Iterator<Item = &Fingerprint> {
        self.0.keys()
    }

    /// Lists them for people, always in the same order.
    pub fn listed(&self) -> Vec<&Decision> {
        let mut all: Vec<_> = self.0.values().collect();
        all.sort_by_key(|decision| {
            let finding = &decision.finding;
            (&finding.path, finding.start_line, &finding.title)
        });
        all
    }

    /// Prepares them for a review of these files, so that nothing like them is reported again.
    /// What somebody `rejected` with a mark in the panel counts too.
    pub fn settled(&self, rejected: &[StoredFinding], files: &[ChangedFile]) -> Vec<Settled> {
        let decided = self.0.values();
        let decided = decided.map(|decision| (&decision.finding.0, decision.describe()));
        let marked = rejected.iter().filter(|finding| self.of(finding).is_none());
        let marked = marked.map(|finding| (finding, "Marked in the panel.".to_owned()));
        let settled = decided.chain(marked).map(|(finding, decision)| {
            let places = still_open(vec![finding.clone()], files, |_| false);
            Settled {
                path: finding.path.clone(),
                category: finding.category,
                lines: places.first().map(|now| now.start_line..=now.end_line),
                title: finding.title.clone(),
                explanation: finding.explanation.clone(),
                decision,
            }
        });
        let mut settled: Vec<Settled> = settled.collect();
        // The same pull request always has to look the same to a model.
        settled.sort_by(|a, b| (&a.path, &a.title).cmp(&(&b.path, &b.title)));
        settled
    }
}

impl FromIterator<Decision> for Decisions {
    fn from_iter<T: IntoIterator<Item = Decision>>(all: T) -> Self {
        let all = all.into_iter();
        Self(
            all.map(|decision| (decision.finding.fingerprint.clone(), decision))
                .collect(),
        )
    }
}

impl Decision {
    fn describe(&self) -> String {
        let Self { decided_by, .. } = self;
        match self.kind {
            DecisionKind::Wrong => format!("Dropped after a reply by {decided_by}."),
            DecisionKind::Fixed => format!("Fixed, as {decided_by} said."),
            DecisionKind::SetAside => format!("Set aside by {decided_by}."),
        }
    }

    pub async fn save(&self, pull: PullId, database: impl PgExecutor<'_>) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO finding_decisions
                 (repo_id, number, fingerprint, kind, decided_by, finding, surroundings)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (repo_id, number, fingerprint) DO UPDATE
             SET kind = excluded.kind, decided_by = excluded.decided_by,
                 finding = excluded.finding, surroundings = excluded.surroundings,
                 decided_at = now()",
        )
        .bind(pull.repo_id)
        .bind(pull.number)
        .bind(self.finding.fingerprint.to_string())
        .bind(self.kind)
        .bind(&self.decided_by)
        .bind(&self.finding)
        .bind(&self.surroundings)
        .execute(database)
        .await?;
        Ok(())
    }
}

/// Lets the finding count again. Returns false when nothing was decided about it.
pub(crate) async fn reopen(
    pull: PullId,
    fingerprint: &Fingerprint,
    database: impl PgExecutor<'_>,
) -> sqlx::Result<bool> {
    let deleted = sqlx::query(
        "DELETE FROM finding_decisions WHERE repo_id = $1 AND number = $2 AND fingerprint = $3",
    )
    .bind(pull.repo_id)
    .bind(pull.number)
    .bind(fingerprint.to_string())
    .execute(database)
    .await?;
    Ok(deleted.rows_affected() > 0)
}

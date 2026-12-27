//! Remembers which commits of a pull request were searched for secrets, and what they had.

use std::collections::HashSet;

use knightsaber_scan::{NotSearched, ScanFinding, SecretReport};
use sqlx::PgPool;
use sqlx::types::Json;

use crate::queue::Job;

/// More than a person reads. It only keeps the row small.
const MAX_GAPS: usize = 100;

/// What earlier reviews know about the commits of a pull request.
#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub(super) struct Searched {
    commits: Vec<String>,
    /// Everything that was ever found. A forced push does not take anything away, because GitHub
    /// still shows the replaced commits to everyone who knows their number.
    #[sqlx(json)]
    findings: Vec<ScanFinding>,
    /// Files that could not be searched in one of the commits.
    not_searched: Vec<String>,
}

impl Searched {
    pub fn has(&self, commit: &str) -> bool {
        self.commits.iter().any(|known| known == commit)
    }

    /// Lists the secrets from earlier that this search has not found again.
    ///
    /// `is_unseen` tells for a path whether this search could not look at it. What was found there
    /// stays as it was.
    pub fn kept(
        &self,
        report: &SecretReport,
        is_unseen: impl Fn(&str) -> bool,
    ) -> Vec<ScanFinding> {
        let found: HashSet<&str> = identities(&report.findings).collect();
        let excused: HashSet<&str> = report
            .quiet
            .iter()
            .map(|quiet| quiet.finding.identity.as_str())
            .collect();
        let is_known = |finding: &ScanFinding| {
            // A comment that asks to ignore it does not remove it.
            // Nor does a report that had no room for it.
            report.more > 0
                || excused.contains(finding.identity.as_str())
                || is_unseen(&finding.path)
                || report
                    .not_searched
                    .contains(&NotSearched::File(finding.path.clone()))
        };
        let kept = self.findings.iter().cloned();
        kept.filter(|finding| !found.contains(finding.identity.as_str()))
            .map(|finding| {
                if is_known(&finding) {
                    finding
                } else {
                    finding.removed_from_code()
                }
            })
            .collect()
    }

    /// Adds to a report what earlier searches missed in commits that are not read again.
    pub fn add_gaps_to(&self, report: &mut SecretReport) {
        for path in &self.not_searched {
            let is_named = report.not_searched.iter().any(|gap| {
                matches!(gap, NotSearched::File(named) | NotSearched::FileInCommit(named)
                         if named == path)
            });
            if !is_named {
                report
                    .not_searched
                    .push(NotSearched::FileInCommit(path.clone()));
            }
        }
    }

    /// Takes in a search that has not failed. `read` are the commits it saw, and `branch` are all
    /// that the pull request has now. `is_single` says that the change as a whole stood for one.
    pub fn add(
        &mut self,
        report: &SecretReport,
        read: Vec<String>,
        branch: &[String],
        is_single: bool,
    ) {
        let found: HashSet<&str> = identities(&report.findings).collect();
        self.findings
            .retain(|finding| !found.contains(finding.identity.as_str()));
        self.findings.extend(report.findings.iter().cloned());
        // Commits that a forced push has replaced need no memory. Without the list, all may count.
        if !branch.is_empty() {
            self.commits.retain(|commit| branch.contains(commit));
        }
        // What did not fit into the report would be lost if it was not searched again.
        if report.more == 0 {
            self.commits.extend(read);
        }
        let gaps = report.not_searched.iter().filter_map(|gap| match gap {
            NotSearched::FileInCommit(path) => Some(path),
            NotSearched::File(path) if is_single => Some(path),
            _ => None,
        });
        for gap in gaps {
            if self.not_searched.len() < MAX_GAPS && !self.not_searched.contains(gap) {
                self.not_searched.push(gap.clone());
            }
        }
    }
}

fn identities(findings: &[ScanFinding]) -> impl Iterator<Item = &str> {
    findings.iter().map(|finding| finding.identity.as_str())
}

#[derive(Debug, Clone)]
pub(super) struct SecretSearches {
    pool: PgPool,
}

impl SecretSearches {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn load(&self, job: &Job) -> sqlx::Result<Searched> {
        let known = sqlx::query_as(
            "SELECT commits, findings, not_searched FROM secret_searches
             WHERE repo_id = $1 AND number = $2",
        )
        .bind(job.repo_id)
        .bind(job.number)
        .fetch_optional(&self.pool)
        .await?;
        Ok(known.unwrap_or_default())
    }

    /// Does nothing for a worker that no longer holds the review, because a newer one may have
    /// stored more.
    pub async fn save(&self, job: &Job, searched: &Searched) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO secret_searches
                 (repo_id, installation_id, number, commits, findings, not_searched)
             SELECT repo_id, installation_id, number, $3, $4, $5 FROM reviews
             WHERE id = $1 AND claim = $2 AND status = 'running'
             ON CONFLICT (repo_id, number) DO UPDATE
             SET installation_id = excluded.installation_id, commits = excluded.commits,
                 findings = excluded.findings, not_searched = excluded.not_searched",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(&searched.commits)
        .bind(Json(&searched.findings))
        .bind(&searched.not_searched)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_core::finding::Severity;
    use knightsaber_scan::{FindingKind, QuietReason, QuietSecret};

    use super::*;

    fn secret(path: &str, identity: &str) -> ScanFinding {
        ScanFinding {
            kind: FindingKind::LeakedSecret,
            path: path.into(),
            line: Some(3),
            severity: Severity::MustFix,
            uncertain: false,
            title: "A secret is in the code: x".into(),
            explanation: "Make it invalid.".into(),
            advisories: Vec::new(),
            identity: identity.into(),
        }
    }

    fn report(findings: &[ScanFinding]) -> SecretReport {
        SecretReport {
            findings: findings.to_vec(),
            ..SecretReport::default()
        }
    }

    fn commits(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_secret_stays_known_after_its_commit_was_replaced() {
        let mut searched = Searched::default();
        searched.add(
            &report(&[secret("a", "1")]),
            commits(&["c1"]),
            &commits(&["c1"]),
            false,
        );
        assert!(searched.has("c1"));

        let clean = report(&[]);
        let kept = searched.kept(&clean, |_| false);
        assert_eq!((kept.len(), kept[0].line), (1, None));
        searched.add(&clean, commits(&["c2"]), &commits(&["c2"]), false);
        assert!(!searched.has("c1") && searched.has("c2"));
        assert_eq!(searched.kept(&clean, |_| false).len(), 1);

        // The same secret in another file is one secret.
        assert!(
            searched
                .kept(&report(&[secret("b", "1")]), |_| false)
                .is_empty()
        );
    }

    #[test]
    fn what_was_not_looked_at_again_is_not_called_removed() {
        let mut searched = Searched::default();
        searched.add(&report(&[secret("a", "1")]), Vec::new(), &[], false);
        let line = |report: &SecretReport, is_unseen| searched.kept(report, |_| is_unseen)[0].line;
        assert_eq!(line(&report(&[]), true), Some(3));
        let mut partly = report(&[]);
        partly.not_searched = vec![NotSearched::File("a".into())];
        assert_eq!(line(&partly, false), Some(3));
        let mut excused = report(&[]);
        excused.quiet = vec![QuietSecret {
            finding: secret("a", "1"),
            why: QuietReason::IgnoreComment,
        }];
        assert_eq!(line(&excused, false), Some(3));
    }

    #[test]
    fn gaps_stay_named_and_a_full_report_is_searched_again() {
        let mut searched = Searched::default();
        let mut partly = report(&[]);
        partly.not_searched = vec![
            NotSearched::File("diff".into()),
            NotSearched::FileInCommit("commit".into()),
        ];
        searched.add(&partly, commits(&["c1"]), &commits(&["c1"]), false);
        let mut next = report(&[]);
        searched.add_gaps_to(&mut next);
        assert_eq!(
            next.not_searched,
            [NotSearched::FileInCommit("commit".into())]
        );
        searched.add(&partly, Vec::new(), &commits(&["c1"]), true);
        let mut next = report(&[]);
        searched.add_gaps_to(&mut next);
        assert_eq!(next.not_searched.len(), 2);

        let mut full = report(&[]);
        full.more = 1;
        searched.add(&full, commits(&["c2"]), &commits(&["c1", "c2"]), false);
        assert!(searched.has("c1") && !searched.has("c2"));
    }
}

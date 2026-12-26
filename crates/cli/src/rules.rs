//! Reads the written rules of a local checkout and tells how its code compares with them.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::Crew;
use knightsaber_engine::knowledge::{
    CheckedClaim, Claim, Evidence, Kind, LeftOut, Outcome, Place, Repository,
};
use knightsaber_llm::{
    Budget, Cost, LlmError, ModelClient, Pending, PlannedCall, ReservationId, Usage,
};
use tokio::sync::Notify;

use crate::git;

/// As large as the server reads them. Larger rule files are named as left out, if they are there.
const MAX_FILE_BYTES: u64 = 1 << 20;
/// A call that broke off is never settled, so nothing waits for it forever.
const MAX_WAIT: Duration = Duration::from_secs(300);

/// Reads the committed state of the checkout, and returns the outcome as readable text.
pub async fn read(repo: &Path, model: ModelClient, limit_usd: f64) -> Result<String> {
    let commit = git::run(repo, &["rev-parse", "--short", "HEAD"]).await?;
    let filter = ReviewFilter::new(&[])?;
    let reads = |path: &str| Repository::reads(path, &filter);
    let files = git::files(repo, "HEAD", MAX_FILE_BYTES, reads).await?;
    let repository = tokio::task::spawn_blocking(|| Repository::new(files))
        .await
        .context("could not look through the repository")?;

    let crew = Crew::from(model.with_budget(Arc::new(RunBudget::new(limit_usd))));
    let known = HashSet::new();
    let mut parts = std::pin::pin!(repository.read(&crew, &known, &[]));
    let mut claims = Vec::new();
    let mut left_out = repository.rule_files().left_out.clone();
    let mut usage = Usage::default();
    let mut stopped_by = None;
    while let Some(part) = parts.next().await {
        let part = part?;
        claims.extend(part.claims);
        usage += part.usage;
        stopped_by = stopped_by.or(part.stopped_by);
        left_out.extend(part.unread.into_iter().map(|path| LeftOut {
            path,
            reason: "the cost limit was reached before it was read".into(),
        }));
    }
    claims.sort_by(|one, other| {
        let key = |own: &CheckedClaim| (own.claim.topic, own.claim.path.clone(), own.claim.lines);
        key(one).cmp(&key(other))
    });

    let commit = String::from_utf8_lossy(&commit);
    let files = repository.rule_files().files.len();
    let mut text = format!("Rule files: {files}, at commit {}\n", commit.trim());
    if let Some(limit) = stopped_by {
        let _ = writeln!(text, "This is only a part: {limit}");
    }
    describe(&mut text, &claims, &left_out);
    let _ = writeln!(
        text,
        "\nrules={} not_read={} cost_usd={:.4} unpriced_calls={}",
        claims.len(),
        left_out.len(),
        usage.cost_usd,
        usage.unpriced_calls
    );
    // Paths can contain codes that control the terminal.
    Ok(text.replace(|c: char| c.is_control() && c != '\n', " "))
}

fn describe(text: &mut String, claims: &[CheckedClaim], left_out: &[LeftOut]) {
    let with = |outcomes: &[Outcome]| -> Vec<(&Claim, &Evidence)> {
        let checked = claims
            .iter()
            .filter_map(|own| Some((&own.claim, own.evidence.as_ref()?)));
        checked
            .filter(|(_, evidence)| outcomes.contains(&evidence.outcome))
            .collect()
    };
    let disagreeing = with(&[Outcome::Disagrees]);
    let _ = writeln!(text, "\nDocs and code disagree: {}", disagreeing.len());
    for (claim, evidence) in disagreeing {
        let _ = writeln!(text, "\n- {}", claim.question);
        describe_evidence(text, claim, evidence);
    }
    let agreeing = with(&[Outcome::Agrees]);
    let _ = writeln!(text, "\nDocs and code agree: {}", agreeing.len());
    for (claim, evidence) in agreeing {
        let _ = writeln!(text, "\n- {}", claim.text);
        describe_evidence(text, claim, evidence);
    }
    let open = with(&[Outcome::Unchecked, Outcome::NoCode]);
    let _ = writeln!(text, "\nNot confirmed by the code: {}", open.len());
    for (claim, evidence) in open {
        let _ = writeln!(text, "\n- {}", claim.text);
        describe_evidence(text, claim, evidence);
    }
    let others: Vec<&Claim> = claims
        .iter()
        .filter(|own| own.evidence.is_none())
        .map(|own| &own.claim)
        .collect();
    let _ = writeln!(text, "\nNot for reviews: {}", others.len());
    for claim in others {
        let reason = match &claim.kind {
            Kind::Workflow => "about how people or coding agents work".to_owned(),
            Kind::Enforced(by) => format!("already checked by {by}"),
            Kind::Vague | Kind::Review => "too general to check".to_owned(),
        };
        let _ = writeln!(text, "- {} ({}, {reason})", claim.text, source(claim));
    }
    if !left_out.is_empty() {
        let _ = writeln!(text, "\nNot read: {}", left_out.len());
    }
    for LeftOut { path, reason } in left_out {
        let _ = writeln!(text, "- {path}: {reason}");
    }
}

fn describe_evidence(text: &mut String, claim: &Claim, evidence: &Evidence) {
    let _ = writeln!(text, "  {} says: {}", source(claim), claim.quote);
    let measured = match evidence.outcome {
        Outcome::Unchecked => "Could not be checked.".to_owned(),
        _ => evidence.describe(),
    };
    let _ = writeln!(text, "  Code: {measured}");
    for (label, places) in [
        ("Breaks it", &evidence.against),
        ("For example", &evidence.follow),
    ] {
        if !places.is_empty() {
            let places = places.iter();
            let places = places.map(|Place { path, line }| format!("{path}:{line}"));
            let _ = writeln!(text, "  {label}: {}", places.collect::<Vec<_>>().join(", "));
        }
    }
    if evidence.is_outdated {
        let _ = writeln!(text, "  The document looks out of date");
    }
    if !evidence.note.is_empty() {
        let _ = writeln!(text, "  Note: {}", evidence.note);
    }
    let _ = writeln!(text, "  Applies to: {}", claim.scope.describe());
}

fn source(claim: &Claim) -> String {
    format!("{}:{}", claim.path, claim.lines.0)
}

/// Keeps the calls of one run below a limit.
#[derive(Debug)]
struct RunBudget {
    limit_usd: f64,
    calls: Mutex<Calls>,
    settled: Notify,
}

#[derive(Debug, Default)]
struct Calls {
    next: i64,
    spent_usd: f64,
    /// The highest price of each call that is still running.
    running: HashMap<i64, f64>,
}

impl RunBudget {
    fn new(limit_usd: f64) -> Self {
        Self {
            limit_usd,
            calls: Mutex::default(),
            settled: Notify::new(),
        }
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns nothing when there can be room once running calls have ended.
    fn try_to_reserve(&self, call: PlannedCall<'_>) -> Option<Result<ReservationId, LlmError>> {
        let mut calls = self.calls();
        let limit_usd = self.limit_usd;
        if calls.spent_usd + call.most_usd > limit_usd {
            return Some(Err(LlmError::ReviewLimit { limit_usd }));
        }
        let running: f64 = calls.running.values().sum();
        if calls.spent_usd + running + call.most_usd > limit_usd {
            return None;
        }
        calls.next += 1;
        let id = calls.next;
        calls.running.insert(id, call.most_usd);
        Some(Ok(ReservationId(id)))
    }
}

impl Budget for RunBudget {
    fn reserve<'a>(
        &'a self,
        call: PlannedCall<'a>,
    ) -> Pending<'a, Result<ReservationId, LlmError>> {
        Box::pin(async move {
            let room = async {
                loop {
                    let mut settled = std::pin::pin!(self.settled.notified());
                    // Before the look at the calls, so that nothing settled in between is missed.
                    settled.as_mut().enable();
                    if let Some(result) = self.try_to_reserve(call) {
                        return result;
                    }
                    settled.await;
                }
            };
            let limit_usd = self.limit_usd;
            tokio::time::timeout(MAX_WAIT, room)
                .await
                .unwrap_or(Err(LlmError::ReviewLimit { limit_usd }))
        })
    }

    fn settle(&self, reservation: ReservationId, cost: Cost) -> Pending<'_, ()> {
        Box::pin(async move {
            {
                let mut calls = self.calls();
                calls.running.remove(&reservation.0);
                calls.spent_usd += cost.usd;
            }
            self.settled.notify_waiters();
        })
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::GatewayKind;

    use super::*;

    #[tokio::test]
    async fn calls_wait_for_room_and_never_exceed_the_limit() {
        let budget = RunBudget::new(1.0);
        let call = |most_usd| PlannedCall {
            gateway: GatewayKind::OpenRouter,
            model: "m",
            most_usd,
        };
        let cost = |usd| Cost {
            usd,
            is_estimate: false,
        };
        assert!(budget.reserve(call(1.5)).await.is_err());
        let first = budget.reserve(call(0.6)).await.unwrap();
        assert!(budget.try_to_reserve(call(0.6)).is_none());
        let (second, ()) = tokio::join!(budget.reserve(call(0.6)), budget.settle(first, cost(0.1)));
        budget.settle(second.unwrap(), cost(0.5)).await;
        assert!(budget.reserve(call(0.6)).await.is_err());
        assert!(budget.reserve(call(0.4)).await.is_ok());
    }
}

//! Reads the written rules of a local checkout and tells how its code compares with them.

use std::collections::HashSet;
use std::fmt::{self, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::Crew;
use knightsaber_engine::knowledge::{
    CheckedClaim, Claim, Evidence, Kind, LeftOut, Outcome, Place, Repository,
};
use knightsaber_llm::{LlmError, ModelClient, Usage};

use crate::budget::RunBudget;
use crate::git;

/// As large as the server reads them. Larger rule files are named as left out, if they are there.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// The written rules of a checkout, and how its code compares with them.
#[derive(Debug)]
pub struct Reading {
    pub commit: String,
    pub files: usize,
    pub claims: Vec<CheckedClaim>,
    pub left_out: Vec<LeftOut>,
    pub usage: Usage,
    /// The limit that was reached before everything was read.
    pub stopped_by: Option<LlmError>,
}

/// Reads the committed state of the checkout.
pub async fn read(repo: &Path, model: ModelClient, budget: Arc<RunBudget>) -> Result<Reading> {
    let (repository, commit) = open(repo).await?;
    let crew = Crew::from(model.with_budget(budget));
    let known = HashSet::new();
    let mut parts = std::pin::pin!(repository.read(&crew, &known, &[]));
    let mut reading = Reading {
        commit,
        files: repository.rule_files().files.len(),
        claims: Vec::new(),
        left_out: repository.rule_files().left_out.clone(),
        usage: Usage::default(),
        stopped_by: None,
    };
    while let Some(part) = parts.next().await {
        let part = part?;
        reading.claims.extend(part.claims);
        reading.usage += part.usage;
        reading.stopped_by = reading.stopped_by.or(part.stopped_by);
        let unread = part.unread.into_iter().map(|path| LeftOut {
            path,
            reason: "the cost limit was reached before it was read".into(),
        });
        reading.left_out.extend(unread);
    }
    reading
        .claims
        .sort_by_key(|own| (own.claim.topic, own.claim.path.clone(), own.claim.lines));
    Ok(reading)
}

impl fmt::Display for Reading {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = format!("Rule files: {}, at commit {}\n", self.files, self.commit);
        if let Some(limit) = &self.stopped_by {
            let _ = writeln!(text, "This is only a part: {limit}");
        }
        describe(&mut text, &self.claims, &self.left_out);
        let _ = writeln!(
            text,
            "\nrules={} not_read={} cost_usd={:.4} unpriced_calls={}",
            self.claims.len(),
            self.left_out.len(),
            self.usage.cost_usd,
            self.usage.unpriced_calls
        );
        formatter.write_str(&printable(&text))
    }
}

/// Looks for rules that nobody wrote down, and returns them with what was rejected.
pub async fn find_unwritten(repo: &Path, model: ModelClient, limit_usd: f64) -> Result<String> {
    let (repository, commit) = open(repo).await?;
    let crew = Crew::from(model.with_budget(Arc::new(RunBudget::new(limit_usd))));
    let found = repository.find_unwritten(&crew, &[]).await?;

    let mut text = format!(
        "Unwritten rules: {}, at commit {commit}\n",
        found.rules.len()
    );
    for error in found.stopped_by.iter().chain(&found.failed_by) {
        let _ = writeln!(text, "This is only a part: {error}");
    }
    for rule in &found.rules {
        let _ = writeln!(text, "\n- {}\n  {}", rule.text, rule.describe());
        describe_places(&mut text, "For example", &rule.examples);
        describe_places(&mut text, "Exceptions", &rule.exceptions);
    }
    let _ = writeln!(text, "\nRejected: {}", found.dropped.len());
    for (rule, reason) in &found.dropped {
        let _ = writeln!(text, "- {rule} ({reason})");
    }
    let _ = writeln!(
        text,
        "\nrules={} rejected={} input_tokens={} output_tokens={} cost_usd={:.4} unpriced_calls={}",
        found.rules.len(),
        found.dropped.len(),
        found.usage.input_tokens,
        found.usage.output_tokens,
        found.usage.cost_usd,
        found.usage.unpriced_calls
    );
    Ok(printable(&text))
}

/// Reads what is committed, and tells at which commit.
async fn open(repo: &Path) -> Result<(Repository, String)> {
    let commit = git::run(repo, &["rev-parse", "--short", "HEAD"]).await?;
    let filter = ReviewFilter::new(&[])?;
    let reads = |path: &str| Repository::reads(path, &filter);
    let files = git::files(repo, "HEAD", MAX_FILE_BYTES, reads).await?;
    let repository = tokio::task::spawn_blocking(|| Repository::new(files))
        .await
        .context("could not look through the repository")?;
    let commit = String::from_utf8_lossy(&commit).trim().to_owned();
    Ok((repository, commit))
}

/// Paths, and what a model says about the code, can contain codes that control the terminal.
#[must_use]
pub fn printable(text: &str) -> String {
    text.replace(|c: char| c.is_control() && c != '\n', " ")
}

/// A path for a line of output. A line break in it would begin a line that looks like our own.
#[must_use]
pub fn one_line(path: &str) -> String {
    path.replace(char::is_control, " ")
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
        let reason = why_not_compared(&claim.kind);
        let _ = writeln!(text, "- {} ({}, {reason})", claim.text, source(claim));
    }
    if !left_out.is_empty() {
        let _ = writeln!(text, "\nNot read: {}", left_out.len());
    }
    for LeftOut { path, reason } in left_out {
        let _ = writeln!(text, "- {}: {reason}", one_line(path));
    }
}

/// Why a rule was not compared with the code.
pub(crate) fn why_not_compared(kind: &Kind) -> String {
    match kind {
        Kind::Workflow => "about how people or coding agents work".to_owned(),
        Kind::Enforced(by) => format!("already checked by {by}"),
        Kind::Vague | Kind::Review => "too general to check".to_owned(),
    }
}

/// How many places keep to a rule, in words.
pub(crate) fn measured(evidence: &Evidence) -> String {
    match evidence.outcome {
        Outcome::Unchecked => "Could not be checked.".to_owned(),
        _ => evidence.describe(),
    }
}

fn describe_evidence(text: &mut String, claim: &Claim, evidence: &Evidence) {
    let _ = writeln!(text, "  {} says: {}", source(claim), claim.quote);
    let _ = writeln!(text, "  Code: {}", measured(evidence));
    for (label, places) in [
        ("Breaks it", &evidence.against),
        ("For example", &evidence.follow),
    ] {
        describe_places(text, label, places);
    }
    if evidence.is_outdated {
        let _ = writeln!(text, "  The document looks out of date");
    }
    if !evidence.note.is_empty() {
        let _ = writeln!(text, "  Note: {}", evidence.note);
    }
    let _ = writeln!(text, "  Applies to: {}", claim.scope.describe());
}

fn describe_places(text: &mut String, label: &str, places: &[Place]) {
    if !places.is_empty() {
        let places = places.iter();
        let places = places.map(|Place { path, line }| format!("{}:{line}", one_line(path)));
        let _ = writeln!(text, "  {label}: {}", places.collect::<Vec<_>>().join(", "));
    }
}

fn source(claim: &Claim) -> String {
    format!("{}:{}", one_line(&claim.path), claim.lines.0)
}

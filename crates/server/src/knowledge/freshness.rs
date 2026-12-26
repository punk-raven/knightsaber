//! Hands the confirmed rules to a review, after a cheap look at whether their text still stands.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use knightsaber_core::finding::RuleId;
use knightsaber_engine::knowledge::{ConfirmedRule, RuleBook, RuleFile};
use knightsaber_github::RepoClient;
use sqlx::types::Json;

use super::store::{KnowledgeStore, Paused, SeenFile, StoredRule};
use crate::queue::Job;

/// The review downloads its files in the meantime, so this rarely costs any time.
const MAX_WAIT: Duration = Duration::from_secs(10);
const PARALLEL_REQUESTS: usize = 4;
/// GitHub lists no more than this many entries of one folder.
const FULL_FOLDER: usize = 1_000;

/// Never fails. Without an answer from GitHub, the rules are used as they were confirmed.
pub(crate) async fn rules_for_review(
    store: &KnowledgeStore,
    repo: &RepoClient,
    job: &Job,
) -> RuleBook {
    match try_rules(store, repo, job).await {
        Ok(rules) => rules,
        Err(error) => {
            tracing::warn!(%error, "reviewing without the rules of the repository");
            RuleBook::default()
        }
    }
}

async fn try_rules(store: &KnowledgeStore, repo: &RepoClient, job: &Job) -> sqlx::Result<RuleBook> {
    let confirmed = || store.confirmed(job.installation_id, job.repo_id);
    let mut rules = confirmed().await?;
    if rules.is_empty() {
        return Ok(RuleBook::default());
    }
    let refreshed = refresh(store, repo, job.repo_id, &rules);
    match tokio::time::timeout(MAX_WAIT, refreshed).await {
        Ok(Ok(false)) => {}
        Ok(Ok(true)) => rules = confirmed().await?,
        Ok(Err(error)) => {
            let error = format!("{error:#}");
            tracing::warn!(error, "could not check whether the rules have changed");
        }
        Err(_) => tracing::warn!("checking whether the rules have changed took too long"),
    }
    rules.retain(|rule| rule.paused.is_none());
    rules.sort_by_key(|rule| rule.claim.topic);
    Ok(RuleBook::new(
        rules.into_iter().map(confirmed_rule).collect(),
    ))
}

fn confirmed_rule(rule: StoredRule) -> ConfirmedRule {
    let Json(claim) = rule.claim;
    ConfirmedRule {
        id: RuleId(rule.id),
        source: format!("{}:{}", claim.path, claim.lines.0),
        text: claim.text,
        scope: claim.scope,
        allowed: rule.allowed_files,
    }
}

/// Compares the hashes that GitHub lists, and reads only files that have changed. Returns whether
/// anything has.
async fn refresh(
    store: &KnowledgeStore,
    repo: &RepoClient,
    repo_id: i64,
    rules: &[StoredRule],
) -> anyhow::Result<bool> {
    let seen = store.seen_files(repo_id).await?;
    let folders: BTreeSet<&str> = seen.iter().map(|file| parent(&file.path)).collect();
    let requests: Vec<_> = folders
        .into_iter()
        .map(|folder| async move { anyhow::Ok((folder, repo.folder(folder).await?)) })
        .collect();
    let listings: HashMap<&str, _> = stream::iter(requests)
        .buffer_unordered(PARALLEL_REQUESTS)
        .try_collect()
        .await?;
    let changed = seen.iter().filter_map(|file| {
        let listing = &listings[parent(&file.path)];
        let entry = listing.iter().find(|entry| entry.path == file.path);
        // A folder with more entries than GitHub lists says nothing about a file that is missing.
        if entry.is_none() && listing.len() >= FULL_FOLDER {
            return None;
        }
        let blob_sha = entry.map(|entry| entry.sha.clone()).unwrap_or_default();
        let is_same = !blob_sha.is_empty() && blob_sha == file.blob_sha;
        (!is_same).then(|| SeenFile {
            blob_sha,
            ..file.clone()
        })
    });
    let updates: Vec<_> = changed
        .map(|file| update(store, repo, repo_id, file, rules))
        .collect();
    let any = !updates.is_empty();
    stream::iter(updates)
        .buffer_unordered(PARALLEL_REQUESTS)
        .try_collect::<()>()
        .await?;
    Ok(any)
}

async fn update(
    store: &KnowledgeStore,
    repo: &RepoClient,
    repo_id: i64,
    file: SeenFile,
    rules: &[StoredRule],
) -> anyhow::Result<()> {
    let is_there = !file.blob_sha.is_empty();
    let content = if is_there {
        repo.file_content(&file.blob_sha).await?
    } else {
        None
    };
    let now = content.and_then(|text| RuleFile::read(&file.path, &file.folder, &text).ok());
    let own = rules.iter().filter(|rule| rule.claim.path == file.path);
    let places = own.map(|rule| {
        let lines = now.as_ref().and_then(|now| now.find(&rule.claim.source));
        (rule.id, lines.ok_or(Paused::of_gone(is_there)))
    });
    store
        .update_places(repo_id, &file, &places.collect())
        .await?;
    Ok(())
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

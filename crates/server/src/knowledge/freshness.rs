//! Hands what is known about a repository to a review: the rules that an admin wrote, and the
//! confirmed ones, after a cheap look at whether their text still stands.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use knightsaber_core::finding::RuleId;
use knightsaber_engine::knowledge::{Background, ConfirmedRule, RuleBook, RuleFile};
use knightsaber_github::{ReadLimits, RepoClient};
use sqlx::types::Json;

use super::own::ForReview;
use super::store::{KnowledgeStore, Paused, SeenFile, Standing, StoredRule};

/// The review downloads its files in the meantime, so this rarely costs any time.
const MAX_WAIT: Duration = Duration::from_secs(10);
const PARALLEL_REQUESTS: usize = 4;
/// GitHub lists no more than this many entries of one folder.
const FULL_FOLDER: usize = 1_000;

/// What a review gets to know.
#[derive(Debug, Default)]
pub(crate) struct Known {
    pub rules: RuleBook,
    pub background: Background,
    /// What the admin wrote, by its number, with the files that it is about.
    pub own: Vec<(i64, Vec<String>)>,
}

/// Never fails. Without an answer from GitHub, the rules are used as they were confirmed. `packed` are
/// the rules of packs to use besides.
pub(crate) async fn knowledge_for_review(
    store: &KnowledgeStore,
    repo: &RepoClient,
    installation_id: i64,
    repo_id: i64,
    packed: Vec<ConfirmedRule>,
) -> Known {
    let (own, confirmed) = tokio::join!(
        store.own_for_review(repo_id),
        confirmed_rules(store, repo, installation_id, repo_id),
    );
    let own = own.unwrap_or_else(|error| {
        tracing::warn!(%error, "reviewing without what the admin wrote");
        ForReview::default()
    });
    let confirmed = confirmed.unwrap_or_else(|error| {
        tracing::warn!(%error, "reviewing without the rules of the repository");
        Vec::new()
    });
    let mut rules = own.rules;
    rules.extend(confirmed);
    // Last, so that the rules of the team have the same numbers with and without them.
    rules.extend(packed);
    // They come from two tables and the program, so their own numbers can be the same.
    for (number, rule) in (1..).zip(&mut rules) {
        rule.id = RuleId(number);
    }
    Known {
        rules: RuleBook::new(rules),
        background: Background::new(own.background),
        own: own.entries,
    }
}

async fn confirmed_rules(
    store: &KnowledgeStore,
    repo: &RepoClient,
    installation_id: i64,
    repo_id: i64,
) -> sqlx::Result<Vec<ConfirmedRule>> {
    let confirmed = || store.confirmed(installation_id, repo_id);
    let mut rules = confirmed().await?;
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let refreshed = refresh(store, repo, repo_id, &rules);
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
    let guides = store.guide_names(repo_id).await?;
    let is_private = |rule: &StoredRule| guides.get(&rule.claim.path) == Some(&true);
    if rules.iter().any(is_private) && !is_closed(repo).await {
        rules.retain(|rule| !is_private(rule));
    }
    let is_from_guide = |rule: &StoredRule| guides.contains_key(&rule.claim.path);
    // The first ones win when there is no room for all, and those of the team come first.
    rules.sort_by_key(|rule| (is_from_guide(rule), rule.claim.topic));
    let rules = rules.into_iter();
    Ok(rules
        .map(|rule| confirmed_rule(is_from_guide(&rule), rule))
        .collect())
}

/// Whether only people who were let in can read the repository. It can have become public since a
/// private guide was added, and reviews show the rules of that.
async fn is_closed(repo: &RepoClient) -> bool {
    let limits = ReadLimits {
        time: MAX_WAIT,
        ..ReadLimits::default()
    };
    match repo.limited(limits).about().await {
        Ok(about) if about.is_closed => true,
        Ok(_) => {
            tracing::warn!("leaving out the rules of private guides in a repository that is not");
            false
        }
        Err(error) => {
            tracing::warn!(%error, "leaving out the rules of private guides");
            false
        }
    }
}

fn confirmed_rule(is_from_guide: bool, rule: StoredRule) -> ConfirmedRule {
    let key = Some(rule.key());
    let Json(claim) = rule.claim;
    ConfirmedRule {
        id: RuleId(rule.id),
        source: format!("{}:{}", claim.path, claim.lines.0),
        text: claim.text,
        rationale: claim.rationale,
        scope: claim.scope,
        allowed: rule.allowed_files,
        is_own: false,
        pack: None,
        key,
        is_from_guide,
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
        let place = now.as_ref().and_then(|now| {
            let lines = now.find(&rule.claim.source)?;
            Some(Standing {
                lines,
                rationale: rule.claim.rationale.still_in(now),
            })
        });
        (rule.id, place.ok_or(Paused::of_gone(is_there)))
    });
    store
        .update_places(repo_id, &file, &places.collect())
        .await?;
    Ok(())
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

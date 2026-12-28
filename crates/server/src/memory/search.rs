//! Finds the merged changes that a review should know about, and leaves out what no longer stands.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use knightsaber_engine::{MergedChange, hide_tokens};
use knightsaber_github::{RepoClient, Versions};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::{Embedder, Memories};
use crate::queue::{Job, PullId};

/// How many a review sees, and how long they are together.
const MOST_SHOWN: usize = 5;
const MOST_CHARS: usize = 3_000;
/// How many of each list are compared with the files of the repository.
pub(super) const MOST_COMPARED: i64 = 15;
/// How much of a description says what the change is about.
const DESCRIPTION_CHARS: usize = 500;
/// Softens the difference between the first places of the lists, as is usual when they are joined.
const RANK_OFFSET: f64 = 60.0;

/// What a review looks for.
#[derive(Debug)]
pub(crate) struct Question {
    pub(super) pull: PullId,
    pub(super) base_ref: String,
    title: String,
    /// The title and how the description begins, without code.
    pub(super) text: String,
    paths: Vec<String>,
}

/// What a review gets to know.
#[derive(Debug, Default)]
pub(crate) struct Found {
    pub changes: Vec<MergedChange>,
    /// What the search had to do without.
    pub note: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct Memory {
    number: i64,
    merged_at: OffsetDateTime,
    summary: String,
    files: Json<BTreeMap<String, String>>,
}

/// How the files of a memory look today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Same,
    Changed,
    /// None of the files is there any more.
    Gone,
}

impl Question {
    pub fn new<'a>(
        job: &Job,
        title: &str,
        description: &str,
        paths: impl Iterator<Item = &'a str>,
    ) -> Self {
        let title = hide_tokens(title).into_owned();
        Self {
            pull: job.pull(),
            base_ref: job.base_ref.clone(),
            text: format!("{title}\n{}", without_code(description)),
            title,
            paths: paths.map(str::to_owned).collect(),
        }
    }
}

/// Keeps the beginning of a description, without its blocks of code.
fn without_code(description: &str) -> String {
    let mut is_code = false;
    let lines = description.lines().filter(|line| {
        let is_fence = line.trim_start().starts_with("```");
        is_code ^= is_fence;
        !is_code && !is_fence
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    hide_tokens(&text).chars().take(DESCRIPTION_CHARS).collect()
}

impl Memories {
    /// Never fails, because a review is worth more than what it is told about others.
    pub async fn for_review(
        &self,
        repo: &RepoClient,
        question: &Question,
        embedder: Option<&Embedder>,
    ) -> Found {
        let found = self.find(repo, question, embedder).await;
        found.unwrap_or_else(|error| {
            let error = format!("{error:#}");
            tracing::warn!(error, "reviewing without earlier merged changes");
            Found {
                changes: Vec::new(),
                note: Some("Reviewed without looking at earlier merged changes.".to_owned()),
            }
        })
    }

    async fn find(
        &self,
        repo: &RepoClient,
        question: &Question,
        embedder: Option<&Embedder>,
    ) -> Result<Found> {
        let mut note = None;
        let by_meaning = match embedder {
            Some(embedder) => self.by_meaning(question, embedder).await,
            None => Ok(Vec::new()),
        };
        let by_meaning = by_meaning.unwrap_or_else(|error| {
            let error = format!("{error:#}");
            tracing::warn!(error, "looking for merged changes without their meaning");
            note = Some(
                "Earlier merged changes were searched only by files and words, because the search \
                 by meaning gave no answer."
                    .to_owned(),
            );
            Vec::new()
        });
        let lists = [
            self.by_files(question).await?,
            self.by_words(question).await?,
            by_meaning,
        ];
        let scores = joined(&lists);
        let numbers: Vec<i64> = scores.keys().copied().collect();
        if numbers.is_empty() {
            return Ok(Found {
                note,
                ..Found::default()
            });
        }
        let known = self.read(question, &numbers).await?;
        let now = self.files_now(repo, question, &known).await;
        let mut gone = Vec::new();
        let mut standing = Vec::new();
        for memory in known {
            match now.as_ref().map(|now| compare(&memory.files, now)) {
                Some(Standing::Gone) => gone.push(memory.number),
                Some(Standing::Same) => standing.push((false, memory)),
                // Without an answer from GitHub, nobody knows.
                Some(Standing::Changed) | None => standing.push((true, memory)),
            }
        }
        if !gone.is_empty() {
            tracing::info!(?gone, "forgetting merged changes whose files are gone");
            self.forget(question.pull.repo_id, &gone).await?;
        }
        Ok(Found {
            changes: choose(standing, &scores),
            note,
        })
    }

    /// Those that changed one of the same files, the newest first.
    async fn by_files(&self, question: &Question) -> sqlx::Result<Vec<i64>> {
        // A file that a quarter of all changes touch, such as a lock file, says nothing.
        sqlx::query_scalar(
            "WITH own AS (
                 SELECT number, merged_at, files FROM memories
                 WHERE repo_id = $1 AND base_ref = $2 AND number <> $3 AND summary IS NOT NULL
             ), hits AS (
                 SELECT number, merged_at, count(*) OVER (PARTITION BY path) AS spread
                 FROM own CROSS JOIN LATERAL jsonb_object_keys(files) AS path
                 WHERE path = ANY($4)
             )
             SELECT number FROM hits
             WHERE (SELECT count(*) FROM own) < 20
                OR spread * 4 <= (SELECT count(*) FROM own)
             GROUP BY number, merged_at ORDER BY merged_at DESC, number DESC LIMIT $5",
        )
        .bind(question.pull.repo_id)
        .bind(&question.base_ref)
        .bind(question.pull.number)
        .bind(&question.paths)
        .bind(MOST_COMPARED)
        .fetch_all(&self.pool)
        .await
    }

    /// Those that share at least two words with the change, one of them from its title. Rare words
    /// count more, and words of a quarter of all changes do not count.
    async fn by_words(&self, question: &Question) -> sqlx::Result<Vec<i64>> {
        sqlx::query_scalar(
            "WITH own AS (
                 SELECT number, merged_at, words FROM memories
                 WHERE repo_id = $1 AND base_ref = $2 AND number <> $3 AND summary IS NOT NULL
             ), total AS (
                 SELECT count(*) AS changes FROM own
             ), hits AS (
                 SELECT number, merged_at, word, count(*) OVER (PARTITION BY word) AS spread
                 FROM own CROSS JOIN LATERAL unnest(tsvector_to_array(words)) AS word
                 WHERE word = ANY(tsvector_to_array(to_tsvector('english', $4)))
             )
             SELECT number FROM hits, total
             WHERE changes < 20 OR spread * 4 <= changes
             GROUP BY number, merged_at
             HAVING count(*) >= 2
                AND bool_or(word = ANY(tsvector_to_array(to_tsvector('english', $5))))
             ORDER BY sum(ln(1 + changes::float8 / spread)) DESC, merged_at DESC, number DESC
             LIMIT $6",
        )
        .bind(question.pull.repo_id)
        .bind(&question.base_ref)
        .bind(question.pull.number)
        .bind(&question.text)
        .bind(&question.title)
        .bind(MOST_COMPARED)
        .fetch_all(&self.pool)
        .await
    }

    async fn read(&self, question: &Question, numbers: &[i64]) -> sqlx::Result<Vec<Memory>> {
        sqlx::query_as(
            "SELECT number, merged_at, summary, files FROM memories
             WHERE repo_id = $1 AND base_ref = $2 AND number = ANY($3) AND summary IS NOT NULL",
        )
        .bind(question.pull.repo_id)
        .bind(&question.base_ref)
        .bind(numbers)
        .fetch_all(&self.pool)
        .await
    }

    /// Asks GitHub for the files of the base branch. `None` when it gives no answer.
    async fn files_now(
        &self,
        repo: &RepoClient,
        question: &Question,
        known: &[Memory],
    ) -> Option<Versions> {
        let paths: HashSet<&str> = known
            .iter()
            .flat_map(|memory| memory.files.keys().map(String::as_str))
            .collect();
        let found = async {
            let Some(commit) = repo.branch_commit(&question.base_ref).await? else {
                return Ok(None);
            };
            let versions = repo.versions(&commit, |path| paths.contains(path));
            versions.await.map(Some)
        };
        found.await.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not check whether merged changes still stand");
            None
        })
    }

    /// Notes what a review was told. The time is only for people, so that a memory never gains
    /// anything by being used.
    pub async fn note_use(&self, job: &Job, changes: &[MergedChange]) -> sqlx::Result<()> {
        let numbers: Vec<i64> = changes.iter().map(|change| change.number).collect();
        sqlx::query(
            "WITH seen AS (
                 UPDATE memories SET last_used_at = now()
                 WHERE repo_id = $3 AND number = ANY($4)
             )
             UPDATE reviews SET memories = $4 WHERE id = $1 AND claim = $2",
        )
        .bind(job.id)
        .bind(job.claim)
        .bind(job.repo_id)
        .bind(numbers)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Adds up the places in all lists. Whatever is high in one of them, or in several, wins.
fn joined(lists: &[Vec<i64>]) -> HashMap<i64, f64> {
    let mut scores = HashMap::new();
    for list in lists {
        for (rank, number) in (1_u32..).zip(list) {
            *scores.entry(*number).or_default() += 1.0 / (RANK_OFFSET + f64::from(rank));
        }
    }
    scores
}

fn compare(before: &BTreeMap<String, String>, now: &Versions) -> Standing {
    let mut existed = before.iter().filter(|(_, version)| !version.is_empty());
    let is_there = |path: &String| now.files.contains_key(path) || !now.is_complete;
    if existed.clone().next().is_some() && !existed.any(|(path, _)| is_there(path)) {
        return Standing::Gone;
    }
    let is_same = |(path, version): (&String, &String)| match now.files.get(path) {
        Some(now) => now == version,
        None => version.is_empty() && now.is_complete,
    };
    if before.iter().all(is_same) {
        Standing::Same
    } else {
        Standing::Changed
    }
}

/// Picks the best ones, first among those that still stand, and puts the newest merge first.
fn choose(mut known: Vec<(bool, Memory)>, scores: &HashMap<i64, f64>) -> Vec<MergedChange> {
    let score = |memory: &Memory| scores.get(&memory.number).copied().unwrap_or_default();
    known.sort_by(|(one_is_old, one), (other_is_old, other)| {
        one_is_old
            .cmp(other_is_old)
            .then(score(other).total_cmp(&score(one)))
            .then(other.merged_at.cmp(&one.merged_at))
    });
    let mut left = MOST_CHARS;
    known.retain(|(_, memory)| {
        let length = memory.summary.chars().count();
        let fits = length <= left;
        left -= if fits { length } else { 0 };
        fits
    });
    known.truncate(MOST_SHOWN);
    known.sort_by_key(|(_, memory)| std::cmp::Reverse((memory.merged_at, memory.number)));
    let chosen = known.into_iter().map(|(is_outdated, memory)| MergedChange {
        number: memory.number,
        merged_on: memory.merged_at.date().to_string(),
        summary: memory.summary,
        is_outdated,
    });
    chosen.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        let files = files.iter();
        files
            .map(|(path, version)| ((*path).into(), (*version).into()))
            .collect()
    }

    #[test]
    fn a_memory_stands_only_while_its_files_do() {
        let now = |files: &[(&str, &str)], is_complete| Versions {
            files: versions(files).into_iter().collect(),
            is_complete,
        };
        let before = versions(&[("a.py", "1"), ("b.py", "1"), ("old.py", "")]);
        let same = [("a.py", "1"), ("b.py", "1")];
        assert_eq!(compare(&before, &now(&same, true)), Standing::Same);
        let one_gone = [("a.py", "1")];
        assert_eq!(compare(&before, &now(&one_gone, true)), Standing::Changed);
        assert_eq!(compare(&before, &now(&[], true)), Standing::Gone);
        assert_eq!(
            compare(&before, &now(&[], false)),
            Standing::Changed,
            "GitHub did not list everything"
        );
        let back = [("a.py", "1"), ("b.py", "1"), ("old.py", "2")];
        assert_eq!(compare(&before, &now(&back, true)), Standing::Changed);
        let removed = versions(&[("old.py", "")]);
        assert_eq!(compare(&removed, &now(&[], true)), Standing::Same);
    }

    fn memory(number: i64, length: usize) -> Memory {
        Memory {
            number,
            merged_at: OffsetDateTime::UNIX_EPOCH + time::Duration::days(number),
            summary: "a".repeat(length),
            files: Json(BTreeMap::new()),
        }
    }

    fn chosen(known: Vec<(bool, Memory)>, scores: &[(i64, f64)]) -> Vec<i64> {
        let changes = choose(known, &scores.iter().copied().collect());
        changes.iter().map(|change| change.number).collect()
    }

    #[test]
    fn a_review_sees_few_the_newest_first_and_outdated_ones_only_if_there_is_room() {
        let known = (1..=8).map(|number| (number == 8, memory(number, 10)));
        let scores: Vec<_> = (1..=8).map(|number| (number, number as f64)).collect();
        assert_eq!(chosen(known.collect(), &scores), [7, 6, 5, 4, 3]);
        let long = (1..=4).map(|number| (false, memory(number, 1_000)));
        assert_eq!(chosen(long.collect(), &scores), [4, 3, 2]);
        let few = vec![(true, memory(8, 10)), (false, memory(1, 10))];
        assert_eq!(chosen(few, &scores), [8, 1]);
    }

    #[test]
    fn the_places_in_all_lists_count() {
        let scores = joined(&[vec![1, 2, 3], vec![4, 2]]);
        assert!(scores[&2] > scores[&1], "{scores:?}");
        assert!(scores[&1] > scores[&3], "{scores:?}");
    }

    #[test]
    fn a_question_holds_no_code() {
        let text = "Moves prices.\n```py\nsecret_code()\n```\nDone.";
        assert_eq!(without_code(text), "Moves prices.\nDone.");
        assert_eq!(without_code(&"a".repeat(900)).len(), DESCRIPTION_CHARS);
    }
}

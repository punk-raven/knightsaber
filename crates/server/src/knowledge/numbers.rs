//! How often each rule fired, and what became of it. Everything is counted from the stored reviews when
//! somebody opens the page, so there is nothing to keep in step. Nothing here changes a review.

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use super::own::OwnKnowledge;
use super::store::{KnowledgeStore, StoredRule};

/// Half of the time that reviews are kept unless somebody changes it, so that none of the counted
/// ones is gone already.
pub(crate) const COUNTED_DAYS: i32 = 90;
/// One or two people who disagree once say little about a rule.
const MIN_REJECTED: i64 = 5;
/// A rule is mostly rejected when it was rejected this many times as often as it was fixed.
const TIMES_FIXED: i64 = 3;

/// The key of a rule from a file. Its row stays the same as long as its text does.
pub(crate) fn file_key(id: i64) -> String {
    format!("file:{id}")
}

impl StoredRule {
    pub fn key(&self) -> String {
        file_key(self.id)
    }
}

impl OwnKnowledge {
    /// Changes with the text, because what people said about the old words says little about the new
    /// ones.
    pub fn key(&self) -> String {
        let text = Sha256::digest(&self.text);
        format!("own:{}:{}", self.id, hex::encode(&text[..8]))
    }
}

/// What became of the findings of a rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct Numbers {
    /// Different findings that people saw. One counts once for a pull request.
    pub fired: i64,
    /// Those that a later push resolved.
    pub fixed: i64,
    /// Those that somebody called wrong, trivial or not worth fixing.
    pub rejected: i64,
    /// The part of the rejected ones that is wrong.
    pub wrong: i64,
    /// The same for findings from after somebody decided to keep the rule.
    fixed_since: i64,
    rejected_since: i64,
}

impl Numbers {
    pub fn is_mostly_rejected(&self) -> bool {
        self.rejected_since >= MIN_REJECTED && self.rejected_since >= TIMES_FIXED * self.fixed_since
    }
}

impl KnowledgeStore {
    /// Counts for each rule that fired, by its key or its id in a pack.
    ///
    /// A finding is fixed when the newest review no longer lists it, or when somebody said so and the
    /// code agreed. Reviews that were posted and those that were only saved do not know of each other,
    /// so each is compared with the newest of its kind.
    pub async fn numbers(&self) -> sqlx::Result<HashMap<String, Numbers>> {
        #[derive(sqlx::FromRow)]
        struct Counted {
            rule: String,
            #[sqlx(flatten)]
            numbers: Numbers,
        }
        let counted: Vec<Counted> = sqlx::query_as(COUNT)
            .bind(COUNTED_DAYS)
            .fetch_all(self.pool())
            .await?;
        let counted = counted.into_iter();
        Ok(counted.map(|own| (own.rule, own.numbers)).collect())
    }

    /// Counts the used ones among these rules from files, for each repository.
    pub async fn used_by_repo(
        &self,
        keys: impl Iterator<Item = &String>,
    ) -> sqlx::Result<Vec<(i64, String, i64)>> {
        let ids = keys.filter_map(|key| key.strip_prefix("file:")?.parse().ok());
        sqlx::query_as(
            "SELECT repo_id, sweeps.repo, count(*) FROM rules JOIN sweeps USING (repo_id)
             WHERE rules.id = ANY($1) AND decision = 'in_use' AND paused IS NULL
               AND sweeps.repo IS NOT NULL
               AND repo_id NOT IN (SELECT repo_id FROM missing_repos)
             GROUP BY repo_id, sweeps.repo ORDER BY lower(sweeps.repo), repo_id",
        )
        .bind(ids.collect::<Vec<i64>>())
        .fetch_all(self.pool())
        .await
    }

    /// Notes that somebody wants to use these rules, whatever was rejected until now.
    pub async fn keep(&self, rules: &[String]) -> sqlx::Result<()> {
        sqlx::query(
            "WITH old AS (
                 -- No finding from before that is counted any more.
                 DELETE FROM kept_rules
                 WHERE kept_at < now() - make_interval(days => $2) AND rule <> ALL($1)
             )
             INSERT INTO kept_rules (rule) SELECT DISTINCT unnest($1)
             ON CONFLICT (rule) DO UPDATE SET kept_at = now()",
        )
        .bind(rules)
        .bind(COUNTED_DAYS)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

/// The condition for `findings` is that of the index `reviews_with_rules`. The first two steps are
/// materialized, so that Postgres looks for a newer review once for each review, and sorts a few words
/// for each finding and not all of its text.
const COUNT: &str = "
    WITH seen AS MATERIALIZED (
        SELECT repo_id, number, finished_at, findings,
               NOT EXISTS (
                   SELECT FROM reviews AS newer
                   WHERE newer.repo_id = own.repo_id AND newer.number = own.number
                     AND newer.status = own.status AND newer.finished_at > own.finished_at
               ) AS is_newest
        FROM reviews AS own
        WHERE finished_at > now() - make_interval(days => $1) AND status IN ('posted', 'saved')
          AND findings @? '$[*].rule ? (exists(@.team_rule) || exists(@.pack_rule))'
    ), named AS MATERIALIZED (
        SELECT COALESCE(item #>> '{rule,pack_rule}', item #>> '{rule,team_rule}') AS rule,
               repo_id, number, item ->> 'fingerprint' AS fingerprint, finished_at, is_newest,
               item ->> 'mark' AS mark, item -> 'carried' IS NOT DISTINCT FROM 'true' AS is_carried
        FROM seen, jsonb_array_elements(findings) AS item
    ), found AS (
        SELECT rule, repo_id, number, fingerprint,
               min(finished_at) AS reported_at, bool_or(is_newest) AS is_listed,
               bool_or(mark = 'wrong') IS TRUE AS is_wrong,
               bool_or(mark = 'trivial') IS TRUE AS is_trivial
        FROM named WHERE rule IS NOT NULL
        GROUP BY rule, repo_id, number, fingerprint
        -- One that was reported before that time is only listed again.
        HAVING NOT bool_and(is_carried)
    ), judged AS (
        SELECT rule, reported_at, is_wrong OR kind IS NOT DISTINCT FROM 'wrong' AS is_wrong,
               is_wrong OR is_trivial OR COALESCE(kind IN ('wrong', 'set_aside'), false)
                   AS is_rejected,
               NOT is_listed OR kind IS NOT DISTINCT FROM 'fixed' AS is_gone
        FROM found LEFT JOIN finding_decisions USING (repo_id, number, fingerprint)
    ), dated AS (
        SELECT judged.*, is_gone AND NOT is_rejected AS is_fixed,
               kept_at IS NULL OR reported_at > kept_at AS is_since
        FROM judged LEFT JOIN kept_rules USING (rule)
    )
    SELECT rule, count(*) AS fired,
           count(*) FILTER (WHERE is_fixed) AS fixed,
           count(*) FILTER (WHERE is_rejected) AS rejected,
           count(*) FILTER (WHERE is_wrong) AS wrong,
           count(*) FILTER (WHERE is_fixed AND is_since) AS fixed_since,
           count(*) FILTER (WHERE is_rejected AND is_since) AS rejected_since
    FROM dated GROUP BY rule";

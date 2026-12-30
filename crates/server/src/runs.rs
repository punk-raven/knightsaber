//! What the Logs and Reviews pages read: every review and every reading of rules, with what their
//! calls to models took.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use knightsaber_engine::{Clarity, Summary};
use knightsaber_llm::{CallId, CallProblem, CallStep};
use sqlx::types::{Json, Text};
use sqlx::{PgPool, Postgres, QueryBuilder};
use time::OffsetDateTime;

use crate::calls::Work;
use crate::providers::Names;
use crate::queue::NewReview;
use crate::record::{StoredDrop, StoredFinding};
use crate::scans::Scans;
use crate::tickets::TicketCheck;

#[cfg(test)]
mod tests;

/// Reviews and readings in one shape. A `result` is the name of a [`RunResult`].
const RUNS: &str = "
    SELECT id AS review_id, NULL::bigint AS reading_id, repo_id, repo, number, title, author,
           CASE WHEN status IN ('queued', 'running', 'publishing') THEN 'running'
                WHEN status = 'failed' THEN 'failed'
                WHEN status IN ('posted', 'saved') AND is_partial THEN 'partial'
                WHEN status IN ('posted', 'saved') THEN 'done'
                ELSE 'skipped' END AS result,
           CASE WHEN status IN ('skipped', 'closed', 'superseded', 'waiting') THEN status::text
                WHEN status = 'queued' AND over_limit THEN 'over_limit'
                WHEN status = 'queued' THEN 'queued' END AS pause,
           error, notes, findings, NULL::integer AS rule_count, spent_usd,
           NULLIF(input_tokens, 0) AS input_tokens, NULLIF(output_tokens, 0) AS output_tokens,
           created_at, false AS is_search
    FROM reviews
    UNION ALL
    SELECT NULL, id, repo_id, repo, NULL, NULL, NULL,
           CASE status WHEN 'queued' THEN 'running' WHEN 'cancelled' THEN 'skipped'
                       ELSE status::text END,
           CASE WHEN status IN ('cancelled', 'queued') THEN status::text END,
           error, '{}', '[]', rule_count, spent_usd, NULL, NULL, created_at,
           kind = 'unwritten'
    FROM rule_readings";

/// The place of a run in the list, newest first.
const POSITION: &str =
    "run.created_at, run.review_id IS NULL, COALESCE(run.review_id, run.reading_id)";

/// The weight of a finding `item`, by the name of a [`Weight`]. Those that an earlier review showed
/// first have none, because they count there.
const WEIGHT: &str = "
    CASE WHEN (item ->> 'carried')::boolean THEN NULL
         WHEN item ->> 'kind' = 'minor' OR item ->> 'severity' = 'suggestion' THEN 'minor'
         ELSE item ->> 'severity' END";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunKind {
    Review,
    Reading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum RunResult {
    /// It has begun or waits for its turn.
    Running,
    Done,
    /// Done, but not with everything, for example because of a spending limit.
    Partial,
    Failed,
    /// There was nothing to do, it was replaced or cancelled, or a person has to allow it.
    Skipped,
}

/// Why a run does nothing at the moment, or never did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum Pause {
    /// It waits for its turn.
    Queued,
    /// It waits for the next day, because the daily spending limit was reached.
    OverLimit,
    /// Nothing changed that needs a review.
    Skipped,
    /// The pull request is closed or a draft.
    Closed,
    /// A newer commit took its place.
    Superseded,
    /// Someone with write access has to ask for it.
    Waiting,
    Cancelled,
}

/// How much a finding matters to a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub(crate) enum Weight {
    MustFix,
    ShouldFix,
    Minor,
}

/// Which runs to look at. The default is all of them.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunFilter {
    pub kind: Option<RunKind>,
    /// Empty for all.
    pub repo_ids: Vec<i64>,
    pub result: Option<RunResult>,
    /// Only those that were asked for in the last days.
    pub days: Option<u32>,
    /// A part of a title, or the number of a pull request, also as `#7`.
    pub search: String,
    pub author: Option<String>,
    /// Only reviews that found something like this.
    pub weight: Option<Weight>,
}

/// Where the next page of the list begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    created_at: OffsetDateTime,
    work: Work,
}

impl fmt::Display for Position {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Postgres keeps no more than microseconds.
        let time = self.created_at.unix_timestamp_nanos() / 1_000;
        match self.work {
            Work::Review(id) => write!(formatter, "{time}-review-{id}"),
            Work::Reading(id) => write!(formatter, "{time}-reading-{id}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("this is not a position in a list")]
pub(crate) struct NoPosition;

impl FromStr for Position {
    type Err = NoPosition;

    fn from_str(text: &str) -> Result<Self, NoPosition> {
        let parse = || {
            let (time, rest) = text.split_once('-')?;
            let (kind, id) = rest.split_once('-')?;
            let id = id.parse().ok()?;
            let nanos = time.parse::<i128>().ok()?.checked_mul(1_000)?;
            Some(Self {
                created_at: OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()?,
                work: match kind {
                    "review" => Work::Review(id),
                    "reading" => Work::Reading(id),
                    _ => return None,
                },
            })
        };
        parse().ok_or(NoPosition)
    }
}

/// One review or reading in a list.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Run {
    review_id: Option<i64>,
    reading_id: Option<i64>,
    pub repo: String,
    /// Only a review has a pull request, and only one from after they were stored has the title and
    /// the author.
    pub number: Option<i64>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub result: RunResult,
    pub pause: Option<Pause>,
    pub error: Option<String>,
    /// What it had to do without.
    pub notes: Vec<String>,
    pub must_fix: i64,
    pub should_fix: i64,
    pub minor: i64,
    /// Findings that an earlier review showed first. They are not part of the numbers above.
    pub still_open: i64,
    /// How many of the new findings a person has marked.
    pub marked: i64,
    /// A reading that looks for unwritten rules.
    pub is_search: bool,
    /// How many rules a reading read or compared with the code, or suggests.
    pub rule_count: Option<i32>,
    #[sqlx(flatten)]
    pub spent: Spent,
    pub created_at: OffsetDateTime,
}

/// What a run took, with all attempts.
#[derive(Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct Spent {
    /// None for a run from before calls were recorded.
    pub calls: i64,
    pub turns: i64,
    /// Missing when nothing is known about them.
    pub input_tokens: Option<i64>,
    /// Includes the thinking.
    pub output_tokens: Option<i64>,
    /// What is known of the thinking. It is more than this when `hides_thinking`.
    pub thinking_tokens: Option<i64>,
    /// Some calls went to a provider that does not report the thinking.
    pub hides_thinking: bool,
    /// Can be more than its calls cost together, because a call that was interrupted leaves no record
    /// but may have to be paid.
    pub cost_usd: f64,
    /// How long it worked, without the waiting between attempts.
    pub worked_ms: i64,
}

/// One call to a model.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Call {
    pub id: i64,
    review_id: Option<i64>,
    /// Tells the attempts of a run apart.
    pub claim: i32,
    pub step: Text<CallStep>,
    pub part: Option<i32>,
    /// The custom prompt that it was made for.
    pub prompt_id: Option<i64>,
    /// The name that this prompt had at that time.
    pub prompt_name: Option<String>,
    /// Its step has a prompt of its own for this repository.
    pub is_repo_prompt: bool,
    gateway: String,
    /// The name of the provider for people.
    #[sqlx(skip)]
    pub provider: String,
    pub model: String,
    pub input_tokens: i64,
    /// Includes the thinking.
    pub output_tokens: i64,
    /// Missing when the provider does not report it.
    pub thinking_tokens: Option<i64>,
    pub turns: i32,
    /// Since its attempt began.
    pub offset_ms: i64,
    pub duration_ms: i64,
    pub cost_usd: f64,
    /// The part of it that the provider did not report.
    pub estimated_usd: f64,
    /// Why there is no answer.
    pub problem: Option<Text<CallProblem>>,
    pub asked_again: Option<Text<CallProblem>>,
    /// What each provider that was asked had to do with it, in turn.
    #[sqlx(skip)]
    pub shares: Vec<CallShare>,
}

/// What a custom prompt has cost, with the checks of what it found.
#[derive(Debug, Clone, Copy, Default, PartialEq, sqlx::FromRow)]
pub(crate) struct PromptCost {
    pub usd: f64,
    pub reviews: i64,
}

/// The part of a call that one provider had.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct CallShare {
    call_id: i64,
    gateway: String,
    /// The name of the provider for people.
    #[sqlx(skip)]
    pub provider: String,
    pub model: String,
    pub input_tokens: i64,
    /// Includes the thinking.
    pub output_tokens: i64,
    /// Missing when the provider does not report it.
    pub thinking_tokens: Option<i64>,
    pub turns: i32,
    pub cost_usd: f64,
    /// The part of it that the provider did not report.
    pub estimated_usd: f64,
    /// Why this provider gave no answer.
    pub problem: Option<Text<CallProblem>>,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct Totals {
    pub runs: i64,
    pub failed: i64,
    /// Read and written, as far as they are known.
    pub tokens: i64,
    pub cost_usd: f64,
}

/// How the reviews of the last seven days went, and what people think of all findings.
#[derive(Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct Overview {
    /// Those that ended with a result or failed.
    pub reviews: i64,
    /// The average of those with a result, as far as their calls are known.
    pub worked_ms: Option<f64>,
    pub useful: i64,
    pub marked: i64,
    pub unmarked: i64,
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct RepoRuns {
    pub repo_id: i64,
    pub repo: String,
    pub runs: i64,
}

/// One of the reviews of the same pull request.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Sibling {
    pub id: i64,
    /// A mark of a finding names it.
    pub claim: i32,
    pub created_at: OffsetDateTime,
    /// Only a review that has ended keeps its findings.
    pub is_finished: bool,
    /// It has a result that later reviews build on.
    pub is_done: bool,
    pub findings: Json<Vec<StoredFinding>>,
}

/// What is stored about one review.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ReviewDetails {
    pub id: i64,
    /// A mark of a finding names it.
    pub claim: i32,
    /// Only the findings of a review that has ended can be marked.
    pub is_finished: bool,
    pub installation_id: i64,
    pub repo_id: i64,
    pub head_sha: String,
    pub head_ref: Option<String>,
    pub base_ref: String,
    pub summary: Option<Json<Summary>>,
    pub findings: Json<Vec<StoredFinding>>,
    pub dropped: Json<Vec<StoredDrop>>,
    pub notes: Vec<String>,
    /// The merged pull requests that it was told about.
    pub memories: Vec<i64>,
    /// The ids of the providers that answered.
    gateways: Vec<String>,
    /// Their names for people.
    #[sqlx(skip)]
    pub providers: Vec<String>,
    /// Missing when the scanners did not run.
    pub scans: Option<Json<Scans>>,
    /// Missing when the change was not compared with an issue.
    pub tickets: Option<Json<TicketCheck>>,
    /// Missing when nothing was compared.
    pub clarity: Option<Json<Clarity>>,
}

/// One review with everything its page shows.
#[derive(Debug)]
pub(crate) struct ReviewPage {
    pub run: Run,
    pub review: ReviewDetails,
    /// Its own calls, and those of earlier reviews that led to findings which are still open.
    pub calls: Vec<Call>,
}

#[derive(Debug, Clone)]
pub(crate) struct Runs {
    pool: PgPool,
}

impl Run {
    pub fn work(&self) -> Work {
        match (self.review_id, self.reading_id) {
            (Some(id), _) => Work::Review(id),
            (None, id) => Work::Reading(id.unwrap_or_default()),
        }
    }

    pub fn position(&self) -> Position {
        Position {
            created_at: self.created_at,
            work: self.work(),
        }
    }
}

impl ReviewPage {
    /// The calls of this review alone.
    pub fn own_calls(&self) -> impl Iterator<Item = &Call> {
        let own = |call: &&Call| call.review_id == Some(self.review.id);
        self.calls.iter().filter(own)
    }

    /// Returns a call that a finding names. One of a deleted review is gone.
    pub fn call(&self, id: CallId) -> Option<&Call> {
        self.calls.iter().find(|call| call.id == id.0)
    }

    /// Counts the findings that a call was about, also those that were left out, so that a page can
    /// divide the call among them. A call of an earlier review was also about findings that are not
    /// listed here, so its share is unknown.
    pub fn shared_by(&self, call: &Call) -> Option<usize> {
        if call.review_id != Some(self.review.id) {
            return None;
        }
        let findings = self.review.findings.iter().map(|finding| finding.calls);
        let dropped = self.review.dropped.iter().map(|dropped| dropped.calls);
        let all = findings.chain(dropped);
        Some(
            all.filter(|calls| calls.iter().any(|id| id.0 == call.id))
                .count(),
        )
    }
}

impl RunFilter {
    /// Adds the conditions for a `run`.
    fn push_to(&self, query: &mut QueryBuilder<Postgres>) {
        query.push(" WHERE true");
        match self.kind {
            Some(RunKind::Review) => drop(query.push(" AND run.review_id IS NOT NULL")),
            Some(RunKind::Reading) => drop(query.push(" AND run.reading_id IS NOT NULL")),
            None => {}
        }
        if !self.repo_ids.is_empty() {
            query.push(" AND run.repo_id = ANY(");
            query.push_bind(self.repo_ids.clone()).push(")");
        }
        if let Some(result) = self.result {
            query.push(" AND run.result = ").push_bind(result);
        }
        if let Some(days) = self.days {
            let days = i32::try_from(days).unwrap_or(i32::MAX);
            query.push(" AND run.created_at >= now() - make_interval(days => ");
            query.push_bind(days).push(")");
        }
        let search = self.search.trim();
        if !search.is_empty() {
            query.push(" AND (strpos(lower(run.title), lower(");
            query.push_bind(search.replace('\0', "")).push(")) > 0");
            let number = search.strip_prefix('#').unwrap_or(search);
            if let Ok(number) = number.parse::<i64>() {
                query.push(" OR run.number = ").push_bind(number);
            }
            query.push(")");
        }
        if let Some(author) = &self.author {
            query.push(" AND run.author = ").push_bind(author.clone());
        }
        if let Some(weight) = self.weight {
            query
                .push(" AND EXISTS (SELECT FROM jsonb_array_elements(run.findings) AS item WHERE ");
            query.push(WEIGHT).push(" = ").push_bind(weight).push(")");
        }
    }
}

impl Runs {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Lists runs, the newest first, `after` the last one of the page before.
    pub async fn list(
        &self,
        filter: &RunFilter,
        after: Option<Position>,
        limit: i64,
    ) -> sqlx::Result<Vec<Run>> {
        let mut page = Self::page();
        filter.push_to(&mut page);
        if let Some(Position { created_at, work }) = after {
            let (review_id, reading_id) = work.ids();
            page.push(format_args!(" AND ({POSITION}) < ("));
            page.push_bind(created_at).push(", ");
            page.push_bind(review_id.is_none()).push(", ");
            page.push_bind(review_id.or(reading_id)).push(")");
        }
        page.push(format_args!(" ORDER BY ({POSITION}) DESC LIMIT "));
        page.push_bind(limit);
        self.runs_of(page).await
    }

    /// Adds up the runs of all pages of a list.
    pub async fn totals(&self, filter: &RunFilter) -> sqlx::Result<Totals> {
        let mut query = QueryBuilder::new(format!(
            "SELECT count(*) AS runs, count(*) FILTER (WHERE run.result = 'failed') AS failed,
                    COALESCE(sum(COALESCE(
                        (SELECT sum(call.input_tokens + call.output_tokens) FROM model_calls AS call
                         WHERE call.review_id = run.review_id OR call.reading_id = run.reading_id),
                        run.input_tokens + run.output_tokens
                    )), 0)::bigint AS tokens,
                    COALESCE(sum(run.spent_usd), 0) AS cost_usd
             FROM ({RUNS}) AS run"
        ));
        filter.push_to(&mut query);
        query.build_query_as().fetch_one(&self.pool).await
    }

    /// Adds up the reviews of one repository, or of all.
    pub async fn overview(&self, repo_id: Option<i64>) -> sqlx::Result<Overview> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH recent AS (
                 SELECT id, status FROM reviews
                 WHERE created_at >= now() - interval '7 days'
                   AND status IN ('posted', 'saved', 'failed')
                   AND ($1::bigint IS NULL OR repo_id = $1)
             ), worked AS (
                 SELECT sum(ended_ms) AS ms
                 FROM (SELECT call.review_id, max(call.offset_ms + call.duration_ms) AS ended_ms
                       FROM recent JOIN model_calls AS call ON call.review_id = recent.id
                       WHERE recent.status <> 'failed'
                       GROUP BY call.review_id, call.claim) AS attempt
                 GROUP BY review_id
             ), found AS (
                 SELECT item ->> 'mark' AS mark
                 FROM reviews, jsonb_array_elements(findings) AS item
                 WHERE status IN ('posted', 'saved') AND ({WEIGHT}) IS NOT NULL
                   AND ($1::bigint IS NULL OR repo_id = $1)
             )
             SELECT (SELECT count(*) FROM recent) AS reviews,
                    (SELECT avg(ms)::float8 FROM worked) AS worked_ms,
                    (SELECT count(*) FROM found WHERE mark = 'useful') AS useful,
                    (SELECT count(*) FROM found WHERE mark IS NOT NULL) AS marked,
                    (SELECT count(*) FROM found WHERE mark IS NULL) AS unmarked"
        )))
        .bind(repo_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Lists the repositories of the runs by name, with the number of runs.
    pub async fn repos(&self, filter: &RunFilter) -> sqlx::Result<Vec<RepoRuns>> {
        let mut query = QueryBuilder::new(format!(
            "SELECT run.repo_id, count(*) AS runs,
                    -- The latest name of a renamed one.
                    (array_agg(run.repo ORDER BY run.created_at DESC))[1] AS repo
             FROM ({RUNS}) AS run"
        ));
        filter.push_to(&mut query);
        query.push(" GROUP BY run.repo_id ORDER BY repo, run.repo_id");
        query.build_query_as().fetch_all(&self.pool).await
    }

    /// Lists who opened the pull requests of the runs.
    pub async fn authors(&self, filter: &RunFilter) -> sqlx::Result<Vec<String>> {
        let mut query =
            QueryBuilder::new(format!("SELECT DISTINCT run.author FROM ({RUNS}) AS run"));
        filter.push_to(&mut query);
        query.push(" AND run.author IS NOT NULL ORDER BY run.author");
        query.build_query_scalar().fetch_all(&self.pool).await
    }

    /// Returns one run with its calls in the order they were made.
    pub async fn run(&self, work: Work) -> sqlx::Result<Option<(Run, Vec<Call>)>> {
        let Some(run) = self.find(work).await? else {
            return Ok(None);
        };
        Ok(Some((run, self.calls(work, &[]).await?)))
    }

    /// Returns what the scanners did in a review, if they ran.
    pub async fn scans(&self, review: i64) -> sqlx::Result<Option<Scans>> {
        let scans: Option<Option<Json<Scans>>> =
            sqlx::query_scalar("SELECT scans FROM reviews WHERE id = $1")
                .bind(review)
                .fetch_optional(&self.pool)
                .await?;
        Ok(scans.flatten().map(|Json(scans)| scans))
    }

    pub async fn review(&self, id: i64) -> sqlx::Result<Option<ReviewPage>> {
        let work = Work::Review(id);
        let review: Option<ReviewDetails> = sqlx::query_as(
            "SELECT id, claim, finished_at IS NOT NULL AS is_finished, installation_id, repo_id,
                    head_sha, head_ref, base_ref, summary, findings, dropped, notes,
                    memories, gateways, scans, tickets, clarity
             FROM reviews WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let (Some(mut review), Some(run)) = (review, self.find(work).await?) else {
            return Ok(None);
        };
        let names = Names::load(&self.pool).await?;
        let gateways = review.gateways.iter();
        review.providers = gateways.map(|id| names.of_id(id)).collect();
        let carried = review.findings.iter().filter(|finding| finding.carried);
        let earlier: Vec<_> = carried
            .flat_map(|finding| finding.calls.iter())
            .map(|call| call.0)
            .collect();
        let calls = self.calls(work, &earlier).await?;
        Ok(Some(ReviewPage { run, review, calls }))
    }

    /// Lists all reviews of the pull request that a review is about, the oldest first.
    pub async fn siblings(&self, review: i64) -> sqlx::Result<Vec<Sibling>> {
        sqlx::query_as(
            "SELECT id, claim, created_at, finished_at IS NOT NULL AS is_finished,
                    status IN ('posted', 'saved') AS is_done, findings
             FROM reviews
             WHERE (repo_id, number) = (SELECT repo_id, number FROM reviews WHERE id = $1)
             ORDER BY created_at, id",
        )
        .bind(review)
        .fetch_all(&self.pool)
        .await
    }

    /// Finds the review of a commit, and tells whether it has ended and whether it is only a part.
    pub async fn of_commit(&self, review: &NewReview) -> sqlx::Result<Option<(i64, bool, bool)>> {
        sqlx::query_as(
            "SELECT id, finished_at IS NOT NULL, is_partial FROM reviews
             WHERE repo_id = $1 AND number = $2 AND head_sha = $3 AND base_ref = $4
               AND NOT is_continued",
        )
        .bind(review.repo_id)
        .bind(review.number)
        .bind(&review.head_sha)
        .bind(&review.base_ref)
        .fetch_optional(&self.pool)
        .await
    }

    async fn find(&self, work: Work) -> sqlx::Result<Option<Run>> {
        let (review_id, reading_id) = work.ids();
        let mut one = Self::page();
        one.push(" WHERE run.review_id = ").push_bind(review_id);
        one.push(" OR run.reading_id = ").push_bind(reading_id);
        Ok(self.runs_of(one).await?.pop())
    }

    /// Begins a query for [`Self::runs_of`], which can still choose among the runs.
    fn page() -> QueryBuilder<Postgres> {
        QueryBuilder::new(format!(
            "WITH page AS MATERIALIZED (SELECT * FROM ({RUNS}) AS run"
        ))
    }

    /// Adds up findings and calls, but only for the runs on the page.
    async fn runs_of(&self, mut page: QueryBuilder<Postgres>) -> sqlx::Result<Vec<Run>> {
        page.push(format_args!(
            ")
             SELECT run.review_id, run.reading_id, run.repo, run.number, run.title, run.author,
                    run.result, run.pause, run.error, run.notes, run.rule_count, run.created_at,
                    run.is_search,
                    found.*,
                    calls, turns, thinking_tokens, hides_thinking, worked_ms,
                    run.spent_usd AS cost_usd,
                    COALESCE(called.input, run.input_tokens) AS input_tokens,
                    COALESCE(called.output, run.output_tokens) AS output_tokens
             FROM page AS run
             CROSS JOIN LATERAL (
                 SELECT count(*) FILTER (WHERE weight = 'must_fix') AS must_fix,
                        count(*) FILTER (WHERE weight = 'should_fix') AS should_fix,
                        count(*) FILTER (WHERE weight = 'minor') AS minor,
                        count(*) FILTER (WHERE weight IS NULL) AS still_open,
                        count(*) FILTER (WHERE weight IS NOT NULL AND mark IS NOT NULL) AS marked
                 FROM (SELECT {WEIGHT} AS weight, item ->> 'mark' AS mark
                       FROM jsonb_array_elements(run.findings) AS item) AS item
             ) AS found
             CROSS JOIN LATERAL (
                 SELECT COALESCE(sum(calls), 0)::bigint AS calls,
                        COALESCE(sum(turns), 0)::bigint AS turns,
                        sum(input)::bigint AS input, sum(output)::bigint AS output,
                        sum(thinking)::bigint AS thinking_tokens,
                        COALESCE(bool_or(hides_thinking), false) AS hides_thinking,
                        COALESCE(sum(ended_ms), 0)::bigint AS worked_ms
                 FROM (SELECT count(*) AS calls, sum(turns) AS turns, sum(input_tokens) AS input,
                              sum(output_tokens) AS output, sum(thinking_tokens) AS thinking,
                              bool_or(thinking_tokens IS NULL AND output_tokens > 0)
                                  AS hides_thinking,
                              max(offset_ms + duration_ms) AS ended_ms
                       FROM model_calls AS call
                       WHERE call.review_id = run.review_id OR call.reading_id = run.reading_id
                       GROUP BY claim) AS attempt
             ) AS called
             ORDER BY ({POSITION}) DESC"
        ));
        page.build_query_as().fetch_all(&self.pool).await
    }

    /// What a custom prompt has cost in the last days. Missing when it did not run.
    pub async fn prompt_cost(&self, id: i64, days: i32) -> sqlx::Result<Option<PromptCost>> {
        sqlx::query_as(
            "SELECT sum(model_calls.cost_usd) AS usd, count(DISTINCT review_id) AS reviews
             FROM model_calls JOIN reviews ON reviews.id = review_id
             WHERE prompt_id = $1 AND reviews.created_at > now() - make_interval(days => $2)
             GROUP BY prompt_id",
        )
        .bind(id)
        .bind(days)
        .fetch_optional(&self.pool)
        .await
    }

    async fn calls(&self, work: Work, others: &[i64]) -> sqlx::Result<Vec<Call>> {
        let (review_id, reading_id) = work.ids();
        let mut calls: Vec<Call> = sqlx::query_as(
            "SELECT * FROM model_calls WHERE review_id = $1 OR reading_id = $2 OR id = ANY($3)
             ORDER BY review_id, claim, offset_ms, id",
        )
        .bind(review_id)
        .bind(reading_id)
        .bind(others)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<_> = calls.iter().map(|call| call.id).collect();
        let shares: Vec<CallShare> = sqlx::query_as(
            "SELECT * FROM model_call_shares WHERE call_id = ANY($1) ORDER BY call_id, place",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        let mut of_call: HashMap<i64, Vec<CallShare>> = HashMap::new();
        let names = Names::load(&self.pool).await?;
        for mut share in shares {
            share.provider = names.of_id(&share.gateway);
            of_call.entry(share.call_id).or_default().push(share);
        }
        for call in &mut calls {
            call.provider = names.of_id(&call.gateway);
            call.shares = of_call.remove(&call.id).unwrap_or_default();
        }
        Ok(calls)
    }
}

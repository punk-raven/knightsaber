use std::fmt;
use std::num::NonZeroUsize;
use std::path::Path;
use std::pin::pin;
use std::time::Instant;

use anyhow::Result;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use knightsaber_core::placement::Placement;
use knightsaber_engine::{
    Candidates, ChangedNames, Codebase, Crew, FinderMemory, MAX_LOOKUP_ROUNDS, PlacedFinding,
    Prompts, PullRequest, Review, ReviewError, ReviewOptions, UsedNames, finder_requests, recheck,
    review,
};

use crate::manifest::{Case, Manifest, Outside};
use crate::prices::StepPrices;
use crate::results::{CaseResult, Outcome, RunDir, SavedDropped, SavedFinding, SavedReview};

/// The most code of a repository that the server holds for one review.
const SERVER_CODE_BYTES: usize = 32 << 20;

/// How cases are loaded.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub repo: &'a Path,
    /// Whether to read no more of a large repository than the server does.
    pub as_server: bool,
}

impl Source<'_> {
    async fn load(self, case: &Case, options: &ReviewOptions) -> Result<PullRequest> {
        let mut pull_request = case.load(self.repo, options.looks_up).await?;
        if self.as_server {
            let changed = ChangedNames::of(&pull_request.files, &pull_request.skipped).filter();
            let is_used = UsedNames::of(&pull_request.files).filter();
            let paths = pull_request.files.iter().map(|file| &file.diff.path);
            let paths: Vec<&str> = paths.map(String::as_str).collect();
            let reads = Codebase::reader(&paths, options.shows_callers);
            let mut codebase = std::mem::take(&mut pull_request.codebase);
            if options.looks_up {
                let code = codebase
                    .clone()
                    .within(SERVER_CODE_BYTES, |path, _| reads(path));
                if code.size() > 0 {
                    codebase = code;
                }
            }
            pull_request.codebase = codebase.within(SERVER_CODE_BYTES, |path, text| {
                is_used(path, text) || (options.shows_callers && changed(path, text))
            });
        }
        Ok(pull_request)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub parallel: NonZeroUsize,
    /// Cases to start in this call, not counting those already reviewed.
    pub max_cases: usize,
    /// Covers the whole run folder, including earlier calls.
    pub max_usd: f64,
    /// Set aside for each model call before a case starts, and charged when the real price is unknown.
    pub call_usd: f64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Progress {
    pub reviewed: usize,
    pub failed: usize,
    pub already_reviewed: usize,
    pub not_started: usize,
    pub charged_usd: f64,
}

impl fmt::Display for Progress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "reviewed={} failed={} already_reviewed={} not_started={} charged_usd={:.4}",
            self.reviewed, self.failed, self.already_reviewed, self.not_started, self.charged_usd
        )
    }
}

/// A case that is loaded and priced but not started.
struct Job<'a> {
    case: &'a Case,
    pull_request: PullRequest,
    earlier_usd: f64,
    reserved_usd: f64,
}

impl Job<'_> {
    fn result(&self, new_usd: f64, outcome: Outcome) -> CaseResult {
        CaseResult {
            case: self.case.id.clone(),
            base: self.case.base.clone(),
            head: self.case.head.clone(),
            charged_usd: self.earlier_usd + new_usd,
            outcome,
        }
    }

    /// What stays in the folder when the program is stopped before the review has ended.
    fn unfinished(&self) -> CaseResult {
        let why = "the program was stopped before the review ended";
        self.result(self.reserved_usd, Outcome::Failed(why.to_owned()))
    }
}

/// The part of the review under test.
#[derive(Clone, Copy)]
pub enum Steps<'a> {
    All(&'a Crew),
    /// Checks and sorts what the finders of earlier runs reported, taken together.
    Recheck {
        crew: &'a Crew,
        found_in: &'a [RunDir],
    },
}

impl Steps<'_> {
    async fn review(
        &self,
        case: &Case,
        options: &ReviewOptions,
        pull_request: &PullRequest,
    ) -> Result<Result<Review, ReviewError>> {
        match self {
            Self::All(crew) => {
                Ok(review(crew, options, pull_request, &FinderMemory::default()).await)
            }
            Self::Recheck { crew, found_in } => {
                let mut candidates = Candidates::default();
                for run in *found_in {
                    candidates.extend(run.candidates(case)?);
                }
                Ok(recheck(crew, &candidates, options, pull_request).await)
            }
        }
    }
}

/// The setup under test and what it costs.
pub struct Setup<'a> {
    pub steps: Steps<'a>,
    pub prices: StepPrices,
}

pub async fn run(
    source: Source<'_>,
    manifest: &Manifest,
    setup: Setup<'_>,
    options: &ReviewOptions,
    limits: Limits,
    results: &RunDir,
) -> Result<Progress> {
    let mut progress = Progress::default();
    let mut waiting = Vec::new();
    for case in &manifest.cases {
        let earlier = results.result(case)?;
        let earlier_usd = earlier.as_ref().map_or(0.0, |result| result.charged_usd);
        progress.charged_usd += earlier_usd;
        if earlier.is_some_and(|result| matches!(result.outcome, Outcome::Reviewed(_))) {
            progress.already_reviewed += 1;
        } else {
            waiting.push((case, earlier_usd));
        }
    }
    progress.not_started = waiting.len();

    let mut waiting = waiting.into_iter().take(limits.max_cases);
    let mut next = None;
    let mut reserved_usd = 0.0;
    let mut running = FuturesUnordered::new();
    // Reviews that ended while another case was loaded.
    let mut ended = Vec::new();
    // Ends the run once the reviews under way are saved, because their calls are paid.
    let mut problem = None;
    loop {
        while problem.is_none() && running.len() < limits.parallel.get() {
            if next.is_none()
                && let Some((case, earlier_usd)) = waiting.next()
            {
                let mut load = pin!(source.load(case, options));
                // The reviews under way go on meanwhile, or their time would include this.
                let loaded = loop {
                    tokio::select! {
                        loaded = &mut load => break loaded,
                        Some(review) = running.next() => ended.push(review),
                    }
                };
                let pull_request = match loaded {
                    Ok(pull_request) => pull_request,
                    Err(error) => {
                        problem = Some(error);
                        break;
                    }
                };
                next = Some(Job {
                    reserved_usd: Preview::of(case, &pull_request, options).reserve(limits),
                    case,
                    pull_request,
                    earlier_usd,
                });
            }
            let committed_usd = progress.charged_usd + reserved_usd;
            let Some(job) = next.take_if(|job| committed_usd + job.reserved_usd <= limits.max_usd)
            else {
                break;
            };
            // Whatever stops the program from here on, the calls of this review are paid.
            if let Err(error) = results.save(&job.unfinished()) {
                problem = Some(error);
                break;
            }
            reserved_usd += job.reserved_usd;
            progress.not_started -= 1;
            running.push(review_case(job, &setup, options, limits, results));
        }
        let review = match ended.pop() {
            Some(review) => Some(review),
            None => running.next().await,
        };
        let Some((job, result, saved)) = review else {
            break;
        };
        reserved_usd -= job.reserved_usd;
        progress.charged_usd += result.charged_usd - job.earlier_usd;
        match &result.outcome {
            Outcome::Reviewed(review) => {
                progress.reviewed += 1;
                tracing::info!(
                    case = result.case,
                    findings = review.findings.len(),
                    "reviewed"
                );
            }
            Outcome::Failed(error) => {
                progress.failed += 1;
                tracing::warn!(case = result.case, error, "review failed");
            }
        }
        if let Err(error) = saved {
            problem.get_or_insert(error);
        }
    }
    if let Some(problem) = problem {
        return Err(problem);
    }
    if let Some(job) = next {
        tracing::warn!(
            case = job.case.id,
            needs_usd = job.reserved_usd,
            "stopped at the spending limit"
        );
    }
    Ok(progress)
}

async fn review_case<'a>(
    job: Job<'a>,
    setup: &Setup<'_>,
    options: &ReviewOptions,
    limits: Limits,
    results: &RunDir,
) -> (Job<'a>, CaseResult, Result<()>) {
    let started = Instant::now();
    let reviewed = setup.steps.review(job.case, options, &job.pull_request);
    let (new_usd, outcome) = match reviewed.await {
        Ok(Ok(review)) => {
            let review = saved_review(review, &setup.prices, started.elapsed().as_secs_f64());
            let unknown_usd = f64::from(review.unpriced_calls + review.cut_off) * limits.call_usd;
            (review.cost_usd + unknown_usd, Outcome::Reviewed(review))
        }
        // No model was asked.
        Err(error) => (0.0, Outcome::Failed(error.to_string())),
        Ok(Err(error @ ReviewError::NothingToReview)) => (0.0, Outcome::Failed(error.to_string())),
        // A failed review does not report what its calls cost.
        Ok(Err(error)) => (job.reserved_usd, Outcome::Failed(error.to_string())),
    };
    let result = job.result(new_usd, outcome);
    let saved = results.save(&result);
    (job, result, saved)
}

fn saved_finding(placed: PlacedFinding) -> SavedFinding {
    SavedFinding {
        inline: matches!(placed.placement, Placement::Inline { .. }),
        finding: placed.finding,
        uncertain: placed.uncertain,
    }
}

fn saved_review(review: Review, prices: &StepPrices, seconds: f64) -> SavedReview {
    let usage = prices.fill_in(review.usage_by_step);
    let over_limit = review.over_limit();
    SavedReview {
        findings: review.findings.into_iter().map(saved_finding).collect(),
        minor: review.minor.into_iter().map(saved_finding).collect(),
        candidates: review.candidates,
        dropped: review
            .dropped
            .into_iter()
            .map(|dropped| SavedDropped {
                finding: dropped.finding,
                cause: Some(dropped.cause),
                reason: dropped.reason,
                ruling: Some(dropped.ruling),
                impact: Some(dropped.impact),
            })
            .collect(),
        files_left_out: review.not_reviewed.into_iter().map(|f| f.path).collect(),
        ungrounded: review.ungrounded,
        over_limit,
        cut_off: review.cut_off,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: usage.cost_usd,
        unpriced_calls: usage.unpriced_calls,
        seconds,
    }
}

/// What a review of one case would send.
#[derive(Debug, PartialEq, Eq)]
pub struct Preview {
    pub case: String,
    pub files: usize,
    pub calls: u32,
    /// Most code that can be sent, without the instructions, title and description.
    pub code_chars: usize,
    pub files_left_out: usize,
    /// Bugs the reviewer cannot find because their file does not fit.
    pub bugs_left_out: usize,
    /// Everything the finder is told, over all its calls.
    pub finder_chars: usize,
    /// The code that was read to look things up.
    pub codebase_bytes: usize,
    /// Bugs that need code outside the change.
    pub needs_outside: usize,
    /// Of those, the ones whose outside line the finder gets to see.
    pub outside_shown: usize,
}

/// Whether a request shows a line of a file that is not part of the change.
fn shows(request: &str, outside: &Outside) -> bool {
    let header = format!("=== {} (", outside.path);
    let number = format!(" {:>6} | ", outside.line);
    let mut is_in_file = false;
    request.lines().any(|line| {
        if line.starts_with("===") {
            is_in_file = line.starts_with(&header);
        }
        is_in_file && line.starts_with(&number)
    })
}

impl Preview {
    fn of(case: &Case, pull_request: &PullRequest, options: &ReviewOptions) -> Self {
        let requests = finder_requests(&Prompts::default(), options, pull_request);
        let outside = || case.bugs.iter().filter_map(|bug| bug.outside.as_ref());
        let plan = knightsaber_engine::plan(
            &pull_request.files,
            options.batch_chars,
            options.max_batches,
        );
        let batches = plan.batches.iter().map(|batch| batch.text.len());
        let summary = knightsaber_engine::plan(&pull_request.files, options.summary_chars, 1)
            .batches
            .first()
            .map_or(0, |batch| batch.text.len());
        // Every batch goes to the finder, and to the verifier when the finder reports anything. The
        // verifier is asked again after looking something up. The other two calls sort all findings
        // and write the summary, and one more can weigh the findings.
        let lookups = if options.looks_up {
            MAX_LOOKUP_ROUNDS
        } else {
            0
        };
        let calls = plan.batches.len() * (2 + lookups) + 2 + usize::from(options.weighs_findings);
        Self {
            case: case.id.clone(),
            files: pull_request.files.len(),
            calls: u32::try_from(calls).unwrap_or(u32::MAX),
            code_chars: 2 * batches.sum::<usize>() + summary,
            files_left_out: plan.not_reviewed.len(),
            bugs_left_out: case
                .bugs
                .iter()
                .filter(|bug| plan.not_reviewed.iter().any(|file| file.path == bug.path))
                .count(),
            finder_chars: requests
                .iter()
                .map(|request| request.system.len() + request.user.len())
                .sum(),
            codebase_bytes: pull_request.codebase.size(),
            needs_outside: outside().count(),
            outside_shown: outside()
                .filter(|outside| requests.iter().any(|request| shows(&request.user, outside)))
                .count(),
        }
    }

    fn reserve(&self, limits: Limits) -> f64 {
        f64::from(self.calls) * limits.call_usd
    }
}

impl fmt::Display for Preview {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} files={} calls={} code_chars={} files_left_out={} bugs_left_out={} finder_chars={} \
             codebase_bytes={} needs_outside={} outside_shown={}",
            self.case,
            self.files,
            self.calls,
            self.code_chars,
            self.files_left_out,
            self.bugs_left_out,
            self.finder_chars,
            self.codebase_bytes,
            self.needs_outside,
            self.outside_shown
        )
    }
}

/// Plans every case without calling a model.
pub async fn preview(
    source: Source<'_>,
    manifest: &Manifest,
    options: &ReviewOptions,
    max_cases: usize,
) -> Result<Vec<Preview>> {
    let mut previews = Vec::new();
    for case in manifest.cases.iter().take(max_cases) {
        previews.push(Preview::of(
            case,
            &source.load(case, options).await?,
            options,
        ));
    }
    Ok(previews)
}

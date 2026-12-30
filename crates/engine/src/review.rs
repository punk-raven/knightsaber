use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::ops::AddAssign;

use futures_util::{StreamExt, TryStreamExt, stream};
use knightsaber_core::diff::{FileDiff, FileStatus, PatchKind};
use knightsaber_core::finding::{Category, Finding, RuleId, Severity};
use knightsaber_core::placement::{Placement, place};
use knightsaber_llm::{
    BYTES_FOR_A_TOKEN, CallId, CallProblem, CallStep, Completion, GatewayKind, LlmError, Prompt,
    PromptId, Purpose, Usage,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::again::Earlier;
use crate::batch::{Batch, BatchPlan, NotReviewed, TOO_LARGE, plan};
use crate::code_map::{Callers, Clarity, Compared, old_file, unused_aside};
use crate::crew::Crew;
use crate::custom::{self, CustomPrompt, PromptGap};
use crate::docs::{self, DocChecks};
use crate::guides::{self, GuideGap};
use crate::knowledge::{Background, Claimed, RuleBook, RulesInUse, is_limit};
use crate::lookup::{Inquiry, MAX_LOOKUPS};
use crate::memory::FinderMemory;
use crate::merged::{MERGED_FOR_REVIEW, MergedChange, merged_list};
use crate::must_fix::doubt_must_fix;
use crate::prompt::{
    AGAIN_FOR_REVIEW, CALLERS_FOR_REVIEW, REVIEW, SUMMARY, add_background, add_rationales,
    rule_list, user_prompt,
};
use crate::prompts::Prompts;
use crate::quote::take_quoted_lines;
use crate::redact::{HIDDEN, hide_tokens, show_line};
use crate::related::{Codebase, SourceFile, is_test};
use crate::render::render_file;
use crate::settled::Settled;
use crate::triage::{Sorted, Triage, sort, triage};
use crate::verify::{Impact, Ruling, Shown, Verdict, Verdicts, verify};
use crate::vet::{Checked, FindingCalls, Fingerprint, is_grounded, quotes_added, rank};
use crate::weigh::{Weights, weigh};

const PARALLEL_BATCHES: usize = 12;
/// Every call repeats the list of files.
const MAX_NAMED_FILES: usize = 500;
/// Thinking counts as output, and some models think at length.
const MAX_OUTPUT_TOKENS: u32 = 32_000;

#[derive(Debug, Clone)]
pub struct ChangedFile {
    pub diff: FileDiff,
    pub content: Option<String>,
    /// Reviewed at this exact version before, so it only informs the summary.
    pub already_reviewed: bool,
}

/// A changed file whose text no model sees, like a lock file, data or a deleted file.
#[derive(Debug, Clone)]
pub struct SkippedFile {
    pub path: String,
    pub is_deleted: bool,
    /// The list of the owner names it. Otherwise it is deleted, or its name or kind says that there is
    /// nothing to review.
    pub is_on_own_list: bool,
    /// The code that is no longer there, when the file was deleted.
    pub old: Option<SourceFile>,
}

impl From<FileDiff> for SkippedFile {
    fn from(diff: FileDiff) -> Self {
        let is_deleted = diff.status == FileStatus::Deleted;
        Self {
            old: is_deleted.then(|| old_file(&diff)).flatten(),
            is_deleted,
            is_on_own_list: false,
            path: diff.path,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PullRequest {
    pub title: String,
    pub description: String,
    pub files: Vec<ChangedFile>,
    /// Named to the models, so that they do not report these changes as missing.
    pub skipped: Vec<SkippedFile>,
    /// Where definitions and callers outside the change are looked up.
    pub codebase: Codebase,
}

#[derive(Debug, Clone)]
pub struct ReviewOptions {
    pub instructions: String,
    /// Confirmed rules of the repository, and those of the packs that are on. Each request gets only
    /// those for its files.
    pub rules: RuleBook,
    /// What an admin wrote down about the repository. Each request gets only what is about its files.
    pub background: Background,
    pub batch_chars: usize,
    pub max_batches: usize,
    /// Code the summarizer sees. It only has to describe the change.
    pub summary_chars: usize,
    /// Code from outside the change that each call may add.
    pub related_chars: usize,
    /// Whether the finder also sees who uses what the change alters. It then gets fewer definitions,
    /// not more code.
    pub shows_callers: bool,
    /// Tells the finder about copies of a changed function that the change leaves as they are.
    pub finds_copies: bool,
    /// Whether the verifier may ask for more code when a finding is unclear.
    pub looks_up: bool,
    /// Most comments on a large change. Smaller changes get fewer, and what must stop the merge is
    /// never left out.
    pub max_findings: usize,
    /// Most findings in the list of minor ones.
    pub max_minor: usize,
    /// Findings that were reported earlier on the same pull request.
    pub already_reported: HashSet<Fingerprint>,
    /// What else is known from earlier reviews of the same pull request.
    pub earlier: Earlier,
    /// What other pull requests changed. It can only add findings.
    pub merged: Vec<MergedChange>,
    /// Findings that people decided about, so that nothing like them is reported.
    pub settled: Vec<Settled>,
    /// The same for other pull requests. They count only after the check against the code, and never
    /// for a "must fix", proven harm or a security finding.
    pub settled_elsewhere: Vec<Settled>,
    /// The texts that are compared with the code, on top of what the finder reports.
    pub docs: DocChecks,
    /// Whether the findings are compared with the change once more, all together, so that only those
    /// that are likely to be fixed are reported.
    pub weighs_findings: bool,
    /// Whether what would stop the merge is looked at once more.
    pub doubt_must_fix: bool,
    /// Whether the change is described too.
    pub summarize: bool,
}

/// With fewer characters than this in one request, a model sees too little of a change to judge it.
const MIN_BATCH_CHARS: usize = 2_000;
/// The titles, the list of files and the like, which stand in every request.
const FRAME_CHARS: usize = 2_000;

impl ReviewOptions {
    /// Shows no more code at once than a model with this context can read, with its instructions and
    /// with room for an answer. Smaller parts then make up for it.
    fn fit(&self, window: Option<u32>) -> Cow<'_, Self> {
        let Some(window) = window.and_then(|window| usize::try_from(window).ok()) else {
            return Cow::Borrowed(self);
        };
        let answer = (window / 4).clamp(2_000, 8_000);
        let room = window
            .saturating_sub(answer)
            .saturating_mul(BYTES_FOR_A_TOKEN);
        let room = room.saturating_sub(REVIEW.text.len() + FRAME_CHARS + self.instructions.len());
        if room >= self.batch_chars + self.related_chars {
            return Cow::Borrowed(self);
        }
        let batch_chars =
            (room / 4 * 3).clamp(MIN_BATCH_CHARS, self.batch_chars.max(MIN_BATCH_CHARS));
        let all = self.max_batches.saturating_mul(self.batch_chars);
        Cow::Owned(Self {
            batch_chars,
            related_chars: (room / 4).min(self.related_chars),
            max_batches: all.div_ceil(batch_chars).max(self.max_batches),
            summary_chars: self.summary_chars.min(room),
            ..self.clone()
        })
    }

    /// Names the model as the reason for files that would fit with a usual one.
    fn blame_model(&self, plan: &mut BatchPlan<'_>, pull_request: &PullRequest) {
        for left_out in &mut plan.not_reviewed {
            let mut files = pull_request.files.iter();
            let fits = files.any(|file| {
                file.diff.path == left_out.path
                    && file.diff.kind != PatchKind::TooLarge
                    && render_file(&file.diff, None).len() <= self.batch_chars
            });
            if left_out.reason == TOO_LARGE && fits {
                left_out.reason = TOO_LONG;
            }
        }
    }

    fn decision_on(&self, finding: &Finding) -> Option<&str> {
        let settled = self.settled.iter().find(|own| own.covers(finding));
        settled.map(|own| own.decision.as_str())
    }
}

impl Default for ReviewOptions {
    fn default() -> Self {
        Self {
            instructions: String::new(),
            rules: RuleBook::default(),
            background: Background::default(),
            batch_chars: 24_000,
            max_batches: 50,
            summary_chars: 160_000,
            related_chars: 8_000,
            shows_callers: false,
            finds_copies: false,
            looks_up: false,
            max_findings: 5,
            max_minor: 10,
            already_reported: HashSet::new(),
            earlier: Earlier::default(),
            merged: Vec::new(),
            settled: Vec::new(),
            settled_elsewhere: Vec::new(),
            docs: DocChecks::default(),
            weighs_findings: false,
            doubt_must_fix: true,
            summarize: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// Two or three sentences on what changes and why.
    pub overview: String,
    /// Missing in summaries from before it was asked for.
    pub change_type: Option<ChangeType>,
    /// One entry per group of related files.
    pub walkthrough: Vec<WalkthroughGroup>,
    /// What a human reviewer should look at first, most important first.
    pub focus: Vec<String>,
}

/// The main purpose of a pull request.
// Without doc comments on the names, for the same reason as in `Harm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeType {
    BugFix,
    Feature,
    Refactor,
    Performance,
    Security,
    Tests,
    Documentation,
    Dependencies,
    Configuration,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WalkthroughGroup {
    /// Names the group in two to four words.
    pub label: String,
    /// Paths from the list of changed files, copied exactly.
    pub files: Vec<String>,
    /// One sentence on what changed there.
    pub summary: String,
}

impl Summary {
    /// Names only files that the pull request changes, by their real paths and once per group.
    fn keep_real_files(&mut self, pull_request: &PullRequest) {
        let changed = pull_request.files.iter().map(|file| &file.diff.path);
        let skipped = pull_request.skipped.iter().map(|file| &file.path);
        // The model saw the paths as they were shown, which differs for unusual names.
        let real: HashMap<String, &String> = changed
            .chain(skipped)
            .map(|path| (show_line(path), path))
            .collect();
        for group in &mut self.walkthrough {
            let mut seen = HashSet::new();
            let files = group.files.iter().filter_map(|shown| real.get(shown));
            let files = files.filter(|path| seen.insert(**path));
            group.files = files.map(|path| (*path).clone()).collect();
        }
    }
}

/// What a finder reported about code it was shown, before anyone checked it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Candidates {
    pub findings: Vec<Finding>,
    /// Important behavior that changed and has no test.
    pub missing_tests: Vec<MissingTest>,
}

impl Candidates {
    pub fn extend(&mut self, other: Self) {
        self.findings.extend(other.findings);
        self.missing_tests.extend(other.missing_tests);
    }

    /// Notes on each finding which rule it breaks.
    pub(crate) fn with_rules(
        mut findings: Vec<Finding>,
        missing_tests: Vec<MissingTest>,
        breaks: Vec<RuleBreak>,
    ) -> Self {
        for RuleBreak { finding, rule } in breaks {
            let finding = finding.checked_sub(1);
            if let Some(finding) = finding.and_then(|at| findings.get_mut(at)) {
                finding.rule = Some(rule);
            }
        }
        Self {
            findings,
            missing_tests,
        }
    }

    fn in_batch(&self, batch: &Batch<'_>) -> Self {
        let has = |finding: &Finding| batch.files.iter().any(|f| f.diff.path == finding.path);
        let mut own = self.clone();
        own.findings.retain(has);
        own.missing_tests.retain(|missing| has(&missing.finding));
        own
    }
}

/// What a finder answers when it was given rules.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RuledCandidates {
    findings: Vec<Finding>,
    missing_tests: Vec<MissingTest>,
    rule_breaks: Vec<RuleBreak>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleBreak {
    /// The position in `findings`, counted from 1.
    finding: usize,
    rule: RuleId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MissingTest {
    pub harm: Harm,
    pub finding: Finding,
}

/// What a mistake in untested behavior would harm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Harm {
    Money,
    Access,
    StoredData,
    // Asking for this keeps a model from forcing ordinary code into the others. A doc comment here
    // would turn the schema into a `oneOf`, which strict providers refuse.
    Other,
}

/// Where candidates come from.
#[derive(Clone, Copy)]
enum Finder<'a> {
    Model(Searcher<'a>),
    Earlier(&'a Candidates),
}

/// A model that is not asked again what it has already answered.
#[derive(Clone, Copy)]
struct Searcher<'a> {
    crew: &'a Crew,
    memory: &'a FinderMemory,
}

/// What each step used, because models differ in price.
#[derive(Debug, Clone, Copy, Default)]
pub struct StepUsage {
    pub finder: Usage,
    pub verifier: Usage,
    pub summarizer: Usage,
}

impl AddAssign for StepUsage {
    fn add_assign(&mut self, other: Self) {
        self.finder += other.finder;
        self.verifier += other.verifier;
        self.summarizer += other.summarizer;
    }
}

/// A finding that is not reported, and why.
#[derive(Debug, Clone)]
pub struct DroppedFinding {
    pub finding: Finding,
    pub cause: DropCause,
    pub reason: String,
    pub ruling: Ruling,
    pub impact: Impact,
    pub calls: FindingCalls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropCause {
    /// The verifier refuted it or found it too small.
    Verifier,
    /// Another finding has the same cause.
    Repeat,
    /// The triage found that the author would not change anything because of it.
    TooSmall,
    OverLimit,
    /// An earlier review told the same or left it out.
    Known,
    /// It need not stop a merge, and its code did not change since an earlier review.
    Late,
    /// People decided about the same thing before.
    Answered,
}

#[derive(Debug, Clone)]
pub struct PlacedFinding {
    pub finding: Finding,
    /// The code that was shown does not prove it, so it must not read like a fact.
    pub uncertain: bool,
    pub placement: Placement,
    pub fingerprint: Fingerprint,
    /// The custom prompt that found it.
    pub prompt: Option<PromptId>,
    /// Why it has its label, in one short sentence. Only for one that would have stopped the merge.
    pub label_reason: Option<String>,
    pub calls: FindingCalls,
}

#[derive(Debug, Default)]
pub struct Review {
    pub summary: Summary,
    /// What is worth interrupting the author for.
    pub findings: Vec<PlacedFinding>,
    /// True but small or rare. Meant for one collapsed list, not for comments.
    pub minor: Vec<PlacedFinding>,
    pub reviewed: Vec<String>,
    pub not_reviewed: Vec<NotReviewed>,
    /// Files whose rules or comments were not compared with the code. The files themselves can
    /// have been reviewed.
    pub unchecked: Vec<NotReviewed>,
    /// What the change makes harder to read. It changes neither findings nor the score.
    pub clarity: Clarity,
    /// What custom prompts did not look at. The files themselves can have been reviewed.
    pub prompt_gaps: Vec<PromptGap>,
    /// The same for the guides that are on.
    pub guide_gaps: Vec<GuideGap>,
    /// Everything the finder reported, for checking it again with another verifier.
    pub candidates: Candidates,
    pub dropped: Vec<DroppedFinding>,
    pub ungrounded: usize,
    /// Findings that were reported earlier and that the finder sees again in code that changed.
    pub repeated: Vec<Finding>,
    /// Some step did not do all its work, because of the spending limit or an edited prompt.
    pub is_cut_short: bool,
    /// Steps after the search that gave no usable answer. The review went on without them.
    pub unanswered: BTreeSet<CallStep>,
    /// Answers that ran out of room and were asked for again in smaller parts. Their price is unknown.
    pub cut_off: u32,
    pub usage: Usage,
    pub usage_by_step: StepUsage,
    pub gateways: BTreeSet<GatewayKind>,
    /// Several when a backup had to step in for a part of the change.
    pub finder_models: BTreeSet<String>,
}

impl Review {
    #[must_use]
    pub fn over_limit(&self) -> usize {
        self.dropped_for(DropCause::OverLimit)
    }

    /// How many small findings came up in code that did not change since an earlier review.
    #[must_use]
    pub fn late(&self) -> usize {
        self.dropped_for(DropCause::Late)
    }

    fn dropped_for(&self, cause: DropCause) -> usize {
        let dropped = self.dropped.iter();
        dropped.filter(|dropped| dropped.cause == cause).count()
    }
}

#[derive(Debug, Error)]
pub enum ReviewError {
    #[error("there is nothing new to review")]
    NothingToReview,
    #[error(transparent)]
    Model(#[from] LlmError),
    /// Nothing was reviewed.
    #[error("the model gave no usable answer")]
    EditedPrompt(CallStep),
}

/// Why files were not reviewed by a model with a short context.
pub(crate) const TOO_LONG: &str = "it is too long for the model, whose context length is too small";

/// Why files were not reviewed when an admin has edited the prompt that looks for bugs.
const EDITED_FIND: &str = "the model gave no usable answer, and the prompt Find was edited";

pub async fn review(
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
    memory: &FinderMemory,
) -> Result<Review, ReviewError> {
    let crew = &crew.measured().await;
    let usual = options;
    let options = &*usual.fit(crew.window());
    let mut plan = plan_new_files(options, pull_request)?;
    usual.blame_model(&mut plan, pull_request);
    let finder = Finder::Model(Searcher { crew, memory });
    if !options.summarize {
        let (merged, sorted) = find_and_sort(plan, finder, crew, options, pull_request).await?;
        return Ok(conclude(Summary::default(), merged, sorted, pull_request).await);
    }
    let ((summary, cut_off), (mut merged, sorted)) = futures_util::try_join!(
        async { Ok(summarize(crew, options, pull_request).await?) },
        find_and_sort(plan, finder, crew, options, pull_request),
    )?;
    merged.cut_off += cut_off;
    let summary = match summary {
        SummaryAnswer::Given(summary) => {
            merged.usage.summarizer = summary.usage;
            merged.gateways.insert(summary.gateway);
            let mut summary = summary.output;
            summary.keep_real_files(pull_request);
            summary
        }
        SummaryAnswer::Unusable => {
            merged.go_without(CallStep::Summarize);
            Summary::default()
        }
        SummaryAnswer::OverLimit => {
            merged.is_cut_short = true;
            Summary {
                overview:
                    "There is no summary, because the spending limit for one review was reached."
                        .to_owned(),
                ..Summary::default()
            }
        }
    };
    Ok(conclude(summary, merged, sorted, pull_request).await)
}

/// Checks and sorts candidates of an earlier review again, without finding more and without a
/// summary.
pub async fn recheck(
    crew: &Crew,
    candidates: &Candidates,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<Review, ReviewError> {
    let crew = &crew.measured().await;
    let usual = options;
    let options = &*usual.fit(crew.window());
    let mut plan = plan_new_files(options, pull_request)?;
    usual.blame_model(&mut plan, pull_request);
    let source = Finder::Earlier(candidates);
    let (merged, sorted) = find_and_sort(plan, source, crew, options, pull_request).await?;
    Ok(conclude(Summary::default(), merged, sorted, pull_request).await)
}

fn plan_new_files<'a>(
    options: &ReviewOptions,
    pull_request: &'a PullRequest,
) -> Result<BatchPlan<'a>, ReviewError> {
    let new_files = pull_request.files.iter().filter(|f| !f.already_reviewed);
    let plan = plan(new_files, options.batch_chars, options.max_batches);
    if plan.batches.is_empty() && plan.not_reviewed.is_empty() {
        return Err(ReviewError::NothingToReview);
    }
    Ok(plan)
}

async fn review_batches(
    plan: BatchPlan<'_>,
    finder: Finder<'_>,
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<BatchReview, LlmError> {
    let callers = if options.shows_callers {
        Callers::look_up(pull_request).await
    } else {
        Callers::default()
    };
    let mut compared = Compared::look_up(pull_request, options.finds_copies).await;
    let copies = Box::pin(compared.copies_aside(pull_request));
    let unused = Box::pin(unused_aside(pull_request));
    let first_parts = plan.batches.len().min(PARALLEL_BATCHES);
    let has_context = Semaphore::new(0);
    let task = Task {
        options,
        pull_request,
        callers: &callers,
        compared: &compared,
        has_context: &has_context,
    };
    let calls: Vec<_> = (1..)
        .zip(plan.batches)
        .map(|(part, batch)| review_batch(finder, crew, task, part, batch))
        .collect();
    let reviews = async {
        let reviews = stream::iter(calls).buffered(PARALLEL_BATCHES);
        let reviews = reviews.try_collect::<Vec<_>>().await;
        has_context.close();
        reviews
    };
    let copies = async {
        // Looking up the code for a finder has a time limit, and the search would slow it down. An
        // error only says that all parts are done, with or without a finder.
        let _ = has_context.acquire_many(first_parts as u32).await;
        Ok(copies.await.and(unused.await))
    };
    let (reviews, copies) = futures_util::try_join!(reviews, copies)?;
    let mut merged = BatchReview {
        not_reviewed: plan.not_reviewed,
        ..BatchReview::default()
    };
    for review in reviews {
        merged.add(review);
    }
    merged.clarity = compared.clarity.and(copies);
    Ok(merged)
}

async fn find_and_sort(
    plan: BatchPlan<'_>,
    source: Finder<'_>,
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<(BatchReview, Sorted), ReviewError> {
    let looks = async {
        Ok(match source {
            Finder::Model(Searcher { memory, .. }) => {
                let guides = guides::look(crew, options, pull_request, memory);
                let custom = custom::look(crew, options, pull_request, memory);
                let (mut looks, custom) = futures_util::join!(guides, custom);
                looks.add_looks(custom);
                looks
            }
            Finder::Earlier(_) => BatchReview::default(),
        })
    };
    let docs = async {
        Ok(match source {
            Finder::Model(_) => docs::check(crew, options.docs, pull_request).await,
            Finder::Earlier(_) => docs::Found::default(),
        })
    };
    // The search for bugs goes first, so that it has the first claim on the money.
    let (mut merged, looks, docs) = futures_util::try_join!(
        review_batches(plan, source, crew, options, pull_request),
        looks,
        docs,
    )?;
    if let Some(limit_usd) = merged.over_limit_usd
        && merged.reviewed.is_empty()
    {
        return Err(LlmError::ReviewLimit { limit_usd }.into());
    }
    if merged.is_find_unusable && merged.reviewed.is_empty() {
        return Err(ReviewError::EditedPrompt(CallStep::Find));
    }
    merged.add_looks(looks);
    // Before those about texts are added, whose lines were looked up.
    for finding in &mut merged.repeated {
        take_quoted_lines(finding, &pull_request.files);
    }
    merged.add_docs(docs, options);
    merged
        .untested
        .retain(|(missing, _)| options.earlier.may_want_test(&missing.finding));
    let mut findings = std::mem::take(&mut merged.findings);
    if findings.is_empty() {
        return Ok((merged, Sorted::default()));
    }
    rank(&mut findings);
    let weigh = async {
        if !options.weighs_findings {
            return None;
        }
        let findings: Vec<Finding> = findings.iter().map(|own| own.finding.clone()).collect();
        Some(weigh(crew, &findings, options, pull_request).await)
    };
    // Neither needs what the other says, so nobody waits twice.
    let (decided, weights) =
        futures_util::join!(triage(crew, &findings, options, pull_request), weigh);
    let mut sorted_by = None;
    let mut decided = match decided {
        Ok(decided) => {
            merged.usage.finder += decided.usage;
            merged.gateways.insert(decided.gateway);
            sorted_by = decided.call;
            if crew.prompts.is_edited(CallStep::Sort) && !decided.output.decides(findings.len()) {
                merged.go_without(CallStep::Sort);
            }
            decided.output
        }
        Err(error) if crew.prompts.may_explain(CallStep::Sort, &error) => {
            tracing::warn!(%error, "going on without the triage, whose prompt was edited");
            merged.go_without(CallStep::Sort);
            Triage::default()
        }
        Err(error) if error.is_cut_off() => {
            tracing::warn!(%error, findings = findings.len(), "the triage was cut off");
            merged.cut_off += 1;
            Triage::default()
        }
        Err(error @ LlmError::ReviewLimit { .. }) => {
            tracing::warn!(%error, "going on without the triage");
            merged.is_cut_short = true;
            Triage::default()
        }
        Err(error) => return Err(error.into()),
    };
    let (weights, weighed_by) = merged.take_weights(weights, findings.len());
    decided.weigh(&weights, &findings);
    for checked in &mut findings {
        checked.calls.sorted_by = sorted_by;
        checked.calls.weighed_by = weighed_by;
    }
    let mut sorted = sort(&decided, findings, options, pull_request);
    if options.doubt_must_fix {
        label_again(
            &mut sorted.comments,
            &mut merged,
            crew,
            options,
            pull_request,
        )
        .await;
    }
    Ok((merged, sorted))
}

/// Looks once more at the labels of what would stop the merge. Every finding stays in its place,
/// and without an answer it keeps its label.
async fn label_again(
    comments: &mut [Checked],
    merged: &mut BatchReview,
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) {
    let comments = comments.iter_mut();
    let mut candidates: Vec<_> = comments.filter(|own| own.may_be_must_fix()).collect();
    if candidates.is_empty() {
        return;
    }
    let findings: Vec<Finding> = candidates.iter().map(|own| own.finding.clone()).collect();
    match doubt_must_fix(crew, &findings, options, pull_request).await {
        Ok(answer) => {
            merged.usage.verifier += answer.usage;
            merged.gateways.insert(answer.gateway);
            for (checked, label) in candidates.iter_mut().zip(answer.output) {
                checked.calls.doubted_by = answer.call;
                let Some(label) = label else {
                    merged.go_without(CallStep::DoubtMustFix);
                    continue;
                };
                checked.finding.severity = label.severity;
                checked.label_reason = Some(label.reason).filter(|reason| !reason.is_empty());
            }
        }
        Err(error) => {
            tracing::warn!(%error, "going on without another look at the labels");
            if is_limit(&error) {
                merged.is_cut_short = true;
            } else {
                merged.cut_off += u32::from(error.is_cut_off());
                merged.go_without(CallStep::DoubtMustFix);
            }
        }
    }
}

/// Places the findings and adds what does not depend on their order.
async fn conclude(
    summary: Summary,
    mut merged: BatchReview,
    sorted: Sorted,
    pull_request: &PullRequest,
) -> Review {
    let place_all = |findings: Vec<Checked>| -> Vec<PlacedFinding> {
        let diffs = || pull_request.files.iter().map(|file| &file.diff);
        let findings = findings.into_iter().map(|mut checked| {
            // The lines of these were looked up, and what they quote can be a text elsewhere.
            if !checked.is_from_docs {
                take_quoted_lines(&mut checked.finding, &pull_request.files);
            }
            PlacedFinding {
                fingerprint: Fingerprint::of(&checked.finding),
                placement: place(&checked.finding, diffs()),
                uncertain: checked.uncertain(),
                prompt: checked.prompt,
                label_reason: checked.label_reason,
                calls: checked.calls,
                finding: checked.finding,
            }
        });
        findings.collect()
    };
    let mut comments = sorted.comments;
    // An author who changed tests has thought about them, and an existing test may already cover the
    // behavior.
    let mut paths = pull_request.files.iter().map(|file| &file.diff.path);
    let has_tests = paths.any(|path| is_test(path));
    let mut untested = None;
    for (missing, found_by) in merged.untested {
        if !has_tests
            && missing.harm != Harm::Other
            && !pull_request.codebase.look_is_tested(&missing.finding).await
        {
            untested = Some((missing, found_by));
            break;
        }
    }
    let missing_test = untested.map(|(MissingTest { finding, .. }, found_by)| Checked {
        finding: Finding {
            severity: finding.severity.min(Severity::ShouldFix),
            category: Category::Tests,
            replacement: None,
            rule: None,
            ..finding
        },
        ruling: Ruling::Confirmed,
        impact: Impact::Low,
        is_checked: false,
        prompt: None,
        is_from_docs: false,
        must_stop: false,
        label_reason: None,
        // Nobody checks or sorts it.
        calls: FindingCalls {
            found_by,
            ..FindingCalls::default()
        },
    });
    comments.extend(missing_test);
    merged.dropped.extend(sorted.dropped);
    let mut usage = merged.usage.finder;
    usage += merged.usage.verifier;
    usage += merged.usage.summarizer;
    Review {
        summary,
        findings: place_all(comments),
        minor: place_all(sorted.minor),
        reviewed: merged.reviewed,
        not_reviewed: merged.not_reviewed,
        unchecked: merged.unchecked,
        clarity: merged.clarity,
        prompt_gaps: merged.prompt_gaps,
        guide_gaps: merged.guide_gaps,
        candidates: merged.candidates,
        dropped: merged.dropped,
        ungrounded: merged.ungrounded,
        repeated: merged.repeated,
        is_cut_short: merged.is_cut_short,
        unanswered: merged.unanswered,
        cut_off: merged.cut_off,
        usage,
        usage_by_step: merged.usage,
        gateways: merged.gateways,
        finder_models: merged.finder_models,
    }
}

#[derive(Default)]
pub(crate) struct BatchReview {
    pub(crate) candidates: Candidates,
    /// The missing tests among them, with the calls that named them.
    untested: Vec<(MissingTest, Option<CallId>)>,
    pub(crate) findings: Vec<Checked>,
    pub(crate) dropped: Vec<DroppedFinding>,
    reviewed: Vec<String>,
    not_reviewed: Vec<NotReviewed>,
    unchecked: Vec<NotReviewed>,
    clarity: Clarity,
    pub(crate) prompt_gaps: Vec<PromptGap>,
    pub(crate) guide_gaps: Vec<GuideGap>,
    ungrounded: usize,
    repeated: Vec<Finding>,
    is_cut_short: bool,
    unanswered: BTreeSet<CallStep>,
    /// The edited prompt of the finder led to an answer that cannot be used.
    is_find_unusable: bool,
    pub(crate) cut_off: u32,
    /// The spending limit, when it kept the finder from reading everything.
    over_limit_usd: Option<f64>,
    pub(crate) usage: StepUsage,
    pub(crate) gateways: BTreeSet<GatewayKind>,
    finder_models: BTreeSet<String>,
}

impl BatchReview {
    pub(crate) fn add(&mut self, other: Self) {
        self.findings.extend(other.findings);
        self.candidates.extend(other.candidates);
        self.untested.extend(other.untested);
        self.dropped.extend(other.dropped);
        self.reviewed.extend(other.reviewed);
        self.not_reviewed.extend(other.not_reviewed);
        self.unchecked.extend(other.unchecked);
        self.prompt_gaps.extend(other.prompt_gaps);
        self.guide_gaps.extend(other.guide_gaps);
        self.ungrounded += other.ungrounded;
        self.repeated.extend(other.repeated);
        self.is_cut_short |= other.is_cut_short;
        self.unanswered.extend(other.unanswered);
        self.is_find_unusable |= other.is_find_unusable;
        self.cut_off += other.cut_off;
        self.over_limit_usd = self.over_limit_usd.or(other.over_limit_usd);
        self.usage += other.usage;
        self.gateways.extend(other.gateways);
        self.finder_models.extend(other.finder_models);
    }

    /// Adds what a call of the verifier used.
    pub(crate) fn count_check(&mut self, checked: &Completion<Verdicts>) {
        self.usage.verifier += checked.usage;
        self.gateways.insert(checked.gateway);
    }

    /// Without an answer, the triage decides alone.
    fn take_weights(
        &mut self,
        answer: Option<Result<Completion<Weights>, LlmError>>,
        findings: usize,
    ) -> (Weights, Option<CallId>) {
        match answer {
            None => (Weights::default(), None),
            Some(Ok(answer)) => {
                self.usage.finder += answer.usage;
                self.gateways.insert(answer.gateway);
                if !answer.output.is_about(findings) {
                    self.go_without(CallStep::WeighFindings);
                }
                (answer.output, answer.call)
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "going on without weighing the findings");
                if is_limit(&error) {
                    self.is_cut_short = true;
                } else {
                    self.cut_off += u32::from(error.is_cut_off());
                    self.go_without(CallStep::WeighFindings);
                }
                (Weights::default(), None)
            }
        }
    }

    /// Goes on although a step gave no answer that can be used.
    fn go_without(&mut self, step: CallStep) {
        self.unanswered.insert(step);
        // Without these, all of the change was still searched and every finding checked.
        self.is_cut_short |= !matches!(
            step,
            CallStep::Summarize | CallStep::DoubtMustFix | CallStep::WeighFindings
        );
    }

    /// The files count as not reviewed, because no finding would look like no bug.
    fn miss(&mut self, batch: &Batch<'_>) {
        self.is_find_unusable = true;
        let files = batch.files.iter().map(|file| NotReviewed {
            path: file.diff.path.clone(),
            reason: EDITED_FIND,
        });
        self.not_reviewed.extend(files);
    }

    /// Leaves out what is already there, because looks that know nothing of each other can find the
    /// same.
    fn add_looks(&mut self, mut looks: Self) {
        for checked in std::mem::take(&mut looks.findings) {
            let fingerprint = Fingerprint::of(&checked.finding);
            let mut known = self.findings.iter_mut();
            if let Some(other) = known.find(|other| Fingerprint::of(&other.finding) == fingerprint)
            {
                // The search for bugs knows no packs, so only the other look can name the rule.
                other.finding.rule = other.finding.rule.or(checked.finding.rule);
                let reason = "It was found already.";
                self.dropped.push(checked.drop(DropCause::Repeat, reason));
            } else {
                self.findings.push(checked);
            }
        }
        self.add(looks);
    }

    /// Leaves out what the finder saw too, and what an earlier review reported.
    fn add_docs(&mut self, found: docs::Found, options: &ReviewOptions) {
        for (finding, calls) in found.findings {
            if options
                .already_reported
                .contains(&Fingerprint::of(&finding))
            {
                self.repeated.push(finding);
                continue;
            }
            let is_same = |other: &Checked| {
                let other = &other.finding;
                other.category == Category::Documentation
                    && other.path == finding.path
                    && other.start_line <= finding.end_line
                    && finding.start_line <= other.end_line
            };
            let is_known = self.findings.iter().any(is_same);
            let decision = options.decision_on(&finding);
            let checked = docs::checked(finding, calls);
            if let Some(decision) = decision {
                self.dropped
                    .push(checked.drop(DropCause::Answered, decision));
                continue;
            }
            if is_known {
                let reason = "The finder reported it too.";
                self.dropped.push(checked.drop(DropCause::Repeat, reason));
            } else {
                self.findings.push(checked);
            }
        }
        self.dropped.extend(found.dropped);
        self.unchecked.extend(found.unchecked);
        self.ungrounded += found.ungrounded;
        self.usage.verifier += found.usage;
        self.gateways.extend(found.gateways);
    }
}

/// What every part of the change is reviewed with.
#[derive(Clone, Copy)]
struct Task<'a> {
    options: &'a ReviewOptions,
    pull_request: &'a PullRequest,
    /// Empty unless the options ask for them.
    callers: &'a Callers,
    compared: &'a Compared,
    /// Gets a permit whenever the code for a finder was looked up.
    has_context: &'a Semaphore,
}

/// A part of the change that is still to be asked about.
struct Waiting<'a> {
    batch: Batch<'a>,
    /// Why this is not the first time.
    asked_again: Option<CallProblem>,
    /// Whether it goes without any code that did not change.
    is_bare: bool,
}

/// Collects candidates freely, then keeps only those a second model lets through.
async fn review_batch(
    finder: Finder<'_>,
    crew: &Crew,
    task: Task<'_>,
    part: u32,
    batch: Batch<'_>,
) -> Result<BatchReview, LlmError> {
    let Task {
        options,
        pull_request,
        callers,
        ..
    } = task;
    let mut review = BatchReview::default();
    let changed_files = file_list(pull_request);
    let mut waiting = vec![Waiting {
        batch,
        asked_again: None,
        is_bare: false,
    }];
    while let Some(Waiting {
        batch,
        asked_again,
        is_bare,
    }) = waiting.pop()
    {
        let mut found_by = None;
        let mut rules = options.rules.for_change(&batch.files);
        if matches!(finder, Finder::Model(_)) {
            // Those of the packs are asked about apart.
            rules = rules.with_packs(&[]);
        }
        let found = match finder {
            Finder::Earlier(candidates) => candidates.in_batch(&batch),
            Finder::Model(searcher) => {
                let purpose = Purpose::of(CallStep::Find).in_part(part);
                let found = searcher.find(
                    purpose.after(asked_again),
                    task,
                    &batch,
                    &rules,
                    &changed_files,
                    is_bare,
                );
                match found.await {
                    Ok(found) => {
                        review.usage.finder += found.usage;
                        review.gateways.insert(found.gateway);
                        review.finder_models.insert(found.model);
                        found_by = found.call;
                        found.output
                    }
                    Err(error)
                        if crew.prompts.may_explain(CallStep::Find, &error)
                            && !(error.is_cut_off() && batch.files.len() > 1) =>
                    {
                        tracing::warn!(%error, "the finder, whose prompt was edited, was no use");
                        review.miss(&batch);
                        continue;
                    }
                    Err(error) if error.is_cut_off() => {
                        tracing::warn!(%error, files = batch.files.len(), "the finder was cut off");
                        review.cut_off += 1;
                        let is_too_long = matches!(error, LlmError::TooLong { .. });
                        let asked_again = Some(error.problem());
                        if let [file] = batch.files[..] {
                            // The change alone can still fit.
                            if is_too_long && !is_bare {
                                waiting.push(Waiting {
                                    batch: Batch {
                                        text: format!("{}\n", render_file(&file.diff, None)),
                                        ..batch
                                    },
                                    asked_again,
                                    is_bare: true,
                                });
                                continue;
                            }
                            review.not_reviewed.push(NotReviewed {
                                path: file.diff.path.clone(),
                                reason: if is_too_long {
                                    TOO_LONG
                                } else {
                                    "the model ran out of room"
                                },
                            });
                        } else {
                            let (first, second) = batch.files.split_at(batch.files.len() / 2);
                            for half in [second, first] {
                                let files = half.iter().copied();
                                let halves = plan(files, options.batch_chars, 1).batches;
                                waiting.extend(halves.into_iter().map(|batch| Waiting {
                                    batch,
                                    asked_again,
                                    is_bare: false,
                                }));
                            }
                        }
                        continue;
                    }
                    Err(LlmError::ReviewLimit { limit_usd }) => {
                        review.over_limit_usd = Some(limit_usd);
                        review.is_cut_short = true;
                        let files = batch.files.iter().map(|file| NotReviewed {
                            path: file.diff.path.clone(),
                            reason: "the spending limit for one review was reached",
                        });
                        review.not_reviewed.extend(files);
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        let Vetted {
            candidates,
            is_made_up,
        } = vet(found, &batch, &rules, options, &mut review);
        if is_made_up && crew.prompts.is_edited(CallStep::Find) {
            if let (Finder::Model(searcher), Some(call)) = (finder, found_by) {
                searcher.memory.forget(call);
            }
            review.miss(&batch);
            continue;
        }
        review
            .reviewed
            .extend(batch.files.iter().map(|file| file.diff.path.clone()));
        review.candidates.extend(candidates.clone());
        let untested = candidates.missing_tests.into_iter();
        review
            .untested
            .extend(untested.map(|missing| (missing, found_by)));
        check(
            crew,
            Suspects {
                findings: candidates.findings,
                part,
                found_by,
                asked_by: None,
            },
            options,
            &batch,
            callers,
            pull_request,
            &mut review,
        )
        .await?;
    }
    Ok(review)
}

/// What a finder is asked about one part of the change.
#[derive(Debug, Clone)]
pub struct FinderRequest {
    pub system: String,
    pub user: String,
}

/// What the finder would be asked, without calling a model.
#[must_use]
pub fn finder_requests(
    prompts: &Prompts,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Vec<FinderRequest> {
    let callers = if options.shows_callers {
        Callers::find(pull_request)
    } else {
        Callers::default()
    };
    let compared = Compared::of(&pull_request.files, &pull_request.skipped).search(
        &pull_request.files,
        pull_request.codebase.code(),
        options.finds_copies,
    );
    let task = Task {
        options,
        pull_request,
        callers: &callers,
        compared: &compared,
        has_context: &Semaphore::new(0),
    };
    let changed_files = file_list(pull_request);
    let plan = plan_new_files(options, pull_request).unwrap_or_default();
    let requests = plan.batches.iter().map(|batch| {
        let rules = options.rules.for_change(&batch.files).with_packs(&[]);
        let callers = callers_for(task, batch);
        let room = options.related_chars - callers.len();
        let diffs = batch.files.iter().map(|file| &file.diff);
        let related = pull_request.codebase.used_by(diffs, &batch.text, room);
        let elsewhere = Elsewhere { related, callers };
        finder_request(prompts, task, batch, &rules, &changed_files, &elsewhere)
    });
    requests.collect()
}

/// Code from elsewhere that a finder sees with its part of the change.
#[derive(Default)]
struct Elsewhere {
    related: String,
    /// With the hints for calls.
    callers: String,
}

fn callers_for(task: Task<'_>, batch: &Batch<'_>) -> String {
    let room = (task.options.related_chars / 2).saturating_sub(CALLERS_FOR_REVIEW.len());
    let mut callers = task.callers.list_for(batch, room);
    if !callers.is_empty() {
        callers.insert_str(0, CALLERS_FOR_REVIEW);
    }
    let room = task.options.related_chars - callers.len();
    callers.push_str(&task.compared.hints_for(batch, room));
    callers
}

fn finder_request(
    prompts: &Prompts,
    task: Task<'_>,
    batch: &Batch<'_>,
    rules: &RulesInUse<'_>,
    changed_files: &str,
    elsewhere: &Elsewhere,
) -> FinderRequest {
    let Task {
        options,
        pull_request,
        ..
    } = task;
    let Elsewhere { related, callers } = elsewhere;
    let mut user = user_prompt(pull_request, &options.instructions, &batch.text, related);
    user.push_str(callers);
    let has_own_rules = rules.of_team().next().is_some();
    let mut system = prompts.system_with_rules(&REVIEW, has_own_rules);
    if has_own_rules {
        user.push_str(&rule_list(rules));
        add_rationales(&mut system, &mut user, rules);
    }
    let _ = write!(user, "\nAll files of the pull request:\n{changed_files}");
    let background = options.background.list_for(batch.paths());
    add_background(&mut system, &mut user, CallStep::Find, &background);
    if !options.merged.is_empty() {
        system.push_str(MERGED_FOR_REVIEW);
        let list = merged_list(&options.merged);
        let _ = write!(user, "\nEarlier merged changes:\n{list}");
    }
    let new_places = options.earlier.new_places(batch.paths());
    if !new_places.is_empty() {
        system.push_str(AGAIN_FOR_REVIEW);
        let _ = write!(user, "\nChanged since the last review:\n{new_places}");
    }
    FinderRequest {
        system,
        user: hide_tokens(&user).into_owned(),
    }
}

impl Searcher<'_> {
    async fn find(
        self,
        purpose: Purpose,
        task: Task<'_>,
        batch: &Batch<'_>,
        rules: &RulesInUse<'_>,
        changed_files: &str,
        is_bare: bool,
    ) -> Result<Completion<Candidates>, LlmError> {
        let Self { crew, memory } = self;
        let elsewhere = if is_bare {
            Elsewhere::default()
        } else {
            let callers = callers_for(task, batch);
            let room = task.options.related_chars - callers.len();
            let diffs = batch.files.iter().map(|file| &file.diff);
            let codebase = &task.pull_request.codebase;
            let related = codebase.look_used_by(diffs, &batch.text, room).await;
            Elsewhere { related, callers }
        };
        task.has_context.add_permits(1);
        let FinderRequest { system, user } =
            finder_request(&crew.prompts, task, batch, rules, changed_files, &elsewhere);
        if let Some(answer) = memory.recall(&system, &user) {
            return Ok(answer);
        }
        let prompt = Prompt {
            purpose,
            system: &system,
            user: &user,
            max_output_tokens: MAX_OUTPUT_TOKENS,
        };
        let model = crew.model(CallStep::Find);
        let answer = if rules.is_empty() {
            model.complete::<Candidates>(&prompt).await?
        } else {
            let answer = model.complete::<RuledCandidates>(&prompt).await?;
            answer.map(
                |RuledCandidates {
                     findings,
                     missing_tests,
                     rule_breaks,
                 }| {
                    Candidates::with_rules(findings, missing_tests, rule_breaks)
                },
            )
        };
        memory.keep(&system, &user, &answer);
        Ok(answer)
    }
}

/// What is left of an answer.
pub(crate) struct Vetted {
    pub candidates: Candidates,
    /// It named problems, and not one of them quotes real code.
    pub is_made_up: bool,
}

/// Leaves out what quotes no real code, what was reported before, and what breaks a rule that is
/// not for its file.
pub(crate) fn vet(
    mut found: Candidates,
    batch: &Batch<'_>,
    rules: &RulesInUse<'_>,
    options: &ReviewOptions,
    review: &mut BatchReview,
) -> Vetted {
    let missing = found.missing_tests.iter_mut().map(|m| &mut m.finding);
    for finding in found.findings.iter_mut().chain(missing) {
        // The model saw the path as it was shown, which differs for unusual names.
        let mut paths = batch.files.iter().map(|file| &file.diff.path);
        if let Some(path) = paths.find(|path| show_line(path) == finding.path) {
            finding.path.clone_from(path);
        }
        // Applying it would overwrite the real value with the mark.
        finding.replacement.take_if(|text| text.contains(HIDDEN));
    }
    found.findings.retain_mut(|finding| {
        let claimed = finding.rule.map(|rule| rules.check(rule, &finding.path));
        finding.rule.take_if(|_| claimed != Some(Claimed::Holds));
        claimed != Some(Claimed::ElsewhereOnly)
    });
    found.findings.retain(|finding| {
        let is_wanted = !options.rules.is_only_style(finding) || quotes_added(finding, batch);
        if !is_wanted {
            let reason = "The change did not add these lines.";
            review
                .dropped
                .push(unchecked(finding, DropCause::Verifier, reason));
        }
        is_wanted
    });
    let (mut claimed, mut ungrounded) = (0, 0);
    let mut is_valid = |finding: &Finding| {
        let grounded = is_grounded(finding, batch);
        claimed += 1;
        ungrounded += usize::from(!grounded);
        let is_known = options.already_reported.contains(&Fingerprint::of(finding));
        if !grounded {
            return false;
        }
        if is_known {
            review.repeated.push(finding.clone());
            return false;
        }
        let Some(decision) = options.decision_on(finding) else {
            return true;
        };
        let answered = unchecked(finding, DropCause::Answered, decision);
        review.dropped.push(answered);
        false
    };
    found.findings.retain(&mut is_valid);
    found
        .missing_tests
        .retain(|missing| is_valid(&missing.finding));
    review.ungrounded += ungrounded;
    Vetted {
        candidates: found,
        is_made_up: claimed > 0 && ungrounded == claimed,
    }
}

/// A finding that is dropped before a verifier sees it.
pub(crate) fn unchecked(finding: &Finding, cause: DropCause, reason: &str) -> DroppedFinding {
    DroppedFinding {
        finding: finding.clone(),
        cause,
        reason: reason.to_owned(),
        ruling: Ruling::Unclear,
        impact: Impact::Low,
        calls: FindingCalls::default(),
    }
}

/// What a finder reported about one part of the change, for a verifier to check.
pub(crate) struct Suspects<'a> {
    pub findings: Vec<Finding>,
    pub part: u32,
    pub found_by: Option<CallId>,
    /// The custom prompt that found them, if one did.
    pub asked_by: Option<&'a CustomPrompt>,
}

/// Sorts the suspects into findings and refuted findings.
pub(crate) async fn check(
    crew: &Crew,
    suspects: Suspects<'_>,
    options: &ReviewOptions,
    batch: &Batch<'_>,
    callers: &Callers,
    pull_request: &PullRequest,
    review: &mut BatchReview,
) -> Result<(), LlmError> {
    let prompt = suspects.asked_by.map(|prompt| prompt.id);
    let purpose = Purpose::of(CallStep::Verify)
        .in_part(suspects.part)
        .for_prompt(prompt);
    let background = options.background.list_for(batch.paths());
    let changed_files = file_list(pull_request);
    let mut waiting = vec![(suspects.findings, None)];
    while let Some((mut candidates, asked_again)) = waiting.pop() {
        if candidates.is_empty() {
            continue;
        }
        let mut verified_by = None;
        let mut related = callers.list_about(&candidates, batch, options.related_chars / 2);
        let room = options.related_chars - related.len();
        let codebase = &pull_request.codebase;
        let around = codebase.look_around(&candidates, &batch.text, room).await;
        related.push_str(&around);
        let shown = Shown {
            code: &batch.text,
            related: &related,
            changed_files: &changed_files,
            background: &background,
            looked_up: None,
            files: &batch.files,
            may_look_up: if options.looks_up { MAX_LOOKUPS } else { 0 },
        };
        let mut verdicts = match verify(
            purpose.after(asked_again),
            crew,
            suspects.asked_by,
            &candidates,
            &options.rules,
            shown,
        )
        .await
        {
            Ok(checked) => {
                review.count_check(&checked);
                verified_by = checked.call;
                if crew.prompts.is_edited(CallStep::Verify) && checked.output.verdicts.is_empty() {
                    review.go_without(CallStep::Verify);
                }
                checked.output
            }
            Err(error) if error.is_cut_off() => {
                tracing::warn!(
                    %error,
                    findings = candidates.len(),
                    "the verifier was cut off"
                );
                review.cut_off += 1;
                if candidates.len() > 1 {
                    let second = candidates.split_off(candidates.len() / 2);
                    let problem = Some(error.problem());
                    waiting.extend([(second, problem), (candidates, problem)]);
                    continue;
                }
                if crew.prompts.is_edited(CallStep::Verify) {
                    review.go_without(CallStep::Verify);
                }
                Verdicts::default()
            }
            Err(error) if crew.prompts.may_explain(CallStep::Verify, &error) => {
                tracing::warn!(%error, "going on without the verifier, whose prompt was edited");
                review.go_without(CallStep::Verify);
                Verdicts::default()
            }
            Err(error @ LlmError::ReviewLimit { .. }) => {
                tracing::warn!(%error, "going on without checking some findings");
                review.is_cut_short = true;
                Verdicts::default()
            }
            Err(error) => return Err(error),
        };
        let inquiry = Inquiry {
            purpose,
            crew,
            asked_by: suspects.asked_by,
            rules: &options.rules,
            shown,
            codebase: &pull_request.codebase,
        };
        let decided_by = inquiry.go_on(&candidates, &mut verdicts, review).await;
        let mut kept = HashSet::new();
        for (number, mut finding) in (1..).zip(candidates) {
            let verdict = verdicts.of(number);
            let is_dropped = |verdict: &&Verdict| {
                !verdict.keeps() || verdict.repeats.is_some_and(|other| kept.contains(&other))
            };
            // Nobody confirmed a finding without a verdict.
            let (ruling, impact) = verdict.map_or((Ruling::Unclear, Impact::Low), |verdict| {
                (verdict.ruling, verdict.impact)
            });
            let is_style = options.rules.is_only_style(&finding);
            if is_style {
                finding.severity = Severity::Suggestion;
            } else if prompt.is_some() {
                // The team asked for it, but its own prompts must never stop a merge.
                finding.severity = finding.severity.min(Severity::ShouldFix);
            } else if !finding.category.is_bug() && impact != Impact::High {
                // The same goes for its rules and the packs that it switched on.
                finding.severity = if finding.rule.is_some() {
                    finding.severity.min(Severity::ShouldFix)
                } else {
                    Severity::Suggestion
                };
            }
            let checked = Checked {
                finding,
                ruling,
                impact,
                is_checked: verdict.is_some(),
                prompt,
                is_from_docs: false,
                must_stop: false,
                label_reason: None,
                calls: FindingCalls {
                    found_by: suspects.found_by,
                    verified_by: decided_by.get(&number).copied().or(verified_by),
                    ..FindingCalls::default()
                },
            };
            match verdict.filter(is_dropped) {
                Some(verdict) => {
                    let cause = if verdict.keeps() {
                        DropCause::Repeat
                    } else {
                        DropCause::Verifier
                    };
                    review.dropped.push(checked.drop(cause, &verdict.reason));
                }
                // Nothing goes wrong because of it, so it is only worth a word when it is certain.
                None if is_style && ruling != Ruling::Confirmed => {
                    let reason = "The second check could not confirm it.";
                    review
                        .dropped
                        .push(checked.drop(DropCause::Verifier, reason));
                }
                None => {
                    kept.insert(number);
                    review.findings.push(checked);
                }
            }
        }
    }
    Ok(())
}

pub fn file_list(pull_request: &PullRequest) -> String {
    let shown = pull_request.files.iter().map(|file| {
        let changed_lines = file.diff.changed_lines();
        (&file.diff.path, format!("{changed_lines} changed lines"))
    });
    let skipped = pull_request.skipped.iter().map(|file| {
        let note = if file.is_deleted {
            "deleted"
        } else {
            "not shown"
        };
        (&file.path, note.to_owned())
    });
    let mut list = String::new();
    for (path, note) in shown.chain(skipped).take(MAX_NAMED_FILES) {
        let _ = writeln!(list, "{} ({note})", show_line(path));
    }
    let count = pull_request.files.len() + pull_request.skipped.len();
    if count > MAX_NAMED_FILES {
        let _ = writeln!(list, "and {} more files", count - MAX_NAMED_FILES);
    }
    list
}

enum SummaryAnswer {
    Given(Completion<Summary>),
    /// The limit for the review is reached. The findings are worth more than a summary.
    OverLimit,
    /// The edited prompt led to an answer that cannot be used.
    Unusable,
}

/// Also tells how many answers were cut off.
async fn summarize(
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Result<(SummaryAnswer, u32), LlmError> {
    let files = format!("Changed files:\n{}", file_list(pull_request));
    let mut code = files.clone();
    if let Some(first) = plan(&pull_request.files, options.summary_chars, 1)
        .batches
        .first()
    {
        code.push_str("\nCode from the first files:\n");
        code.push_str(&first.text);
    }
    let mut cut_off = 0;
    let purpose = Purpose::of(CallStep::Summarize);
    let mut result = ask_for_summary(purpose, crew, pull_request, &code).await;
    // The list of files alone still gives a useful summary, and leaves more room.
    if let Err(error) = &result
        && error.is_cut_off()
    {
        tracing::warn!(%error, "the summarizer was cut off");
        cut_off = 1;
        let purpose = purpose.after(Some(error.problem()));
        result = ask_for_summary(purpose, crew, pull_request, &files).await;
    }
    match result {
        Ok(summary) => Ok((SummaryAnswer::Given(summary), cut_off)),
        Err(error) if crew.prompts.may_explain(CallStep::Summarize, &error) => {
            tracing::warn!(%error, "going on without a summary, whose prompt was edited");
            Ok((SummaryAnswer::Unusable, cut_off))
        }
        Err(error @ LlmError::ReviewLimit { .. }) => {
            tracing::warn!(%error, "going on without a summary");
            Ok((SummaryAnswer::OverLimit, cut_off))
        }
        Err(error) => Err(error),
    }
}

async fn ask_for_summary(
    purpose: Purpose,
    crew: &Crew,
    pull_request: &PullRequest,
    changes: &str,
) -> Result<Completion<Summary>, LlmError> {
    let user = user_prompt(pull_request, "", changes, "");
    crew.model(CallStep::Summarize)
        .complete::<Summary>(&Prompt {
            purpose,
            system: &crew.prompts.system(&SUMMARY),
            user: &hide_tokens(&user),
            max_output_tokens: MAX_OUTPUT_TOKENS,
        })
        .await
}

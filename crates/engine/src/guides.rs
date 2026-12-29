//! Compares a change with the guides and lists of usual mistakes that are on.
//!
//! This runs beside the search for bugs and never in the same request: a model that gets many rules
//! at once follows fewer of them, and finds fewer bugs too. It only adds candidates, and whatever
//! goes wrong here, the rest of the review goes on.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::time::Duration;

use futures_util::future::join_all;
use futures_util::{StreamExt, stream};
use knightsaber_core::finding::RuleId;
use knightsaber_llm::{
    CallId, CallProblem, CallStep, Completion, LlmError, ModelClient, Prompt, Purpose, Share,
    UsedUp,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::batch::{Batch, NotReviewed, plan};
use crate::code_map::{Callers, Places};
use crate::crew::Crew;
use crate::docs::EDITED_PROMPT;
use crate::knowledge::{RulesInUse, is_limit};
use crate::memory::FinderMemory;
use crate::prompt::{CHECK_GUIDES, add_background, guide_list, rule_list, user_prompt};
use crate::prompts::Prompts;
use crate::redact::{hide_tokens, show_line};
use crate::review::{
    BatchReview, Candidates, ChangedFile, DropCause, FinderRequest, PullRequest, ReviewOptions,
    RuleBreak, Suspects, TOO_LONG, check, file_list, unchecked, vet,
};
use crate::vet::Fingerprint;

/// Most rules in one request. Published tests saw nearly all models follow fewer of them beyond about
/// fifteen, and each request costs the code once more.
const MAX_RULES: usize = 20;
/// The limit for the whole review holds here too, and nothing else.
const MAX_USD: f64 = f64::INFINITY;
/// After this, no further call begins.
const MAX_TIME: Duration = Duration::from_secs(600);
/// Places named for one rule.
const MAX_PLACES: usize = 12;
const PLACES: &str = "
Places with the form that a rule is about. Judge each one, because most are fine as they are:
";
const PARALLEL_PARTS: usize = 6;
const MAX_OUTPUT_TOKENS: u32 = 16_000;

/// Files that were not compared with the guides, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideGap {
    pub files: usize,
    pub reason: &'static str,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Broken {
    findings: Vec<knightsaber_core::finding::Finding>,
    rule_breaks: Vec<RuleBreak>,
}

/// Compares all new files with the rules that their added lines can break. It never fails.
pub(crate) async fn look(
    crew: &Crew,
    options: &ReviewOptions,
    pull_request: &PullRequest,
    memory: &FinderMemory,
) -> BatchReview {
    let mut merged = BatchReview::default();
    let new = || {
        let files = pull_request.files.iter();
        files.filter(|file| !file.already_reviewed)
    };
    let has_any = |file: &ChangedFile| {
        let rules = options.rules.for_change(&[file]);
        rules.of_packs().next().is_some()
    };
    let places = Places::look_up(new().filter(|file| has_any(file))).await;
    let files = new().filter(|file| {
        let rules = options.rules.for_guides(&[*file], &places);
        rules.of_packs().next().is_some()
    });
    let plan = plan(files, options.batch_chars, options.max_batches);
    let mut gaps: BTreeMap<&'static str, usize> = BTreeMap::new();
    for NotReviewed { reason, .. } in plan.not_reviewed {
        *gaps.entry(reason).or_default() += 1;
    }
    let (model, share) = crew.model(CallStep::CheckGuides).sharing(MAX_USD, MAX_TIME);
    let changed_files = file_list(pull_request);
    let look = Look {
        crew,
        model: &model,
        share: &share,
        options,
        pull_request,
        memory,
        changed_files: &changed_files,
        places: &places,
    };
    let parts = (1..).zip(&plan.batches);
    let parts: Vec<_> = parts.map(|(part, batch)| look.at(part, batch)).collect();
    let mut found = stream::iter(parts).buffered(PARALLEL_PARTS);
    while let Some((review, missed)) = found.next().await {
        merged.add(review);
        for (_, reason) in missed {
            *gaps.entry(reason).or_default() += 1;
        }
    }
    let gaps = gaps.into_iter();
    merged.guide_gaps = gaps
        .map(|(reason, files)| GuideGap { files, reason })
        .collect();
    merged
}

/// What would be asked, without calling a model.
#[must_use]
pub fn guide_requests(
    prompts: &Prompts,
    options: &ReviewOptions,
    pull_request: &PullRequest,
) -> Vec<FinderRequest> {
    let files = pull_request.files.iter();
    let files = files.filter(|file| !file.already_reviewed);
    let places = Places::of(files.clone());
    let plan = plan(files, options.batch_chars, options.max_batches);
    let changed_files = file_list(pull_request);
    let requests = plan.batches.iter().flat_map(|batch| {
        let rules = options.rules.for_guides(&batch.files, &places);
        let groups = groups(&rules).into_iter();
        let ask = |ids: Vec<RuleId>| {
            let rules = rules.with_packs(&ids);
            request(
                prompts,
                options,
                pull_request,
                batch,
                &rules,
                &changed_files,
                &places,
            )
        };
        groups.map(ask).collect::<Vec<_>>()
    });
    requests.collect()
}

/// The rules of the packs in groups that a model can keep in mind. Lists of usual mistakes and guides
/// on style are asked apart when they do not fit together.
fn groups(rules: &RulesInUse<'_>) -> Vec<Vec<RuleId>> {
    let of = |is_style| {
        let own = rules.of_packs();
        let own = own.filter(move |(_, from)| from.pack.is_style == is_style);
        own.map(|(rule, _)| rule.id).collect::<Vec<_>>()
    };
    let (mut mistakes, style) = (of(false), of(true));
    let kinds = if mistakes.len() + style.len() <= MAX_RULES {
        mistakes.extend(style);
        vec![mistakes]
    } else {
        vec![mistakes, style]
    };
    let kinds = kinds.iter().filter(|ids| !ids.is_empty());
    let groups = kinds.flat_map(|ids| {
        // Groups of about the same size, instead of a last one with hardly a rule.
        let count = ids.len().div_ceil(MAX_RULES);
        ids.chunks(ids.len().div_ceil(count))
    });
    groups.map(<[RuleId]>::to_vec).collect()
}

fn request(
    prompts: &Prompts,
    options: &ReviewOptions,
    pull_request: &PullRequest,
    batch: &Batch<'_>,
    rules: &RulesInUse<'_>,
    changed_files: &str,
    places: &Places,
) -> FinderRequest {
    let mut system = prompts.system(&CHECK_GUIDES);
    // Everything that differs between the groups comes last, so that a provider can cache the rest.
    let mut user = user_prompt(pull_request, &options.instructions, &batch.text, "");
    let _ = write!(user, "\nAll files of the pull request:\n{changed_files}");
    if rules.of_team().next().is_some() {
        user.push_str(&rule_list(rules));
    }
    let background = options.background.list_for(batch.paths());
    add_background(&mut system, &mut user, CallStep::CheckGuides, &background);
    user.push_str(&guide_list(rules));
    user.push_str(&place_list(rules, batch, places));
    FinderRequest {
        system,
        user: hide_tokens(&user).into_owned(),
    }
}

/// Names the places that a parser found for some of the rules, so that none is passed over.
fn place_list(rules: &RulesInUse<'_>, batch: &Batch<'_>, places: &Places) -> String {
    let mut list = String::new();
    for (rule, from) in rules.of_packs() {
        let own = batch.paths().flat_map(|path| {
            let lines = places.lines_of(from.id, path).into_iter();
            lines.map(move |line| format!("{}:{line}", show_line(path)))
        });
        let own: Vec<String> = own.take(MAX_PLACES).collect();
        if !own.is_empty() {
            let _ = writeln!(list, "- Rule {}: {}", rule.id, own.join(", "));
        }
    }
    if !list.is_empty() {
        list.insert_str(0, PLACES);
    }
    list
}

#[derive(Clone, Copy)]
struct Look<'a> {
    crew: &'a Crew,
    model: &'a ModelClient,
    share: &'a Share,
    options: &'a ReviewOptions,
    pull_request: &'a PullRequest,
    memory: &'a FinderMemory,
    changed_files: &'a str,
    places: &'a Places,
}

/// Files that were not compared with some of the rules.
type Missed = BTreeMap<String, &'static str>;

/// What one group of rules led to in one part of the change.
#[derive(Default)]
struct Asked {
    review: BatchReview,
    candidates: Candidates,
    /// Which call found what.
    calls: Vec<(Fingerprint, CallId)>,
    missed: Missed,
}

impl Look<'_> {
    /// Asks about each group of rules, and then checks all that was found with one more call.
    async fn at(self, part: u32, batch: &Batch<'_>) -> (BatchReview, Missed) {
        let rules = self.options.rules.for_guides(&batch.files, self.places);
        let groups = groups(&rules).into_iter();
        let answers = join_all(groups.map(|ids| self.ask_all(part, batch, ids))).await;

        let (mut review, mut missed) = (BatchReview::default(), Missed::new());
        let mut found = Candidates::default();
        let mut calls: HashMap<Fingerprint, CallId> = HashMap::new();
        for own in answers {
            review.add(own.review);
            calls.extend(own.calls);
            missed.extend(own.missed);
            found.extend(own.candidates);
        }
        // For checking them again with another verifier.
        review.candidates.extend(found.clone());
        let suspects = Suspects {
            findings: found.findings,
            part,
            found_by: None,
            asked_by: None,
        };
        let mut checked = BatchReview::default();
        let result = check(
            self.crew,
            suspects,
            self.options,
            batch,
            &Callers::default(),
            self.pull_request,
            &mut checked,
        )
        .await;
        match result {
            Ok(()) => {
                let found_by = |finding| calls.get(&Fingerprint::of(finding)).copied();
                for own in &mut checked.findings {
                    own.calls.found_by = found_by(&own.finding);
                }
                for own in &mut checked.dropped {
                    own.calls.found_by = found_by(&own.finding);
                }
                review.add(checked);
            }
            Err(error) => {
                let reason = self.explain(&error);
                missed.extend(batch.paths().map(|path| (path.to_owned(), reason)));
            }
        }
        (review, missed)
    }

    /// Asks about some rules, in smaller parts when the model runs out of room.
    async fn ask_all(self, part: u32, batch: &Batch<'_>, ids: Vec<RuleId>) -> Asked {
        let mut asked = Asked::default();
        let whole = Batch {
            files: batch.files.clone(),
            text: batch.text.clone(),
        };
        let mut waiting = vec![(whole, None)];
        while let Some((batch, asked_again)) = waiting.pop() {
            let rules = self.options.rules.for_guides(&batch.files, self.places);
            let rules = rules.with_packs(&ids);
            // The rules of the other half.
            if rules.of_packs().next().is_none() {
                continue;
            }
            let purpose = Purpose::of(CallStep::CheckGuides).in_part(part);
            let answer = match self.ask(purpose.after(asked_again), &batch, &rules).await {
                Ok(answer) => answer,
                Err(error) if error.is_cut_off() && batch.files.len() > 1 => {
                    asked.review.cut_off += 1;
                    let (first, second) = batch.files.split_at(batch.files.len() / 2);
                    for half in [second, first] {
                        let files = half.iter().copied();
                        let halves = plan(files, self.options.batch_chars, 1).batches;
                        let problem = Some(error.problem());
                        waiting.extend(halves.into_iter().map(|half| (half, problem)));
                    }
                    continue;
                }
                Err(error) => {
                    let reason = self.explain(&error);
                    let paths = batch.paths().map(|path| (path.to_owned(), reason));
                    asked.missed.extend(paths);
                    continue;
                }
            };
            asked.review.usage.verifier += answer.usage;
            asked.review.gateways.insert(answer.gateway);
            let review = &mut asked.review;
            let vetted = vet(answer.output, &batch, &rules, self.options, review);
            let mut own = vetted.candidates;
            // Everything else is up to the search for bugs, which sees more of the code.
            own.findings.retain(|finding| {
                let rule = finding.rule.and_then(|id| self.options.rules.get(id));
                let Some(from) = rule.and_then(|rule| rule.pack) else {
                    return false;
                };
                let (start, end) = (finding.start_line, finding.end_line);
                let is_possible = self.places.allow_at(from.id, &finding.path, start, end);
                if !is_possible {
                    let reason = "These lines have nothing that the rule is about.";
                    let own = unchecked(finding, DropCause::Verifier, reason);
                    review.dropped.push(own);
                }
                is_possible
            });
            let calls = own.findings.iter();
            let calls = calls.filter_map(|own| Some((Fingerprint::of(own), answer.call?)));
            asked.calls.extend(calls);
            asked.candidates.extend(own);
        }
        asked
    }

    async fn ask(
        self,
        purpose: Purpose,
        batch: &Batch<'_>,
        rules: &RulesInUse<'_>,
    ) -> Result<Completion<Candidates>, LlmError> {
        let FinderRequest { system, user } = request(
            &self.crew.prompts,
            self.options,
            self.pull_request,
            batch,
            rules,
            self.changed_files,
            self.places,
        );
        if let Some(answer) = self.memory.recall(&system, &user) {
            return Ok(answer);
        }
        let prompt = Prompt {
            purpose,
            system: &system,
            user: &user,
            max_output_tokens: MAX_OUTPUT_TOKENS,
        };
        let answer = self.model.complete::<Broken>(&prompt).await?;
        let answer = answer
            .map(|answer| Candidates::with_rules(answer.findings, Vec::new(), answer.rule_breaks));
        self.memory.keep(&system, &user, &answer);
        Ok(answer)
    }

    fn explain(self, error: &LlmError) -> &'static str {
        tracing::warn!(%error, "going on without a part of the guides");
        match error {
            error if is_limit(error) => match self.share.used_up() {
                Some(UsedUp::Time) => "it took too long",
                Some(UsedUp::Money) | None => "the spending limit was reached",
            },
            LlmError::NoGateway => "the model cannot be used",
            LlmError::TooLong { .. } => TOO_LONG,
            error if self.crew.prompts.may_explain(CallStep::CheckGuides, error) => EDITED_PROMPT,
            error if error.problem() == CallProblem::CutOff => "the model ran out of room",
            _ => "the model gave no usable answer",
        }
    }
}

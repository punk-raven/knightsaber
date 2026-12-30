//! Gets what the models of a review need, and asks them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::Result;
use futures_util::{StreamExt, TryStreamExt, future, stream};
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::knowledge::{Repository, pack_rules};
use knightsaber_engine::{
    ChangedFile, ChangedNames, Codebase, Crew, CustomPrompt, Earlier, FinderMemory, Fingerprint,
    GuideGap, NotReviewed, PromptGap, PullRequest, Review, ReviewError, ReviewOptions, SkippedFile,
    SourceFile, UsedNames, changed_lines, review,
};
use knightsaber_github::{
    ArchiveError, ArchivedFile, BranchFile, GitHubError, PatchFile, PullRequestInfo, RepoClient,
};
use knightsaber_llm::{CallLog, CallStep, GatewayConfig, ModelClient, PromptId};

use super::{CODEBASE_LIMITS, DOWNLOADED_BYTES, REVIEW_MIB, Reviewer, give_back};
use crate::answers::{Decisions, settled_elsewhere};
use crate::calls::{AttemptLog, Payer, Work};
use crate::knowledge::{Known, knowledge_for_review};
use crate::markdown::more;
use crate::memory::{Embedder, Found, Question};
use crate::open::{add_repeated, already_known, still_open};
use crate::panics::without_message;
use crate::prompts::{PromptNames, explained, without};
use crate::providers::Provider;
use crate::publish::remove_nul;
use crate::queue::{FileVersions, History, Job};
use crate::record::{self, FindingKind, StoredFinding};
use crate::settings::{MissingModel, Settings};
use crate::unread::OwnList;

const PARALLEL_DOWNLOADS: usize = 8;
/// Keeps one huge pull request from using up the hourly GitHub quota. Other files show less context.
const MAX_DOWNLOADS: usize = 300;
/// Read from the base branch only, because a pull request must not decide how it is reviewed.
const INSTRUCTIONS_PATH: &str = ".knightsaber/instructions.md";
const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;
/// The longest text of an earlier review that is compared with the new one.
const MAX_COMPARED_BYTES: usize = 1 << 20;

/// The files of a pull request, sorted by what the models have to read.
pub(super) struct Change {
    pub info: PullRequestInfo,
    pub files: Vec<PatchFile>,
    /// Files that no model reads.
    pub skipped: Vec<SkippedFile>,
    /// How many files GitHub does not list.
    unlisted: usize,
    versions: FileVersions,
    history: History,
}

impl Change {
    pub fn new(
        info: PullRequestInfo,
        mut files: Vec<PatchFile>,
        unlisted: usize,
        history: History,
        own_list: &OwnList,
    ) -> Result<Self> {
        let filter = ReviewFilter::new(&[])?;
        let mut skipped: Vec<SkippedFile> = files
            .extract_if(.., |file| !filter.keeps(&file.diff))
            .map(|file| file.diff.into())
            .collect();
        let named = files.extract_if(.., |file| own_list.names(&file.diff.path));
        skipped.extend(named.map(|file| SkippedFile {
            is_on_own_list: true,
            ..file.diff.into()
        }));
        let versions = files
            .iter()
            .filter(|file| !file.version.is_empty())
            .map(|file| (file.diff.path.clone(), file.version.clone()))
            .collect();
        Ok(Self {
            info,
            files,
            skipped,
            unlisted,
            versions,
            history,
        })
    }
}

/// What the models have to say about a change.
pub(super) struct Answer {
    /// Missing when there was nothing new for them.
    pub review: Option<Review>,
    /// All that is open, with what earlier reviews found.
    pub findings: Vec<StoredFinding>,
    /// The files that count as reviewed from now on.
    pub covered: FileVersions,
    pub notes: Vec<String>,
    /// One sentence on the files that were not searched for bugs.
    pub unsearched: Option<String>,
    /// What custom prompts did not look at.
    pub gaps: Vec<String>,
    /// What the review went without because a step gave no usable answer.
    pub without: Vec<String>,
}

impl Answer {
    fn nothing_new(open: Vec<StoredFinding>, covered: FileVersions) -> Self {
        Self {
            review: None,
            findings: open,
            covered,
            notes: Vec::new(),
            unsearched: None,
            gaps: Vec::new(),
            without: Vec::new(),
        }
    }
}

/// The versions of the files that count.
fn of(versions: &FileVersions, counts: impl Fn(&String) -> bool) -> FileVersions {
    let known = versions.iter().filter(|(path, _)| counts(path));
    known
        .map(|(path, version)| (path.clone(), version.clone()))
        .collect()
}

impl Reviewer {
    /// Lists the providers, with the models that the settings name right now. Since the work began, a
    /// model can have been replaced and its provider switched off.
    pub(crate) async fn current_models(
        &self,
        settings: &Settings,
        repo_id: i64,
    ) -> Result<(Vec<Provider>, Settings)> {
        // The other way round, the replacement could come in between.
        let providers = self.providers.list().await?;
        let current = self.settings.load_for(repo_id).await?;
        Ok((providers, settings.with_models_of(current)))
    }

    /// Records what is asked for a piece of work, with these providers and the prompts of these settings.
    pub(crate) fn call_log(
        &self,
        list: &[Provider],
        payer: Payer,
        claim: i32,
        settings: &Settings,
    ) -> Arc<dyn CallLog> {
        let (pool, providers) = (self.pool.clone(), self.providers.clone());
        let asked = list
            .iter()
            .filter_map(|provider| provider.connection.clone());
        let prompts = settings.prompts.used();
        AttemptLog::start(pool, providers, asked.collect(), payer, claim, prompts)
    }

    /// Finds the models of an attempt, which begins now.
    pub(super) async fn crew(&self, job: &Job, settings: &Settings) -> Result<(Crew, Instant)> {
        let start = Instant::now();
        let (providers, settings) = self.current_models(settings, job.repo_id).await?;
        let payer = Payer::Work(Work::Review(job.id));
        let log = self.call_log(&providers, payer, job.claim, &settings);
        let client = |step, gateways| {
            let budget = self.spending.budget(job.id, settings.limits, step);
            let client = ModelClient::new(self.http.clone(), gateways);
            client.with_budget(budget).with_log(Arc::clone(&log))
        };
        Ok((crew(&settings, &providers, client)?, start))
    }

    /// The model that looks for memories by their meaning, if one is chosen and can be used.
    async fn embedder(&self, job: &Job, settings: &Settings) -> Option<Embedder> {
        let choice = settings.memory.embedding.as_ref()?;
        let providers = self.providers.list().await;
        let providers = providers.inspect_err(|error| {
            let error = format!("{error:#}");
            tracing::warn!(error, "looking for merged changes without their meaning");
        });
        Some(Embedder {
            http: self.http.clone(),
            gateway: choice.embedding_gateway(&providers.ok()?)?,
            budget: self
                .spending
                .budget(job.id, settings.limits, CallStep::Find),
        })
    }

    /// Notes what the review was told, for people. This comes after the models, because it can have to
    /// wait for a lock.
    async fn note_use(
        &self,
        job: &Job,
        options: &ReviewOptions,
        own: &[(i64, Vec<String>)],
        pull_request: &PullRequest,
    ) {
        let files = pull_request.files.iter();
        let paths: Vec<_> = files.map(|file| file.diff.path.as_str()).collect();
        let (memories, knowledge) = tokio::join!(
            self.memories.note_use(job, &options.merged),
            self.knowledge.note_use(own, &paths),
        );
        if let Err(error) = memories.and(knowledge) {
            tracing::warn!(%error, "could not note what a review was told");
        }
    }

    pub(super) async fn ask_models(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        crew: &Crew,
        change: Change,
        found: &FinderMemory,
    ) -> Result<Answer> {
        let Change {
            info,
            files: listed,
            skipped,
            unlisted,
            versions,
            history,
        } = change;
        let is_reviewed = |path: &String| {
            let version = versions.get(path);
            version.is_some() && history.reviewed_files.get(path) == version
        };
        if listed.iter().all(|file| is_reviewed(&file.diff.path)) {
            let open = still_open(history.listed, &[], is_reviewed);
            return Ok(Answer::nothing_new(open, of(&versions, is_reviewed)));
        }
        let mut room = Arc::clone(&self.memory)
            .acquire_many_owned(REVIEW_MIB)
            .await?;
        let mut notes = Vec::new();
        let paths = listed.iter().map(|file| file.diff.path.as_str());
        let question = Question::new(job, &info.title, &info.description, paths);
        let (read, known, merged) = future::try_join3(
            read(
                repo,
                info,
                listed,
                skipped,
                settings,
                is_reviewed,
                &mut notes,
            ),
            async {
                let known = knowledge_for_review(
                    &self.knowledge,
                    repo,
                    job.installation_id,
                    job.repo_id,
                    pack_rules(&settings.packs, &settings.pack_rules_off),
                );
                Ok(known.await)
            },
            async {
                if !settings.memory.is_on {
                    return Ok(Found::default());
                }
                let embedder = self.embedder(job, settings).await;
                let found = self.memories.for_review(repo, &question, embedder.as_ref());
                Ok(found.await)
            },
        )
        .await?;
        notes.extend(merged.note);
        let Read {
            pull_request,
            instructions,
        } = read;
        let files = &pull_request.files;
        let changed = changed_since(repo, job, &history, files).await?;
        let texts = files.iter().filter_map(|file| file.content.as_ref());
        let held = pull_request.codebase.size() + texts.map(String::len).sum::<usize>();
        give_back(&mut room, held);
        // A minor finding whose code has changed may be reported again.
        let mut open = still_open(history.listed, &pull_request.files, is_reviewed);
        let mut already_reported: HashSet<Fingerprint> = history.reported.keys().cloned().collect();
        already_reported.extend(open.iter().map(|finding| finding.fingerprint.clone()));
        let decisions = Decisions::load(&self.pool, job.pull()).await?;
        already_reported.extend(decisions.fingerprints().cloned());
        let rejected = history.rejected.iter();
        already_reported.extend(rejected.map(|finding| finding.fingerprint.clone()));
        let undecided = open.iter().filter(|own| decisions.of(own).is_none());
        let asked = open.iter().chain(&history.rejected);
        let asked = asked.filter(|finding| finding.kind == FindingKind::MissingTest);
        let earlier = Earlier {
            test_wanted: asked.map(|finding| finding.path.clone()).collect(),
            findings: already_known(undecided, history.left_out),
            changed,
        };
        let Known {
            rules,
            background,
            own,
        } = known;
        let options = ReviewOptions {
            settled: decisions.settled(&history.rejected, files),
            settled_elsewhere: settled_elsewhere(&self.pool, job.pull(), files, repo).await?,
            instructions,
            rules,
            background,
            already_reported,
            earlier,
            merged: merged.changes,
            docs: settings.docs,
            shows_callers: settings.shows_callers,
            finds_copies: settings.finds_copies,
            looks_up: settings.looks_up,
            weighs_findings: settings.is_on(CallStep::WeighFindings),
            doubt_must_fix: settings.is_on(CallStep::DoubtMustFix),
            summarize: settings.is_on(CallStep::Summarize),
            ..ReviewOptions::default()
        };
        let names = &settings.prompts.used().names;
        let mut review = match review(crew, &options, &pull_request, found).await {
            Ok(review) => review,
            Err(ReviewError::NothingToReview) => {
                return Ok(Answer::nothing_new(open, of(&versions, is_reviewed)));
            }
            Err(error) => {
                return Err(explained(
                    &settings.prompts.texts(),
                    &[CallStep::Find],
                    error,
                ));
            }
        };
        self.note_use(job, &options, &own, &pull_request).await;
        let Missing {
            unsearched,
            gaps,
            without,
        } = complete(&mut review, unlisted, settings, &mut notes);
        let unsearched = unsearched.map(|text| {
            if review.not_reviewed.iter().any(NotReviewed::can_be_next) {
                format!("{text} {GO_ON}")
            } else {
                text
            }
        });
        let covered = of(&versions, |path| {
            is_reviewed(path) || review.reviewed.contains(path)
        });
        let files = &pull_request.files;
        add_repeated(&mut open, history.reported, &review.repeated, files);
        Ok(Answer {
            findings: record::findings(&review, files, &options.rules, names, open),
            review: Some(review),
            covered,
            notes,
            unsearched,
            gaps,
            without,
        })
    }
}

/// What a review reads.
pub(super) struct Read {
    pub pull_request: PullRequest,
    pub instructions: String,
}

/// Fetches the changed files, the code around them and the instructions of the base branch. What is
/// missing afterwards is told in the `notes`.
pub(super) async fn read(
    repo: &RepoClient,
    info: PullRequestInfo,
    listed: Vec<PatchFile>,
    skipped: Vec<SkippedFile>,
    settings: &Settings,
    is_reviewed: impl Fn(&String) -> bool,
    notes: &mut Vec<String>,
) -> Result<Read, GitHubError> {
    let callers = settings.shows_callers;
    let changed = listed.iter().filter(|file| !is_reviewed(&file.diff.path));
    let changed = changed.map(|file| file.diff.path.as_str());
    let whole = settings.looks_up || settings.docs.needs_whole_repository(changed.clone());
    let changed = changed.chain(skipped.iter().map(|file| file.path.as_str()));
    let changed: Vec<String> = changed.map(str::to_owned).collect();
    let (files, instructions, codebase) = future::try_join3(
        download(repo, listed, |file| is_reviewed(&file.diff.path)),
        repo.branch_file(&info.base_ref, INSTRUCTIONS_PATH, MAX_INSTRUCTIONS_BYTES),
        async { Ok(fetch_whole(repo, &info.head_sha, &changed, whole, callers).await) },
    )
    .await?;
    let codebase = match codebase {
        Err(ArchiveError::TooLarge) => {
            let (files, skipped) = (files.clone(), skipped.clone());
            fetch_part(repo, &info.head_sha, files, skipped, callers, notes).await
        }
        other => other,
    };
    let codebase = codebase.unwrap_or_else(|error| {
        let error = format!("{:#}", anyhow::Error::from(error));
        tracing::warn!(error, "reviewing without the rest of the repository");
        notes.push(format!(
            "Reviewed without the rest of the repository: {error}."
        ));
        Codebase::default()
    });
    let instructions = match instructions {
        BranchFile::Text(text) => text.trim().to_owned(),
        BranchFile::Missing => String::new(),
        BranchFile::Unusable => {
            notes.push(format!(
                "{INSTRUCTIONS_PATH} was ignored, because it is over {} KB or not text.",
                MAX_INSTRUCTIONS_BYTES / 1024
            ));
            String::new()
        }
    };
    Ok(Read {
        pull_request: PullRequest {
            title: info.title,
            description: info.description,
            files,
            skipped,
            codebase,
        },
        instructions,
    })
}

const GO_ON: &str = "To go on where the limit was reached, comment /review.";
const UNLISTED: &str = "GitHub does not list them";

/// What a review went without, for its summary.
pub(super) struct Missing {
    /// One sentence on the files that were not searched for bugs.
    pub unsearched: Option<String>,
    pub gaps: Vec<String>,
    pub without: Vec<String>,
}

/// Prepares the answer of the models for the comments. `unlisted` files are named in it, and all that
/// is missing is added to the `notes`.
pub(super) fn complete(
    review: &mut Review,
    unlisted: usize,
    settings: &Settings,
    notes: &mut Vec<String>,
) -> Missing {
    remove_nul(review);
    // A file can miss out more than once.
    let mut seen = HashSet::new();
    review
        .not_reviewed
        .retain(|file| seen.insert(file.path.clone()));
    let mut unread: BTreeMap<&str, usize> = BTreeMap::new();
    for file in &review.not_reviewed {
        *unread.entry(file.reason).or_default() += 1;
    }
    if let Some(path) = more(unlisted, "file") {
        review.not_reviewed.push(NotReviewed {
            path,
            reason: UNLISTED,
        });
        unread.insert(UNLISTED, unlisted);
    }
    let unsearched = unsearched(unread);
    // Before all other notes, because some pages only show the first one.
    if let Some(note) = &unsearched {
        notes.insert(0, note.clone());
    }
    let unchecked = review.unchecked.iter();
    notes.extend(unchecked.map(|NotReviewed { path, reason }| {
        format!("{path} was not compared with the code: {reason}.")
    }));
    let names = &settings.prompts.used().names;
    let gaps = review.prompt_gaps.iter().map(|gap| prompt_gap(gap, names));
    let guides = review.guide_gaps.iter().map(guide_gap);
    let gaps: Vec<String> = guides.chain(gaps).collect();
    notes.extend_from_slice(&gaps);
    let texts = settings.prompts.texts();
    let without = review.unanswered.iter().map(|step| without(*step, &texts));
    let without: Vec<String> = without.collect();
    notes.extend_from_slice(&without);
    Missing {
        unsearched,
        gaps,
        without,
    }
}

/// Such as "3 files not searched for bugs: for 2, the change is too large; for 1, GitHub does not
/// list them."
fn unsearched(reasons: BTreeMap<&str, usize>) -> Option<String> {
    let total: usize = reasons.values().sum();
    let mut reasons = Vec::from_iter(reasons);
    reasons.sort_by_key(|(_, count)| Reverse(*count));
    let why = match reasons.as_slice() {
        [] => return None,
        [(reason, _)] => (*reason).to_owned(),
        several => {
            let several = several.iter();
            let several = several.map(|(reason, count)| format!("for {count}, {reason}"));
            several.collect::<Vec<_>>().join("; ")
        }
    };
    let files = if total == 1 { "file" } else { "files" };
    Some(format!("{total} {files} not searched for bugs: {why}."))
}

/// Finds out who does what. The search, the checks and the summary need a model. Everything else is
/// left out without one, and the review says so.
fn crew(
    settings: &Settings,
    providers: &[Provider],
    client: impl Fn(CallStep, Vec<GatewayConfig>) -> ModelClient,
) -> Result<Crew, MissingModel> {
    let needed = |step| {
        let gateways = settings.gateways(step, providers)?;
        Ok(client(step, gateways))
    };
    let left_out = |step| client(step, settings.models(step).usable(providers));
    let summarizer = if settings.is_on(CallStep::Summarize) {
        needed(CallStep::Summarize)?
    } else {
        left_out(CallStep::Summarize)
    };
    let mut crew = Crew::new(
        needed(CallStep::Find)?,
        needed(CallStep::Verify)?,
        summarizer,
    )
    .with_model(CallStep::Sort, needed(CallStep::Sort)?);
    for step in [
        CallStep::ExtractRules,
        CallStep::SearchRules,
        CallStep::JudgeRules,
        CallStep::DoubtBreaks,
        CallStep::WeighFindings,
        CallStep::DoubtMustFix,
        CallStep::CheckTicket,
        CallStep::CheckGuides,
        CallStep::WeighRules,
        CallStep::CheckComments,
        CallStep::DoubtComments,
    ] {
        crew = crew.with_model(step, left_out(step));
    }
    let custom = settings.prompts.active().filter_map(|prompt| {
        Some(CustomPrompt {
            id: PromptId(prompt.id),
            text: prompt.text.clone(),
            files: prompt.files()?,
            model: client(CallStep::Custom, prompt.models.usable(providers)),
        })
    });
    Ok(crew
        .with_prompts(settings.prompts.texts())
        .with_custom(custom.collect()))
}

fn guide_gap(gap: &GuideGap) -> String {
    let files = if gap.files == 1 { "file" } else { "files" };
    format!(
        "{} {files} not compared with the guides: {}.",
        gap.files, gap.reason
    )
}

/// Says what a custom prompt did not look at.
fn prompt_gap(gap: &PromptGap, names: &PromptNames) -> String {
    let name = names.get(&gap.prompt).map_or("", String::as_str);
    let files = if gap.files == 1 { "file" } else { "files" };
    format!(
        "The prompt \"{name}\" did not look at {} {files}: {}.",
        gap.files, gap.reason
    )
}

/// Reads the code around the `changed` files. When those of their language do not fit, it goes without
/// them.
pub(crate) async fn fetch_codebase(
    repo: &RepoClient,
    commit: &str,
    changed: &[String],
) -> Result<Codebase, ArchiveError> {
    let found = fetch_whole(repo, commit, changed, false, false).await;
    let mut paths = changed.iter();
    if matches!(found, Err(ArchiveError::TooLarge))
        && paths.any(|path| Codebase::reads_only_for_change(path))
    {
        return fetch_whole(repo, commit, &[], false, false).await;
    }
    found
}

/// Reads the code around the change, so that the review can look up definitions and callers.
/// Changed rules and lookups can be about the `whole` repository, but a review does not fail for
/// them.
async fn fetch_whole(
    repo: &RepoClient,
    commit: &str,
    changed: &[String],
    whole: bool,
    callers: bool,
) -> Result<Codebase, ArchiveError> {
    let paths: Vec<&str> = changed.iter().map(String::as_str).collect();
    let misses_scripts = Arc::new(AtomicBool::new(false));
    let reads = Codebase::reader(&paths, callers);
    let reads = {
        let misses_scripts = Arc::clone(&misses_scripts);
        move |path: &str| {
            let is_read = reads(path);
            if !is_read && Codebase::can_use_scripts(path) {
                misses_scripts.store(true, Ordering::Relaxed);
            }
            is_read
        }
    };
    let mut files = Err(ArchiveError::TooLarge);
    if whole && let Ok(filter) = ReviewFilter::new(&[]) {
        let reads = reads.clone();
        let is_wanted = move |path: &str| reads(path) || Repository::reads(path, &filter);
        files = repo.source_files(commit, CODEBASE_LIMITS, is_wanted).await;
    }
    if matches!(files, Err(ArchiveError::TooLarge)) {
        files = repo.source_files(commit, CODEBASE_LIMITS, reads).await;
    }
    let codebase = index(files?).await?;
    Ok(if misses_scripts.load(Ordering::Relaxed) {
        codebase.missing_scripts()
    } else {
        codebase
    })
}

/// Reads only the files of a large repository that define what the change uses and, for `callers`,
/// those that can use what it alters.
async fn fetch_part(
    repo: &RepoClient,
    commit: &str,
    files: Vec<ChangedFile>,
    skipped: Vec<SkippedFile>,
    callers: bool,
    notes: &mut Vec<String>,
) -> Result<Codebase, ArchiveError> {
    let paths = files.iter().map(|file| file.diff.path.as_str());
    let paths = paths.chain(skipped.iter().map(|file| file.path.as_str()));
    let reads = Codebase::reader(&paths.collect::<Vec<_>>(), callers);
    let filters = tokio::task::spawn_blocking(move || {
        let changed = callers.then(|| ChangedNames::of(&files, &skipped).filter());
        (UsedNames::of(&files).filter(), changed)
    });
    let (is_used, has_use) = filters.await.map_err(|error| unreadable(&error))?;
    let is_wanted = move |path: &str, text: &str| {
        is_used(path, text) || has_use.as_ref().is_some_and(|has_use| has_use(path, text))
    };
    let found = repo.files_with(commit, CODEBASE_LIMITS, reads, is_wanted);
    let codebase = index(found.await?).await?.as_part();
    let read = if callers {
        "files that the change uses or that can use the changed code were read."
    } else {
        "files that the change uses were read."
    };
    notes.push(format!(
        "The repository is over the size limit, so only {read}"
    ));
    Ok(codebase)
}

async fn index(files: Vec<ArchivedFile>) -> Result<Codebase, ArchiveError> {
    let files = files.into_iter().map(|file| SourceFile {
        path: file.path,
        content: file.content,
    });
    tokio::task::spawn_blocking(|| Codebase::new(files))
        .await
        .map_err(|error| unreadable(&error))
}

fn unreadable(error: &tokio::task::JoinError) -> ArchiveError {
    ArchiveError::Unreadable(std::io::Error::other(without_message(error)))
}

/// Finds the lines that changed since the last review, for each file that it covered. What a rebase
/// brings into a file counts too. All of a file counts as new when the old version cannot be read,
/// and when the pull request shows other parts of the same text than before.
async fn changed_since(
    repo: &RepoClient,
    job: &Job,
    history: &History,
    files: &[ChangedFile],
) -> Result<HashMap<String, BTreeSet<u32>>, GitHubError> {
    let last = history.last.as_ref();
    let Some(last) = last.filter(|last| last.base_ref == job.base_ref) else {
        return Ok(HashMap::new());
    };
    let covered = files.iter().filter_map(|file| {
        let path = &file.diff.path;
        let is_covered = !file.already_reviewed && history.reviewed_files.contains_key(path);
        let content = file.content.as_ref()?;
        is_covered.then_some((path, content))
    });
    let compared = covered.map(|(path, content)| async move {
        let before = repo.branch_file(&last.head_sha, path, MAX_COMPARED_BYTES);
        let BranchFile::Text(before) = before.await? else {
            return Ok(None);
        };
        let lines = changed_lines(&before, content);
        Ok((!lines.is_empty()).then(|| (path.clone(), lines)))
    });
    // Collected first, because the compiler cannot tell otherwise that this may move to a thread.
    stream::iter(compared.collect::<Vec<_>>())
        .buffer_unordered(PARALLEL_DOWNLOADS)
        .try_filter_map(future::ok)
        .try_collect()
        .await
}

/// Fetches the full text of the files that need a review.
async fn download(
    repo: &RepoClient,
    files: Vec<PatchFile>,
    is_reviewed: impl Fn(&PatchFile) -> bool,
) -> Result<Vec<ChangedFile>, GitHubError> {
    let mut downloads_left = MAX_DOWNLOADS;
    let bytes_left = &AtomicUsize::new(DOWNLOADED_BYTES);
    stream::iter(files)
        .map(|file| {
            let already_reviewed = is_reviewed(&file);
            let wanted = !already_reviewed && !file.blob_sha.is_empty() && downloads_left > 0;
            downloads_left -= usize::from(wanted);
            async move {
                Ok(ChangedFile {
                    content: if wanted && bytes_left.load(Ordering::Relaxed) > 0 {
                        repo.file_content(&file.blob_sha).await?
                    } else {
                        None
                    },
                    diff: file.diff,
                    already_reviewed,
                })
            }
        })
        .buffered(PARALLEL_DOWNLOADS)
        // In the order of the list, so that a retry shows the model the same.
        .map_ok(|mut file| {
            let size = file.content.as_ref().map_or(0, String::len);
            let left = bytes_left.load(Ordering::Relaxed).checked_sub(size);
            bytes_left.store(left.unwrap_or_default(), Ordering::Relaxed);
            file.content = file.content.filter(|_| left.is_some());
            file
        })
        .try_collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_files_that_were_not_searched_are_one_sentence() {
        let told =
            |reasons: &[(&'static str, usize)]| unsearched(reasons.iter().copied().collect());
        assert_eq!(told(&[]), None);
        assert_eq!(
            told(&[("it is big", 1)]).unwrap(),
            "1 file not searched for bugs: it is big."
        );
        assert_eq!(
            told(&[("it is big", 65), ("the money is gone", 68)]).unwrap(),
            "133 files not searched for bugs: for 68, the money is gone; for 65, it is big."
        );
    }
}

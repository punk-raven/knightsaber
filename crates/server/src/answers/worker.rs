use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knightsaber_engine::answer::{self, Answer, Lesson, Outcome, Said, Speaker, Talk};
use knightsaber_engine::{ChangedFile, Codebase, Crew, Fingerprint, ReviewError};
use knightsaber_github::{
    CodeComment, CommentId, GitHubError, PullRequestInfo, RepoClient, RepoName,
};
use knightsaber_llm::{CallStep, LlmError, ModelClient};
use sqlx::types::Json;
use tokio::sync::Mutex;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::elsewhere::surroundings;
use super::lessons::{KnownLesson, Lessons, Place};
use super::store::{AnswerStatus, Answers, Finished, Job};
use super::text::{self, Facts};
use super::triage::{Command, Us};
use super::{Decision, DecisionKind, Decisions, Verdict, reopen};
use crate::calls::Payer;
use crate::github_app::GitHubLink;
use crate::knowledge::{Known, knowledge_for_review};
use crate::open::still_open;
use crate::publish::finding_of;
use crate::queue::{History, ReviewStatus};
use crate::record::{FindingKind, StoredFinding};
use crate::reviewer::{
    LEASE, REVIEW_MIB, Reviewer, fetch_codebase, give_back, limit_wait, lose_lease, retry_wait,
};
use crate::scans::Scanner;
use crate::settings::Settings;

const LEASE_CHECK: Duration = Duration::from_secs(30);
const REVIEW_CHECK: Duration = Duration::from_secs(20);
const MAX_ATTEMPTS: i32 = 5;
/// So often a model answers in one conversation. Then a person decides.
const MAX_PER_THREAD: i64 = 5;
/// GitHub asks for this between two texts of one App.
const PAUSE: Duration = Duration::from_secs(1);

/// Works on replies, one step at a time.
pub(crate) struct Answerer {
    pub store: Answers,
    lessons: Lessons,
    reviewer: Arc<Reviewer>,
    last_post: Mutex<Option<Instant>>,
}

enum Next {
    /// The outcome is stored.
    Done,
    /// It has to wait, for example for a review.
    After(Duration),
    /// Something has changed in the meantime.
    Again,
}

/// The comment that gets the answer.
struct Asked<'a> {
    comment: &'a CodeComment,
    /// The conversation up to it, without the comment about the finding.
    before: &'a [CodeComment],
    /// The newest comment that is answered too.
    newest: CommentId,
    /// Every comment of people up to that one.
    read: Vec<CommentId>,
}

/// What everything is judged by, as it is right now.
struct Case {
    pull: PullRequestInfo,
    finding: StoredFinding,
    /// The finding at the lines where its code is now, if it is unchanged.
    place: Option<StoredFinding>,
    /// Whether the last review of the newest commit no longer lists it.
    is_gone: bool,
    file: Option<ChangedFile>,
    decided: Option<DecisionKind>,
}

/// What is said, and what follows from it.
struct Decided {
    verdict: Verdict,
    decision: Option<DecisionKind>,
    answer: Option<Answer>,
    known: Vec<KnownLesson>,
}

impl From<Verdict> for Decided {
    fn from(verdict: Verdict) -> Self {
        Self {
            verdict,
            decision: verdict.decision(),
            answer: None,
            known: Vec::new(),
        }
    }
}

impl Case {
    fn is_secret(&self) -> bool {
        let now = self.place.as_ref().unwrap_or(&self.finding);
        self.finding.scanner == Some(Scanner::Secrets)
            || self
                .file
                .as_ref()
                .is_some_and(|file| answer::hides_secret(file, now.start_line, now.end_line))
    }

    /// Answers what is clear without a model.
    fn obey(&self, command: Command) -> Option<Decided> {
        let verdict = match command {
            Command::SetAside if self.is_secret() => Verdict::Secret,
            Command::SetAside => Verdict::SetAside,
            Command::Reopen if self.decided.is_some() => Verdict::Reopened,
            Command::Reopen => Verdict::IsOpen,
            Command::SaysFixed if self.is_gone => {
                return Some(Decided {
                    // The reviews have found out already, and may find it again.
                    decision: None,
                    ..Verdict::Fixed.into()
                });
            }
            Command::SaysFixed if self.finding.scanner.is_some() => Verdict::Scanned,
            Command::SaysFixed if self.place.is_some() => Verdict::Unchanged,
            Command::SaysFixed => return None,
        };
        Some(verdict.into())
    }

    /// What the outcome of the model means for this finding.
    fn verdict(&self, outcome: Outcome) -> Verdict {
        match outcome {
            Outcome::Wrong | Outcome::Fixed | Outcome::SetAside if self.is_secret() => {
                Verdict::Secret
            }
            Outcome::Wrong | Outcome::Fixed if self.finding.scanner.is_some() => Verdict::Scanned,
            Outcome::Explained => Verdict::Explained,
            Outcome::Stands => Verdict::Stands,
            Outcome::Wrong => Verdict::Wrong,
            Outcome::Fixed => Verdict::Fixed,
            Outcome::SetAside => Verdict::SetAside,
            Outcome::Reopened if self.decided.is_some() => Verdict::Reopened,
            Outcome::Reopened => Verdict::IsOpen,
            Outcome::NotForMe => Verdict::NotForMe,
        }
    }

    fn write(&self, decided: &Decided, github: &GitHubLink) -> String {
        let answer = decided.answer.as_ref();
        let facts = Facts {
            reason: answer.map_or("", |answer| &answer.text),
            proof: answer.and_then(|answer| answer.proof.as_ref()),
            line: self.place.as_ref().map_or(0, |now| now.start_line),
            head_sha: &self.pull.head_sha,
            decided: self.decided,
            can_set_aside: !self.is_secret(),
        };
        text::write(decided.verdict, &facts, &github.look())
    }
}

impl Answerer {
    pub fn new(store: Answers, reviewer: Arc<Reviewer>) -> Self {
        Self {
            lessons: Lessons::new(reviewer.pool.clone()),
            store,
            reviewer,
            last_post: Mutex::default(),
        }
    }

    #[tracing::instrument(skip_all, fields(id = job.id, repo = job.repo, number = job.number))]
    pub async fn work(&self, job: Job, stop: &CancellationToken) {
        let result = tokio::select! {
            result = self.step(&job) => result,
            () = lose_lease(LEASE_CHECK, || self.store.renew(&job, LEASE)) => {
                tracing::info!("another worker has taken over the answer");
                return;
            }
            // Another worker starts over once the lease has run out.
            () = stop.cancelled() => return,
        };
        let stored = match result {
            Ok(Next::Done) => Ok(()),
            Ok(Next::After(wait)) => self.store.release(&job, wait, false).await,
            Ok(Next::Again) => self.store.release(&job, Duration::ZERO, true).await,
            Err(error) => self.fail(&job, &error).await,
        };
        if let Err(error) = stored {
            tracing::error!(%error, "could not store an answer");
        }
    }

    async fn fail(&self, job: &Job, error: &anyhow::Error) -> sqlx::Result<()> {
        let message = format!("{error:#}");
        tracing::warn!(error = message, "a reply could not be answered");
        // The job may still count what the answer needed. Posting it has attempts of its own.
        let attempts = self.store.attempts(job).await?;
        match retry_wait(error, attempts) {
            Some(wait) if attempts < MAX_ATTEMPTS => self.store.release(job, wait, true).await,
            _ => self.store.fail(job, &message).await,
        }
    }

    async fn step(&self, job: &Job) -> Result<Next> {
        if job.attempts > MAX_ATTEMPTS {
            self.store.fail(job, "It was tried too often.").await?;
            return Ok(Next::Done);
        }
        let name: RepoName = job.repo.parse()?;
        let settings = self.reviewer.settings.load_for(job.repo_id).await?;
        if !self.reviewer.accounts.allows_repo(&name) {
            return self.ignore(job, "The account is not allowed.").await;
        }
        let repo = self.reviewer.github.repo(job.installation_id, name).await?;
        let Some(comment) = job.comment_id.map(CommentId) else {
            return self.try_out(job, &repo, &settings).await;
        };
        if !settings.is_on(CallStep::AnswerComment) && job.status != AnswerStatus::Posting {
            return self.ignore(job, "Answers are switched off.").await;
        }
        let slug = self.reviewer.github.slug().await?;
        let us = Us(&slug);
        // The comment itself can be gone while its answer waits to be posted.
        let is_waiting = job.status == AnswerStatus::Posting;
        let first = job.thread_id.filter(|_| is_waiting).map(CommentId);
        let thread = repo
            .review_thread(job.number, first.unwrap_or(comment))
            .await?;
        if is_waiting {
            if !settings.answers_live() {
                let note = "Answers were switched to silent before this one was posted.";
                self.store.fail(job, note).await?;
                return Ok(Next::Done);
            }
            return self.post(job, &repo, us, &thread).await;
        }
        let first = thread.first().filter(|first| us.wrote(first));
        let Some(fingerprint) = first.and_then(|first| finding_of(&first.body)) else {
            return self.ignore(job, "It is not below a finding.").await;
        };
        let waiting = self.store.waiting(job).await?;
        let is_open = |at: &usize| {
            let comment = &thread[*at];
            waiting.contains(&comment.id)
                && !comment.is_bot
                && !us.has_answered(&thread, comment.id)
                && us.is_addressed(&thread, *at)
        };
        let open: Vec<usize> = (1..thread.len()).filter(is_open).collect();
        let Some(&newest) = open.last() else {
            return self.ignore(job, "Nobody has asked knightsaber.").await;
        };
        let pull = repo.pull_request(job.number).await?;
        if !pull.is_open {
            return self.ignore(job, "The pull request is closed.").await;
        }
        let history = self
            .reviewer
            .queue
            .history(job.pull(), ReviewStatus::Posted)
            .await?;
        let Some((finding, is_listed)) = look_up(history, &fingerprint) else {
            return self.ignore(job, "The finding is no longer known.").await;
        };
        let Some(at) = whom_to_answer(&repo, &thread, &open).await? else {
            return self
                .turn_away(job, &repo, us, &thread, newest, &settings)
                .await;
        };
        if !job.is_late && self.reviewer.queue.is_reviewing(job.pull()).await? {
            return Ok(Next::After(REVIEW_CHECK));
        }
        let asked = Asked {
            comment: &thread[at],
            before: &thread[1..at],
            newest: thread[newest].id,
            read: thread[1..=newest]
                .iter()
                .filter(|other| !us.wrote(other))
                .map(|other| other.id)
                .collect(),
        };
        let case = self.open_case(job, &repo, pull, finding, is_listed).await?;
        let talk = conversation(us, &asked);
        let decided = match self.decide(job, &repo, &settings, &case, &talk).await? {
            Ok(decided) => decided,
            Err(next) => return Ok(next),
        };
        if decided.verdict == Verdict::NotForMe {
            return self.ignore(job, "It needs no answer.").await;
        }
        let limits = [Verdict::ThreadLimit, Verdict::PullLimit];
        if limits.contains(&decided.verdict) && self.store.was_told(job, decided.verdict).await? {
            return self.ignore(job, "The limit for answers is reached.").await;
        }
        let text = case.write(&decided, &self.reviewer.github);
        let finished = Finished {
            verdict: decided.verdict,
            fingerprint: &fingerprint.to_string(),
            commenter: &asked.comment.author,
            question: &asked.comment.body,
            reply: &text,
            covers: Some(asked.newest),
            asked: Some(asked.comment.id),
            read: &asked.read,
        };
        if !settings.answers_live() {
            let pool = self.store.pool();
            self.store
                .finish(job, AnswerStatus::Saved, &finished, pool)
                .await?;
            self.store.cover(job, asked.newest).await?;
            return Ok(Next::Done);
        }
        // Reading the code and asking the model took a while.
        let thread = repo.review_thread(job.number, comment).await?;
        let is_same = thread
            .iter()
            .any(|now| now.id == asked.comment.id && now.body == asked.comment.body);
        let head_sha = repo.pull_request(job.number).await?.head_sha;
        if !is_same || head_sha != case.pull.head_sha {
            return Ok(Next::Again);
        }
        if !self.save(job, &case, &decided, &finished).await? {
            return Ok(Next::Done);
        }
        self.store.cover(job, asked.newest).await?;
        if let Some(lesson) = decided.answer.as_ref().and_then(|own| own.lesson.as_ref()) {
            self.learn(job, lesson, &decided.known).await;
        }
        let job = Job {
            reply: Some(text),
            covers: Some(asked.newest.0),
            ..job.clone()
        };
        self.post(&job, &repo, us, &thread).await
    }

    async fn ignore(&self, job: &Job, note: &str) -> Result<Next> {
        self.store.ignore(job, note).await?;
        Ok(Next::Done)
    }

    /// Tells somebody without write access once in a conversation why there is no answer. It costs
    /// nothing, and nothing that they wrote is kept.
    async fn turn_away(
        &self,
        job: &Job,
        repo: &RepoClient,
        us: Us<'_>,
        thread: &[CodeComment],
        newest: usize,
        settings: &Settings,
    ) -> Result<Next> {
        let first = thread.first().and_then(|first| finding_of(&first.body));
        let fingerprint = first.map(|own| own.to_string()).unwrap_or_default();
        let newest = &thread[newest];
        let mut own = thread.iter().filter(|other| us.wrote(other));
        let was_told = own.any(|own| own.body.starts_with(text::NO_ACCESS))
            || self.store.was_told(job, Verdict::NoAccess).await?;
        if !settings.answers_live() || was_told {
            self.store.refuse(job, &fingerprint, &newest.author).await?;
            return Ok(Next::Done);
        }
        let finished = Finished {
            verdict: Verdict::NoAccess,
            fingerprint: &fingerprint,
            commenter: &newest.author,
            question: "",
            reply: text::NO_ACCESS,
            covers: Some(newest.id),
            asked: Some(newest.id),
            read: &[newest.id],
        };
        let pool = self.store.pool();
        if !self
            .store
            .finish(job, AnswerStatus::Posting, &finished, pool)
            .await?
        {
            return Ok(Next::Done);
        }
        self.store.cover(job, newest.id).await?;
        let job = Job {
            reply: Some(text::NO_ACCESS.to_owned()),
            covers: Some(newest.id.0),
            ..job.clone()
        };
        self.post(&job, repo, us, thread).await
    }

    /// Stores the answer together with what it changes, before anybody can see it.
    async fn save(
        &self,
        job: &Job,
        case: &Case,
        decided: &Decided,
        finished: &Finished<'_>,
    ) -> Result<bool> {
        let mut transaction = self.store.pool().begin().await?;
        let is_ours = self
            .store
            .finish(job, AnswerStatus::Posting, finished, &mut *transaction)
            .await?;
        if !is_ours {
            return Ok(false);
        }
        if let Some(kind) = decided.decision {
            let files = case.file.as_slice();
            let place = case.place.as_ref();
            let decision = Decision {
                kind,
                decided_by: finished.commenter.to_owned(),
                finding: Json(place.unwrap_or(&case.finding).clone()),
                surroundings: place.and_then(|place| surroundings(place, files)),
            };
            decision.save(job.pull(), &mut *transaction).await?;
        }
        if decided.verdict == Verdict::Reopened {
            reopen(job.pull(), &case.finding.fingerprint, &mut *transaction).await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    /// Posts the stored answer, unless it is on GitHub already or its comment is gone, and writes the
    /// summary again.
    async fn post(
        &self,
        job: &Job,
        repo: &RepoClient,
        us: Us<'_>,
        thread: &[CodeComment],
    ) -> Result<Next> {
        let (Some(reply), Some(first)) = (&job.reply, thread.first()) else {
            self.store.fail(job, "The conversation is gone.").await?;
            self.reviewer.rewrite_summary(job.pull(), repo).await?;
            return Ok(Next::Done);
        };
        let covers = job.covers.map(CommentId);
        let mut own = thread.iter().filter(|other| us.wrote(other));
        let known = own.find(|own| covers.is_some() && text::answered_by(&own.body) == covers);
        let is_there = |asked| thread.iter().any(|comment| comment.id.0 == asked);
        if known.is_none() && !job.asked_id.is_none_or(is_there) {
            let there: Vec<_> = thread.iter().map(|comment| comment.id).collect();
            // What the comment has decided stays.
            self.reviewer.rewrite_summary(job.pull(), repo).await?;
            self.store.take_back(job, &there).await?;
            return Ok(Next::Done);
        }
        let posted = match known {
            Some(own) => Ok(own.id),
            None => {
                self.say(
                    repo,
                    job.number,
                    first.id,
                    &text::with_marker(reply, covers),
                )
                .await
            }
        };
        self.reviewer.rewrite_summary(job.pull(), repo).await?;
        self.store.posted(job, posted?).await?;
        Ok(Next::Done)
    }

    async fn say(
        &self,
        repo: &RepoClient,
        number: i64,
        first: CommentId,
        body: &str,
    ) -> Result<CommentId, GitHubError> {
        let mut last = self.last_post.lock().await;
        if let Some(last) = *last {
            tokio::time::sleep_until(last + PAUSE).await;
        }
        let posted = repo.reply(number, first, body).await;
        *last = Some(Instant::now());
        posted
    }

    async fn learn(&self, job: &Job, lesson: &Lesson, known: &[KnownLesson]) {
        let place = Place {
            installation_id: job.installation_id,
            repo: &job.repo,
            pull: job.pull(),
        };
        if let Err(error) = self.lessons.learn(place, lesson, known).await {
            tracing::warn!(%error, "could not keep the reason that somebody gave");
        }
    }

    /// Answers a text from the panel like a reply, but only shows the answer there.
    async fn try_out(&self, job: &Job, repo: &RepoClient, settings: &Settings) -> Result<Next> {
        let fingerprint = Fingerprint::from(job.fingerprint.clone().unwrap_or_default());
        let mut found = None;
        for ended in [ReviewStatus::Saved, ReviewStatus::Posted] {
            let history = self.reviewer.queue.history(job.pull(), ended).await?;
            found = found.or_else(|| look_up(history, &fingerprint));
        }
        if found.is_none() {
            // The page of an older review also shows minor findings that are gone by now.
            let gone = self
                .reviewer
                .queue
                .finding(job.pull(), &fingerprint)
                .await?;
            found = gone.map(|finding| (finding, false));
        }
        let Some((finding, is_listed)) = found else {
            return self.ignore(job, "The finding is no longer known.").await;
        };
        let pull = repo.pull_request(job.number).await?;
        let case = self.open_case(job, repo, pull, finding, is_listed).await?;
        let talk = [Said {
            by: Speaker::Asker,
            text: job.question.clone(),
        }];
        let decided = match self.decide(job, repo, settings, &case, &talk).await? {
            Ok(decided) => decided,
            Err(_) => {
                let note = "The spending limit of this server is reached.";
                self.store.fail(job, note).await?;
                return Ok(Next::Done);
            }
        };
        let finished = Finished {
            verdict: decided.verdict,
            fingerprint: &fingerprint.to_string(),
            commenter: "",
            question: &job.question,
            reply: &case.write(&decided, &self.reviewer.github),
            covers: None,
            asked: None,
            read: &[],
        };
        let pool = self.store.pool();
        self.store
            .finish(job, AnswerStatus::Saved, &finished, pool)
            .await?;
        Ok(Next::Done)
    }

    async fn open_case(
        &self,
        job: &Job,
        repo: &RepoClient,
        pull: PullRequestInfo,
        finding: StoredFinding,
        is_listed: bool,
    ) -> Result<Case> {
        let decisions = Decisions::load(&self.reviewer.pool, job.pull()).await?;
        let files = repo.changed_files(job.number).await?;
        let file = files
            .into_iter()
            .find(|file| file.diff.path == finding.path);
        let file = match file {
            Some(file) if file.blob_sha.is_empty() => Some((file.diff, None)),
            Some(file) => Some((file.diff, repo.file_content(&file.blob_sha).await?)),
            None => None,
        };
        let file = file.map(|(diff, content)| ChangedFile {
            diff,
            content,
            already_reviewed: false,
        });
        let now = file.as_slice();
        let place = still_open(vec![finding.clone()], now, |_| false).pop();
        let was_reviewed = self
            .reviewer
            .queue
            .has_reviewed(job.pull(), &pull.head_sha)
            .await?;
        Ok(Case {
            is_gone: file.is_none() || was_reviewed && !is_listed,
            decided: decisions.kind(&finding),
            pull,
            finding,
            place,
            file,
        })
    }

    /// Finds out what the last comment leads to. The inner error means that it has to wait.
    async fn decide(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        case: &Case,
        talk: &[Said],
    ) -> Result<Result<Decided, Next>> {
        let said = talk.last().map_or("", |said| said.text.as_str());
        if let Some(decided) = Command::read(said).and_then(|command| case.obey(command)) {
            return Ok(Ok(decided));
        }
        if job.thread_id.is_some() && self.store.count_answered(job).await? >= MAX_PER_THREAD {
            return Ok(Ok(Verdict::ThreadLimit.into()));
        }
        let error = match self.ask(job, repo, settings, case, talk).await {
            Ok((answer, known)) => {
                let verdict = case.verdict(answer.outcome);
                return Ok(Ok(Decided {
                    verdict,
                    decision: verdict.decision(),
                    answer: Some(answer),
                    known,
                }));
            }
            Err(error) => error,
        };
        if let Some(ReviewError::Model(LlmError::ReviewLimit { .. })) = error.downcast_ref() {
            return Ok(Ok(Verdict::PullLimit.into()));
        }
        let Some(wait) = limit_wait(&error) else {
            return Err(error);
        };
        if settings.answers_live()
            && let Some(first) = job.thread_id
            && self.store.is_first_to_wait(job).await?
        {
            let body = text::with_marker(text::WAITS, None);
            self.say(repo, job.number, CommentId(first), &body).await?;
        }
        self.store.hold(job).await?;
        Ok(Err(Next::After(wait)))
    }

    async fn ask(
        &self,
        job: &Job,
        repo: &RepoClient,
        settings: &Settings,
        case: &Case,
        talk: &[Said],
    ) -> Result<(Answer, Vec<KnownLesson>)> {
        let crew = self.crew(job, settings).await?;
        let mut room = Arc::clone(&self.reviewer.memory)
            .acquire_many_owned(REVIEW_MIB)
            .await?;
        // The finding already says which rule of a pack it is about.
        let no_packs = Vec::new();
        let changed = [case.finding.path.clone()];
        let (
            codebase,
            Known {
                rules, background, ..
            },
            known,
        ) = tokio::join!(
            fetch_codebase(repo, &case.pull.head_sha, &changed, false, false),
            knowledge_for_review(
                &self.reviewer.knowledge,
                repo,
                job.installation_id,
                job.repo_id,
                no_packs,
            ),
            self.lessons.known(job.repo_id),
        );
        let codebase = codebase.unwrap_or_else(|error| {
            let error = format!("{:#}", anyhow::Error::from(error));
            tracing::warn!(error, "answering without the rest of the repository");
            Codebase::default()
        });
        let text = case.file.as_ref().and_then(|file| file.content.as_ref());
        give_back(&mut room, codebase.size() + text.map_or(0, String::len));
        let known = known?;
        let lessons: Vec<String> = known.iter().map(|own| own.text.clone()).collect();
        let finding = case.place.as_ref().unwrap_or(&case.finding).as_finding();
        let talk = Talk {
            finding: &finding,
            thread: talk,
            file: case.file.as_ref(),
            codebase: &codebase,
            rules: &rules,
            background: &background,
            lessons: &lessons,
        };
        let answer = answer::answer(&crew, &talk).await;
        Ok((answer.map_err(ReviewError::Model)?, known))
    }

    async fn crew(&self, job: &Job, settings: &Settings) -> Result<Crew> {
        let Reviewer { http, spending, .. } = &*self.reviewer;
        let (list, settings) = self.reviewer.current_models(settings, job.repo_id).await?;
        let payer = Payer::Answer(job.id);
        let log = self.reviewer.call_log(&list, payer, job.claim, &settings);
        let budget = spending.answer_budget(job.id, settings.answers_usd, settings.limits);
        let model = |step| -> Result<ModelClient> {
            let gateways = settings.gateways(step, &list)?;
            let client = ModelClient::new(http.clone(), gateways);
            Ok(client
                .with_budget(Arc::clone(&budget))
                .with_log(Arc::clone(&log)))
        };
        let answers = model(CallStep::AnswerComment)?;
        let crew = Crew::new(answers.clone(), answers.clone(), answers)
            .with_model(CallStep::DoubtAnswer, model(CallStep::DoubtAnswer)?);
        Ok(crew.with_prompts(settings.prompts.texts()))
    }
}

/// Finds a finding that people were told about, and whether the last review still lists it.
fn look_up(history: History, fingerprint: &Fingerprint) -> Option<(StoredFinding, bool)> {
    let is_it = |finding: &&StoredFinding| finding.fingerprint == *fingerprint;
    let is_listed = history.listed.iter().any(|finding| is_it(&finding));
    // A mark in the panel says nothing about the code, and the comment is still on GitHub.
    let marked = history.rejected.iter().find(is_it).cloned();
    let Some(finding) = history.told().remove(fingerprint) else {
        return marked.map(|finding| (finding, true));
    };
    // Whether a test is there now is for the reviews to find out.
    let is_listed = is_listed || finding.kind == FindingKind::MissingTest;
    Some((finding, is_listed))
}

/// Chooses the comment that gets the answer: the last clear decision, or else the newest one.
/// Returns `None` when nobody of them has write access.
async fn whom_to_answer(
    repo: &RepoClient,
    thread: &[CodeComment],
    open: &[usize],
) -> Result<Option<usize>, GitHubError> {
    let mut rights: HashMap<&str, bool> = HashMap::new();
    let mut newest = None;
    for at in open.iter().rev().copied() {
        let CodeComment { author, body, .. } = &thread[at];
        let may_write = match rights.get(author.as_str()) {
            Some(known) => *known,
            None => {
                let may_write = repo.can_write(author).await?;
                rights.insert(author, may_write);
                may_write
            }
        };
        if !may_write {
            continue;
        }
        if matches!(
            Command::read(body),
            Some(Command::SetAside | Command::Reopen)
        ) {
            return Ok(Some(at));
        }
        newest = newest.or(Some(at));
    }
    Ok(newest)
}

fn conversation(us: Us<'_>, asked: &Asked<'_>) -> Vec<Said> {
    let before = asked.before.iter().map(|comment| Said {
        by: if us.wrote(comment) {
            Speaker::Reviewer
        } else if comment.author == asked.comment.author {
            Speaker::Asker
        } else {
            Speaker::Other
        },
        text: text::plain(&comment.body).to_owned(),
    });
    let last = Said {
        by: Speaker::Asker,
        text: asked.comment.body.clone(),
    };
    before.chain([last]).collect()
}

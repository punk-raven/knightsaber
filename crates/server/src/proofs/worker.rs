use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use knightsaber_core::diff::FileDiff;
use knightsaber_engine::{Prompts, ReviewError};
use knightsaber_github::{
    BranchFile, GitHubError, InstallationId, RepoClient, RepoName, RunId, RunStatus,
    WorkflowClient, WorkflowRun, WorkflowStart,
};
use knightsaber_llm::{CallStep, LlmError, ModelClient};
use knightsaber_proof::{
    Clip, Evidence, Expected, Gap, Guide, Item, Judged, Kind, MAX_ARCHIVE_BYTES, MAX_OWN, Moment,
    Order, OwnProof, Plan, ProofResult, Request, Side, Tone, Verdict, doubt, file_name, judge,
    plan, plan_own, preview, repair,
};
use serde_json::json;
use sqlx::types::Json;
use thiserror::Error;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::budget::ProofBudget;
use super::comment::{MARKER, Report, running, write};
use super::runner::{fallback, pick};
use super::secret;
use super::store::{Proof, ProofStatus, ProofStore};
use crate::panics::without_message;
use crate::prompts::{EditedPrompts, explained};
use crate::reviewer::{LEASE, Reviewer, retry_wait};
use crate::settings::{MissingModel, Mode};

const GUIDE: &str = ".knightsaber/PROOF.md";
const WORKFLOW: &str = "knightsaber-proof.yml";
const WORKFLOWS: &str = ".github/workflows";
const ARTIFACT: &str = "knightsaber-proof";
const MAX_GUIDE_BYTES: usize = 64 * 1024;
const MAX_WORKFLOW_BYTES: usize = 256 * 1024;
/// How many workflow files are searched for the runners that a repository uses.
const MAX_WORKFLOWS: usize = 20;

/// A second run needs at least this much of the time limit.
const SECOND_RUN_NEEDS: time::Duration = time::Duration::minutes(10);
/// What a runner may take to upload its result after its time is up.
const LATE: time::Duration = time::Duration::minutes(3);
const BLACKSMITH_WAIT: time::Duration = time::Duration::minutes(3);
const GITHUB_WAIT: time::Duration = time::Duration::minutes(15);
/// GitHub shows a new run in its list after a moment.
const LOST_AFTER: time::Duration = time::Duration::minutes(1);
const GENTLE_CANCELS: i32 = 4;
/// GitHub has ended every run by itself by then, also one that waited before it took the longest
/// time limit.
const LONGEST_RUN: time::Duration = time::Duration::hours(3);

const LEASE_CHECK: Duration = Duration::from_secs(5);
/// Also decides how soon a new push or request is noticed by the server that stores it elsewhere.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// A model that needs longer to come back is done without.
const LONGEST_PAUSE: Duration = Duration::from_secs(10 * 60);
/// Someone waits for a proof. A limit that lasts longer than this ends it.
const LONGEST_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
const NOW: Duration = Duration::ZERO;
const NO_CLAIM: &str =
    "Nothing that this pull request says about itself can be tried in a browser.";

/// Why there can be no proof. The text is shown to the reader.
#[derive(Debug, Error)]
#[error("{0}")]
struct Unprovable(String);

pub(super) fn unprovable(reason: impl Into<String>) -> anyhow::Error {
    Unprovable(reason.into()).into()
}

/// What to do after a step.
enum Next {
    /// Goes on with the next step after this time.
    After(Duration),
    /// The proof has ended.
    Done,
    /// The request does not count, so nothing is kept.
    Forget,
}

/// Works on proofs, one small step after the other, so that a restart loses little.
pub(crate) struct Prover {
    pub store: ProofStore,
    /// Proofs use the same accounts, models and daily limit as reviews.
    pub reviewer: Arc<Reviewer>,
    /// One archive at a time is unpacked and decoded.
    pub unpacking: Semaphore,
}

impl Prover {
    pub fn new(store: ProofStore, reviewer: Arc<Reviewer>) -> Self {
        Self {
            store,
            reviewer,
            unpacking: Semaphore::new(1),
        }
    }

    #[tracing::instrument(skip_all, fields(proof = proof.id, repo = proof.repo, number = proof.number))]
    pub async fn work(&self, mut proof: Proof, stop: &CancellationToken) {
        let claimed = proof.clone();
        let result = tokio::select! {
            result = self.step(&mut proof) => result,
            () = self.lose_lease(&claimed) => {
                tracing::info!("the proof was replaced");
                return;
            }
            // Another worker repeats the step once the lease has run out.
            () = stop.cancelled() => return,
        };
        let stored = match result {
            Ok(Next::After(wait)) => {
                proof.attempts = 0;
                self.store.release(&proof, wait).await.map(drop)
            }
            Ok(Next::Done) => {
                proof.status = ProofStatus::Done;
                tracing::info!("the proof has ended");
                self.store.release(&proof, NOW).await.map(drop)
            }
            Ok(Next::Forget) => self.store.forget(&proof).await,
            Err(error) => self.fail(proof, &error).await,
        };
        if let Err(error) = stored {
            tracing::error!(%error, "could not store a proof");
        }
    }

    async fn step(&self, proof: &mut Proof) -> Result<Next> {
        match proof.status {
            ProofStatus::Queued => self.prepare(proof).await,
            ProofStatus::Starting => self.start(proof).await,
            ProofStatus::Running => self.follow(proof).await,
            ProofStatus::Judging => self.judge(proof).await,
            ProofStatus::Posting => self.post(proof).await,
            ProofStatus::Done | ProofStatus::Replaced => Ok(Next::Done),
        }
    }

    /// Resolves when the proof was replaced or taken over.
    async fn lose_lease(&self, proof: &Proof) {
        let mut check = tokio::time::interval(LEASE_CHECK);
        loop {
            check.tick().await;
            match self.store.renew(proof, LEASE).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => tracing::warn!(%error, "could not renew the lease of a proof"),
            }
        }
    }

    async fn fail(&self, mut proof: Proof, error: &anyhow::Error) -> sqlx::Result<()> {
        proof.attempts += 1;
        let reason = error.downcast_ref::<Unprovable>();
        if reason.is_none() {
            let message = format!("{error:#}");
            tracing::warn!(error = message, "a step of a proof failed");
            if let Some(wait) = retry_wait(error, proof.attempts)
                && wait <= LONGEST_WAIT
            {
                return self.store.release(&proof, wait).await.map(drop);
            }
        }
        // Nobody waits for a proof that could not start by itself, so only the panel says why.
        let is_unasked = proof.is_automatic && proof.run_id.is_none() && proof.result.is_none();
        match proof.status {
            // Nobody has been found to be allowed to ask, so nobody gets an answer.
            ProofStatus::Queued if proof.head_sha.is_empty() => {
                return self.store.forget(&proof).await;
            }
            // There is a result, and only the report failed.
            ProofStatus::Posting => proof.status = ProofStatus::Done,
            _ => {
                let problem = reason.map_or_else(|| explain(error), |reason| reason.0.clone());
                let mut result = proof.result.take().map(|Json(result)| result);
                // What the first run has shown is not lost with the second one.
                if result.is_none() {
                    let gaps = std::mem::take(&mut proof.plan.gaps);
                    result = Some(ProofResult {
                        gaps,
                        ..ProofResult::failed(problem)
                    });
                }
                proof.result = result.map(Json);
                proof.status = if is_unasked {
                    ProofStatus::Done
                } else {
                    ProofStatus::Posting
                };
            }
        }
        proof.attempts = 0;
        self.store.release(&proof, NOW).await.map(drop)
    }

    async fn repo(&self, proof: &Proof) -> Result<RepoClient> {
        let installation = InstallationId(proof.installation_id);
        let github = self.reviewer.github.client()?;
        Ok(github.repo(installation, proof.repo.parse()?).await?)
    }

    pub(super) async fn workflows(&self, proof: &Proof) -> Result<WorkflowClient> {
        let installation = InstallationId(proof.installation_id);
        let github = self.reviewer.github.client()?;
        match github.workflows(installation, proof.repo.parse()?).await {
            Err(error @ GitHubError::Rejected { .. }) if error.is_refusal() => Err(unprovable(
                "The GitHub App is not allowed to start workflows here. It needs the permission \
                 \"Actions: Read and write\", and the owner of the account has to accept it.",
            )),
            result => Ok(result?),
        }
    }

    async fn model(&self, proof: &Proof, step: CallStep) -> Result<(ModelClient, Prompts)> {
        let Reviewer {
            pool,
            settings,
            providers,
            http,
            ..
        } = &*self.reviewer;
        // In this order, a model that was replaced meanwhile is never asked for at a provider that
        // is off by now.
        let providers = providers.list().await?;
        let settings = settings.load_for(proof.repo_id).await?;
        let budget = ProofBudget {
            pool: pool.clone(),
            proof_id: proof.id,
            daily_usd: settings.limits.daily_usd,
            own_usd: self.store.settings().await?.limit_usd,
        };
        let gateways = settings.gateways(step, &providers)?;
        let model = ModelClient::new(http.clone(), gateways);
        let model = model.with_budget(Arc::new(budget));
        Ok((model, settings.prompts.texts()))
    }

    // Before the run ------------------------------------------------------------------------------

    /// Decides whether the proof may run, and what it tries.
    async fn prepare(&self, proof: &mut Proof) -> Result<Next> {
        let name: RepoName = proof.repo.parse()?;
        if !self.reviewer.accounts.allows_repo(&name) {
            if proof.is_automatic {
                return Err(unprovable("The account is not allowed."));
            }
            return Ok(Next::Forget);
        }
        let repo = self.repo(proof).await?;
        let has_commenter = !proof.is_automatic && !proof.from_panel;
        if has_commenter && !repo.can_write(&proof.commenter).await? {
            tracing::info!(
                commenter = proof.commenter,
                "only people with write access can ask for a proof"
            );
            return Ok(Next::Forget);
        }
        let change = repo.proposed_change(proof.number).await?;
        proof.title = knightsaber_proof::clean_line(&change.title, 300);
        if proof.is_automatic && !self.may_start_alone(proof, &repo, &change).await? {
            return Ok(Next::Forget);
        }
        if !change.is_open {
            return Ok(Next::Forget);
        }
        self.store.replace_older(proof).await?;
        proof.head_sha = change.head_sha;
        proof.base_sha = change.base_sha;
        proof.workflow_branch = change.default_branch;
        if change.is_fork {
            return Err(unprovable(
                "This pull request comes from a fork. Only branches of this repository can be \
                 tried, because the code of strangers must not run here.",
            ));
        }
        if !self.store.save(proof).await? {
            return Ok(Next::Done);
        }
        // Nobody waits for one that started by itself, and it may still find nothing to try.
        if !proof.is_automatic {
            self.comment(proof, &repo, &running(proof)).await?;
        }

        let commit = repo.default_commit().await?;
        proof.workflow_sha = commit.context("the repository is empty")?;
        let guide = self.guide(proof, &repo).await?;
        proof.runner = self.pick_runner(proof, &repo).await?.to_owned();
        proof.base_sha = repo.merge_base(&proof.base_sha, &proof.head_sha).await?;
        proof.description = change.description.chars().take(20_000).collect();
        let files = repo.changed_files(proof.number).await?;
        let files: Vec<_> = files.into_iter().map(|file| file.diff).collect();
        let (model, prompts) = self.model(proof, CallStep::PlanProof).await?;
        let own = self.own_proofs(proof, &files).await?;
        // Named at once, so that a proof that ends early says that it did not get to them.
        proof.plan = Json(Plan {
            gaps: own
                .iter()
                .map(|own| waits(own, "The proof ended before it."))
                .collect(),
            ..Plan::default()
        });
        let request = Request {
            guide: &guide,
            title: &proof.title,
            description: &proof.description,
            files: &files,
        };
        let mut planned = plan(&model, &prompts, request)
            .await
            .map_err(|error| explained(&prompts, &[CallStep::PlanProof], error))?;
        let has_claim = planned.items.iter().any(|one| one.kind == Kind::Claim);
        add_own(&mut planned, &model, &guide, &files, &own).await;
        let has_own = planned.items.iter().any(|one| one.kind == Kind::Own);
        if !has_claim && has_own {
            planned
                .gaps
                .insert(0, Gap::new("What this pull request says", NO_CLAIM));
        }
        proof.plan = Json(planned);
        proof.app = Some(Json(guide.app));
        if !has_claim && !has_own {
            return Err(unprovable(NO_CLAIM));
        }
        proof.status = ProofStatus::Starting;
        Ok(Next::After(NOW))
    }

    /// Lists what the team wants to be tried with these changes, the longest waiting first.
    async fn own_proofs(&self, proof: &Proof, files: &[FileDiff]) -> Result<Vec<OwnProof>> {
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        let mut own = self.store.own_to_try(proof).await?;
        own.retain(|own| own.is_about(&paths));
        Ok(own.into_iter().map(OwnProof::from).collect())
    }

    /// Reads `PROOF.md` from the default branch, never from the pull request.
    pub(super) async fn guide(&self, proof: &Proof, repo: &RepoClient) -> Result<Guide> {
        let commit = &proof.workflow_sha;
        let workflow = format!("{WORKFLOWS}/{WORKFLOW}");
        let has_workflow = repo
            .branch_file(commit, &workflow, MAX_WORKFLOW_BYTES)
            .await?;
        if has_workflow == BranchFile::Missing {
            return Err(unprovable(format!(
                "The default branch has no {workflow} yet. The README of Knightsaber says how to add it."
            )));
        }
        let file = match repo.branch_file(commit, GUIDE, MAX_GUIDE_BYTES).await? {
            BranchFile::Text(file) => file,
            BranchFile::Unusable => {
                return Err(unprovable(format!("{GUIDE} is too long or is not text.")));
            }
            BranchFile::Missing => {
                return Err(unprovable(format!(
                    "The default branch has no {GUIDE} yet, which says how to start the app."
                )));
            }
        };
        let parsed = Guide::parse(&file);
        parsed.map_err(|error| unprovable(format!("{GUIDE} cannot be used: {error}.")))
    }

    async fn pick_runner(&self, proof: &Proof, repo: &RepoClient) -> Result<&'static str> {
        let choice = self.store.settings().await?.runner;
        let mut workflows = Vec::new();
        let listed = repo.folder(WORKFLOWS).await?.into_iter();
        let is_workflow = |path: &str| path.ends_with(".yml") || path.ends_with(".yaml");
        let listed =
            listed.filter(|file| is_workflow(&file.path) && !file.path.ends_with(WORKFLOW));
        for file in listed.take(MAX_WORKFLOWS) {
            let commit = &proof.workflow_sha;
            let file = repo
                .branch_file(commit, &file.path, MAX_WORKFLOW_BYTES)
                .await?;
            if let BranchFile::Text(text) = file {
                workflows.push(text);
            }
        }
        Ok(pick(choice, &workflows))
    }

    // The run -------------------------------------------------------------------------------------

    async fn start(&self, proof: &mut Proof) -> Result<Next> {
        let workflows = self.workflows(proof).await?;
        let now = OffsetDateTime::now_utc();
        if proof.dispatching {
            let found = workflows.find_run(WORKFLOW, &title(proof)).await?;
            if let Some(run) = found {
                return Ok(accept(proof, run.id));
            }
            if proof.dispatched_at.is_some_and(|at| now - at < LOST_AFTER) {
                return Ok(Next::After(LOOK_AGAIN));
            }
        }
        // Every run gets values of its own, so that no result fits another run.
        proof.run_name = secret()?.chars().take(16).collect();
        proof.nonce = secret()?;
        proof.run_id = None;
        proof.dispatching = true;
        proof.dispatched_at = Some(now);
        let deadline = match proof.deadline {
            Some(deadline) => deadline,
            None => {
                let minutes = self.store.settings().await?.limit_minutes;
                now + time::Duration::minutes(minutes.into())
            }
        };
        proof.deadline = Some(deadline);
        // Written down first, so that a run cannot get lost.
        if !self.store.save(proof).await? {
            return Ok(Next::Done);
        }
        let app = proof
            .app
            .as_ref()
            .context("the proof has no settings for the app")?;
        let order = Order {
            proof: &proof.nonce,
            app,
            items: &proof.plan.items,
        };
        let order = order
            .to_input()
            .map_err(|error| unprovable(error.to_string()))?;
        let minutes = (deadline - now).whole_minutes().max(5);
        let inputs = json!({
            "proof": proof.run_name,
            "runner": proof.runner,
            "minutes": minutes.to_string(),
            "base": proof.base_sha,
            "head": proof.head_sha,
            "order": order,
        });
        let start = WorkflowStart {
            file: WORKFLOW,
            branch: &proof.workflow_branch,
            inputs: &inputs,
        };
        match workflows.start(start).await {
            Ok(Some(run)) => Ok(accept(proof, run)),
            Ok(None) => Ok(Next::After(LOOK_AGAIN)),
            Err(error @ GitHubError::Rejected { .. }) if error.is_refusal() => {
                proof.dispatching = false;
                tracing::warn!(%error, "GitHub did not start the workflow");
                Err(unprovable(format!(
                    "GitHub did not start the workflow. {WORKFLOWS}/{WORKFLOW} on the default \
                     branch may be switched off or from another version of Knightsaber."
                )))
            }
            // It may have started all the same, so the next try looks for it first.
            Err(error) => Err(error.into()),
        }
    }

    async fn follow(&self, proof: &mut Proof) -> Result<Next> {
        let workflows = self.workflows(proof).await?;
        let id = RunId(proof.run_id.context("the proof has no run")?);
        let run = workflows.run(id).await?;
        if !self.is_ours(proof, &run).await? {
            let _ = workflows.cancel(id, false).await;
            return Err(unprovable(
                "The workflow run did not come from the default branch, so its result would prove \
                 nothing.",
            ));
        }
        proof.run_url = run.html_url.starts_with("https://").then_some(run.html_url);
        let now = OffsetDateTime::now_utc();
        if run.status == RunStatus::Completed {
            proof.run_open = false;
            let was_given_up = run.conclusion.as_deref() == Some("cancelled");
            if std::mem::take(&mut proof.falling_back) && was_given_up {
                proof.runner = fallback(&proof.runner).unwrap_or(&proof.runner).to_owned();
                // Waiting for a runner does not count.
                let waited = proof
                    .dispatched_at
                    .map_or(time::Duration::ZERO, |at| now - at);
                proof.deadline = proof.deadline.map(|deadline| deadline + waited);
                proof.status = ProofStatus::Starting;
            } else {
                proof.status = ProofStatus::Judging;
            }
            return Ok(Next::After(NOW));
        }
        if proof.falling_back {
            self.stop_run(proof, &workflows).await?;
            return Ok(Next::After(LOOK_AGAIN));
        }
        let waited = proof
            .dispatched_at
            .map_or(time::Duration::ZERO, |at| now - at);
        if run.status == RunStatus::Waiting {
            if fallback(&proof.runner).is_some() {
                if waited > BLACKSMITH_WAIT {
                    tracing::info!("no Blacksmith runner took the proof, so it moves to GitHub");
                    proof.falling_back = true;
                    self.stop_run(proof, &workflows).await?;
                }
                return Ok(Next::After(LOOK_AGAIN));
            }
            if waited > GITHUB_WAIT {
                self.stop_run(proof, &workflows).await?;
                return Err(unprovable("No runner was free within 15 minutes."));
            }
            // Waiting for a runner does not count. The job's own time limit begins with the job.
            proof.deadline = proof.deadline.map(|deadline| deadline + LOOK_AGAIN);
            return Ok(Next::After(LOOK_AGAIN));
        }
        if proof.deadline.is_some_and(|deadline| now > deadline + LATE) {
            self.stop_run(proof, &workflows).await?;
            return Err(unprovable(
                "It was stopped at its time limit. An admin can change it under Settings > \
                 Proofs and rules.",
            ));
        }
        Ok(Next::After(LOOK_AGAIN))
    }

    async fn stop_run(&self, proof: &mut Proof, workflows: &WorkflowClient) -> Result<()> {
        if let Some(run) = proof.run_id {
            workflows
                .cancel(RunId(run), proof.cancels >= GENTLE_CANCELS)
                .await?;
            proof.cancels += 1;
        }
        Ok(())
    }

    /// Whether a run used the workflow file of the default branch, and not one from a branch or a
    /// tag with a similar name.
    async fn is_ours(&self, proof: &Proof, run: &WorkflowRun) -> Result<bool> {
        let looks_right = run.event == "workflow_dispatch"
            && run.path == format!("{WORKFLOWS}/{WORKFLOW}")
            && run.head_branch.as_deref() == Some(&proof.workflow_branch)
            && run.display_title == title(proof);
        if !looks_right || run.head_sha == proof.workflow_sha {
            return Ok(looks_right);
        }
        // The default branch can have moved on between the look at it and the start.
        let repo = self.repo(proof).await?;
        let shared = repo
            .merge_base(&run.head_sha, &proof.workflow_branch)
            .await?;
        Ok(shared == run.head_sha)
    }

    // After the run -------------------------------------------------------------------------------

    async fn judge(&self, proof: &mut Proof) -> Result<Next> {
        let items = proof.plan.items.clone();
        let evidence = Arc::new(self.evidence(proof, &items).await?);
        let judged = judge(&items, &evidence);
        let (model, prompts) = self.model(proof, CallStep::DoubtProof).await?;
        let intent = format!("{}\n\n{}", proof.title, proof.description);
        let mut checked = Vec::new();
        for one in judged {
            let before = one.clone();
            checked.push(
                match doubt(&model, &prompts, one, &evidence, &intent).await {
                    Ok(judged) => judged,
                    Err(LlmError::ReviewLimit { .. }) => without_doubt(before),
                    Err(error) => {
                        let error = ReviewError::Model(error).into();
                        // The archive on GitHub does not wait for long.
                        let wait = retry_wait(&error, proof.attempts + 1);
                        if wait.is_some_and(|wait| wait < LONGEST_PAUSE) {
                            return Err(error);
                        }
                        without_doubt(before)
                    }
                },
            );
        }
        let next = if proof.round == 1 {
            self.plan_second_round(proof, &evidence, &checked).await?
        } else {
            None
        };
        let result = merge(proof, &evidence, checked);
        let mut files = evidence.files.clone();
        files.extend(self.previews(proof, &result, &evidence).await?);
        self.store.save_files(proof, &files).await?;
        proof.result = Some(Json(result));
        proof.status = ProofStatus::Posting;
        if let Some(items) = next {
            proof.plan.items = items;
            proof.round = 2;
            proof.status = ProofStatus::Starting;
        }
        Ok(Next::After(NOW))
    }

    async fn evidence(&self, proof: &Proof, items: &[Item]) -> Result<Evidence> {
        let workflows = self.workflows(proof).await?;
        let run = proof.run_id.context("the proof has no run")?;
        let _turn = self.unpacking.acquire().await?;
        let archive = workflows
            .artifact(RunId(run), ARTIFACT, MAX_ARCHIVE_BYTES)
            .await?;
        let archive = archive.ok_or_else(|| {
            unprovable("The workflow run ended without a result. Its log on GitHub says why.")
        })?;
        if archive.is_empty() {
            return Err(unprovable(
                "The result of the workflow run is over the size limit.",
            ));
        }
        let (items, proof) = (items.to_vec(), proof.clone());
        let read = tokio::task::spawn_blocking(move || {
            let expected = Expected {
                proof: &proof.nonce,
                run,
                base: &proof.base_sha,
                head: &proof.head_sha,
                items: &items,
            };
            Evidence::read(archive, expected)
        });
        read.await
            .map_err(|error| without_message(&error))?
            .map_err(|refused| {
                tracing::warn!(%refused, "the result of a proof was refused");
                unprovable(format!(
                    "The result of the workflow run was not accepted: {refused}."
                ))
            })
    }

    /// Asks for new steps for tests that got stuck. What they check stays as it was.
    async fn plan_second_round(
        &self,
        proof: &Proof,
        evidence: &Evidence,
        checked: &[Judged],
    ) -> Result<Option<Vec<Item>>> {
        let left = proof
            .deadline
            .map(|deadline| deadline - OffsetDateTime::now_utc());
        if left.is_none_or(|left| left < SECOND_RUN_NEEDS) {
            return Ok(None);
        }
        let settings = self.reviewer.settings.load_for(proof.repo_id).await?;
        if !settings.is_on(CallStep::RepairProof) {
            return Ok(None);
        }
        let (model, prompts) = self.model(proof, CallStep::RepairProof).await?;
        let mut items = Vec::new();
        for stuck in checked.iter().filter(|one| one.can_be_repaired) {
            match repair(&model, &prompts, stuck, evidence).await {
                Ok(item) => items.extend(item),
                // The first round has a result already, which is worth more than another try.
                Err(error) => {
                    tracing::warn!(%error, "could not repair the steps of a test");
                    break;
                }
            }
        }
        Ok((!items.is_empty()).then_some(items))
    }

    async fn previews(
        &self,
        proof: &Proof,
        result: &ProofResult,
        evidence: &Evidence,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let Some(lead) = lead(result) else {
            return Ok(Vec::new());
        };
        let id = &lead.item.id;
        let target = |side| evidence.shown(id, side).and_then(|attempt| attempt.target);
        let target = target(Side::New).or(target(Side::Old));
        let opening = lead.item.steps.first().map(ToString::to_string);
        let mut previews = Vec::new();
        for (side, name, caption, times) in [
            (Side::Old, "before.gif", &lead.before, lead.old_times),
            (Side::New, "after.gif", &lead.after, lead.new_times),
        ] {
            let mut files = Vec::new();
            for moment in [Moment::Start, Moment::End] {
                let name = file_name(id, side, Some(moment));
                // The pictures of the first round are in the database only.
                let file = match evidence.files.get(&name) {
                    Some(file) => Some(file.clone()),
                    None => self
                        .store
                        .file(proof.id, &name, 0..i32::MAX)
                        .await?
                        .map(|file| file.1),
                };
                files.extend(file);
            }
            let (Ok([start, end]), Some(times)) = (<[Vec<u8>; 2]>::try_from(files), times) else {
                continue;
            };
            let tone = match (side, lead.verdict) {
                (Side::Old, _) | (_, Verdict::NotChecked) => Tone::Before,
                (_, Verdict::Failed | Verdict::Regression) => Tone::Bad,
                _ => Tone::Good,
            };
            let (opening, caption) = (opening.clone().unwrap_or_default(), caption.clone());
            let drawn = tokio::task::spawn_blocking(move || {
                preview(&Clip {
                    start: &start,
                    end: &end,
                    start_caption: &opening,
                    end_caption: &caption,
                    target,
                    times,
                    tone,
                })
            });
            previews.extend(
                drawn
                    .await
                    .map_err(|error| without_message(&error))?
                    .map(|gif| (name.to_owned(), gif)),
            );
        }
        Ok(previews)
    }

    // The report ----------------------------------------------------------------------------------

    async fn post(&self, proof: &mut Proof) -> Result<Next> {
        if let Some(Json(result)) = &proof.result {
            self.store
                .keep_own_results(proof, &result.items, &result.gaps)
                .await?;
        }
        let repo = self.repo(proof).await?;
        let change = repo.proposed_change(proof.number).await?;
        if change.is_open && change.head_sha != proof.head_sha && !change.is_fork {
            // The event about the push did not arrive. What was seen is about an old commit.
            self.store
                .pushed(proof.repo_id, proof.number, &change.head_sha)
                .await?;
            return Ok(Next::Done);
        }
        // Only an addition, so a proof does not fail with it.
        match repo.ci_state(&proof.head_sha).await {
            Ok(state) => proof.ci = Some(Json(state)),
            Err(error) => tracing::warn!(%error, "could not read the checks of the repository"),
        }
        let Some(Json(result)) = &proof.result else {
            return Ok(Next::Done);
        };
        let files = self.store.file_names(proof.id).await?;
        let has_previews = self.store.settings().await?.public_previews;
        let report = Report {
            proof,
            result,
            lead: lead(result),
            files: &files,
            has_previews,
        };
        let text = write(&report, &self.reviewer.github.look());
        proof.was_posted = self.comment(proof, &repo, &text).await?;
        Ok(Next::Done)
    }

    /// Writes the one comment about proofs. Returns false in silent mode, which posts nothing.
    async fn comment(&self, proof: &Proof, repo: &RepoClient, text: &str) -> Result<bool> {
        if self.reviewer.settings.load().await?.mode == Mode::Silent {
            return Ok(false);
        }
        let known = match self.store.comment(proof).await? {
            Some(id) => Some(knightsaber_github::CommentId(id)),
            None => repo.marked_comment(proof.number, MARKER).await?,
        };
        if let Some(id) = known
            && repo.edit_comment(id, text).await?
        {
            self.store.save_comment(proof, id.0).await?;
            return Ok(true);
        }
        let id = repo.post_comment(proof.number, text).await?;
        self.store.save_comment(proof, id.0).await?;
        Ok(true)
    }

    // Tidying up ----------------------------------------------------------------------------------

    /// Stops workflow runs whose proof has ended or was replaced.
    pub async fn stop_leftovers(&self) -> sqlx::Result<()> {
        for mut proof in self.store.leftover_runs().await? {
            if let Err(error) = self.stop_leftover(&mut proof).await {
                let error = format!("{error:#}");
                tracing::warn!(error, proof = proof.id, "could not stop a workflow run");
                proof.cancels += 1;
            }
            let since = proof.dispatched_at.unwrap_or(proof.created_at);
            let is_old = OffsetDateTime::now_utc() - since > LONGEST_RUN;
            if is_old {
                (proof.run_open, proof.dispatching) = (false, false);
            }
            self.store.save_leftover(&proof).await?;
        }
        Ok(())
    }

    async fn stop_leftover(&self, proof: &mut Proof) -> Result<()> {
        let workflows = self.workflows(proof).await?;
        if proof.dispatching {
            let found = workflows.find_run(WORKFLOW, &title(proof)).await?;
            let now = OffsetDateTime::now_utc();
            let is_lost = proof.dispatched_at.is_none_or(|at| now - at > LOST_AFTER);
            match found {
                Some(run) => {
                    accept(proof, run.id);
                }
                None if is_lost => proof.dispatching = false,
                None => return Ok(()),
            }
        }
        let Some(id) = proof.run_id.filter(|_| proof.run_open) else {
            return Ok(());
        };
        if workflows.run(RunId(id)).await?.status == RunStatus::Completed {
            proof.run_open = false;
            return Ok(());
        }
        self.stop_run(proof, &workflows).await
    }
}

/// Adds a plan for as many own proofs as fit, and names the others. The rest of the proof goes on
/// without them, whatever happens.
async fn add_own(
    planned: &mut Plan,
    model: &ModelClient,
    guide: &Guide,
    files: &[FileDiff],
    own: &[OwnProof],
) {
    let (now, later) = own.split_at(own.len().min(MAX_OWN));
    if !now.is_empty() {
        match plan_own(model, guide, files, now).await {
            Ok(plan) => planned.add_own(plan, &guide.app),
            Err(error) => {
                tracing::warn!(%error, "could not plan the own proofs");
                let reason = explain(&ReviewError::Model(error).into());
                planned
                    .gaps
                    .extend(now.iter().map(|own| waits(own, &reason)));
            }
        }
    }
    let reason = format!("At most {MAX_OWN} run together. It is one of the next.");
    planned
        .gaps
        .extend(later.iter().map(|own| waits(own, &reason)));
}

fn waits(own: &OwnProof, reason: &str) -> Gap {
    Gap {
        waits: true,
        ..own.gap(reason)
    }
}

fn accept(proof: &mut Proof, run: RunId) -> Next {
    proof.run_id = Some(run.0);
    proof.dispatching = false;
    proof.run_open = true;
    proof.cancels = 0;
    proof.status = ProofStatus::Running;
    Next::After(LOOK_AGAIN)
}

/// Has to match `run-name` in the workflow file.
fn title(proof: &Proof) -> String {
    format!("Proof {}", proof.run_name)
}

/// Puts the results of both rounds together.
fn merge(proof: &Proof, evidence: &Evidence, checked: Vec<Judged>) -> ProofResult {
    let report = &evidence.report;
    let mut result = ProofResult {
        items: checked,
        gaps: proof.plan.gaps.clone(),
        old: report.old.clone(),
        new: report.new.clone(),
        out_of_time: report.out_of_time,
        is_weak: proof.app.as_ref().is_some_and(|app| app.needs_docker),
        problem: None,
    };
    if let Some(Json(first)) = &proof.result {
        let second = std::mem::replace(&mut result.items, first.items.clone());
        for one in second {
            match result
                .items
                .iter_mut()
                .find(|known| known.item.id == one.item.id)
            {
                Some(known) => *known = one,
                None => result.items.push(one),
            }
        }
        result.out_of_time |= first.out_of_time;
    }
    result
}

/// Without a second look nothing counts as proven.
fn without_doubt(judged: Judged) -> Judged {
    match judged.verdict {
        Verdict::Proven => Judged {
            verdict: Verdict::NotChecked,
            reason: "It held, but there was no second look at it, for example because of the \
                     spending limit."
                .into(),
            ..judged
        },
        _ => judged,
    }
}

/// The item that the pictures show: the worst one, or else the most important claim.
pub(super) fn lead(result: &ProofResult) -> Option<&Judged> {
    let shown = || result.items.iter().filter(|one| one.new_times.is_some());
    let with = |verdict| shown().find(|one| one.verdict == verdict);
    with(Verdict::Regression)
        .or_else(|| with(Verdict::Failed))
        .or_else(|| with(Verdict::Proven))
        .or_else(|| shown().find(|one| one.item.kind != Kind::Flow))
}

/// Shown to the reader, so it leaves out what only the log should have.
fn explain(error: &anyhow::Error) -> String {
    if let Some(edited) = error.downcast_ref::<EditedPrompts>() {
        return format!("The model did not give a usable answer. {edited}.");
    }
    match error.downcast_ref::<ReviewError>() {
        Some(ReviewError::Model(LlmError::ReviewLimit { limit_usd })) => {
            format!("The spending limit of ${limit_usd:.2} for one proof was reached.")
        }
        Some(ReviewError::Model(LlmError::ProviderLimit { gateway, .. })) => {
            format!("The spending limit for {gateway} was reached.")
        }
        Some(_) => "The model did not give a usable answer.".into(),
        None if error.is::<MissingModel>() => error.to_string(),
        None => "Something went wrong on the server. Its log says more.".into(),
    }
}

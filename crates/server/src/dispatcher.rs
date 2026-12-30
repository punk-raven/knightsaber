use std::sync::Arc;
use std::time::Duration;

use knightsaber_github::GitHubApp;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::answers::{Answerer, Answers, CommentLearner};
use crate::catch_up::{CatchUp, SearchLimits};
use crate::knowledge::Reader;
use crate::missing::MissingRepos;
use crate::panics::without_message;
use crate::proofs::{ProofStore, Prover};
use crate::providers::Refresher;
use crate::requests::Requests;
use crate::reviewer::{LEASE, Reviewer};
use crate::spending::LeftBy;

/// Finds reviews queued by other processes, due retries and dead workers.
const SWEEP_EVERY: Duration = Duration::from_secs(5);
/// New merges and changed settings wake their loop at once. This finds retries, merges that another
/// process has noted and a provider that works again.
const MERGE_SWEEP_EVERY: Duration = Duration::from_secs(30);
const FORGET_EVERY: Duration = Duration::from_secs(60 * 60);
/// Costs one request per repository, so it stays far below the hourly quota.
const CATCH_UP_EVERY: Duration = Duration::from_secs(60 * 60);
/// A new App is usually installed within minutes, and the event about it can get lost. As long as
/// it is nowhere, a look costs a single request.
const LOOK_FOR_INSTALL_EVERY: Duration = Duration::from_secs(60);
/// How many steps of proofs are worked on at once. Most of the time a proof only waits for GitHub.
const PARALLEL_PROOFS: usize = 4;
const PROOF_SWEEP_EVERY: Duration = Duration::from_secs(2);
/// How many replies are answered at once, each in another pull request.
const PARALLEL_ANSWERS: usize = 3;
const ANSWER_SWEEP_EVERY: Duration = Duration::from_secs(2);
/// A new merge wakes the learner at once. This finds retries, the first of which waits as long.
const COMMENT_SWEEP_EVERY: Duration = Duration::from_secs(30);
/// Together these stay below the 10 seconds that Docker waits before it kills a container.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(6);
const RELEASE_GRACE: Duration = Duration::from_secs(2);
/// Longer than one round takes when every database call in it times out.
const STALLED_AFTER: Duration = Duration::from_secs(60);

/// Runs queued reviews side by side, up to a fixed limit.
pub struct Dispatcher {
    reviewer: Arc<Reviewer>,
    reader: Arc<Reader>,
    requests: Requests,
    prover: Arc<Prover>,
    answerer: Arc<Answerer>,
    learner: Arc<CommentLearner>,
    search: SearchLimits,
    limit: usize,
    last_round: watch::Sender<Instant>,
    refresher: Refresher,
}

/// Tells whether the dispatcher still takes reviews from the queue.
#[derive(Clone)]
pub(crate) struct Pulse(watch::Receiver<Instant>);

impl Pulse {
    pub fn is_beating(&self) -> bool {
        let is_running = self.0.has_changed().is_ok();
        is_running && self.0.borrow().elapsed() < STALLED_AFTER
    }
}

impl Dispatcher {
    pub(crate) fn new(
        reviewer: Arc<Reviewer>,
        requests: Requests,
        proofs: ProofStore,
        answers: Answers,
        search: SearchLimits,
        limit: usize,
        refresher: Refresher,
    ) -> Self {
        Self {
            answerer: Arc::new(Answerer::new(answers, Arc::clone(&reviewer))),
            learner: Arc::new(CommentLearner::new(Arc::clone(&reviewer))),
            prover: Arc::new(Prover::new(proofs, Arc::clone(&reviewer))),
            reader: Arc::new(Reader {
                store: reviewer.knowledge.clone(),
                reviewer: Arc::clone(&reviewer),
            }),
            reviewer,
            requests,
            search,
            limit,
            last_round: watch::Sender::new(Instant::now()),
            refresher,
        }
    }

    pub(crate) fn pulse(&self) -> Pulse {
        Pulse(self.last_round.subscribe())
    }

    /// Runs until cancelled. Reviews that outlive the grace period go back to the queue.
    pub async fn run(self, stop: CancellationToken) {
        tokio::join!(
            self.review_queued(&stop),
            self.read_rules(&stop),
            self.prove(&stop),
            stop.run_until_cancelled(self.queue_automatic_proofs()),
            self.answer_replies(&stop),
            stop.run_until_cancelled(self.stop_leftover_runs()),
            stop.run_until_cancelled(self.settle_ended()),
            stop.run_until_cancelled(self.forget_idle()),
            stop.run_until_cancelled(self.catch_up()),
            stop.run_until_cancelled(self.answer_requests()),
            stop.run_until_cancelled(self.remember_merges()),
            stop.run_until_cancelled(self.learn_from_comments()),
            stop.run_until_cancelled(self.refresher.run()),
            stop.run_until_cancelled(self.reviewer.github.follow()),
        );
    }

    /// Whether there is an App to work with, and settings that say how.
    async fn can_work(&self) -> bool {
        if !self.reviewer.github.is_ready() {
            return false;
        }
        let is_allowed = self.reviewer.settings.allow_work().await;
        is_allowed.unwrap_or_else(|error| {
            tracing::error!(%error, "could not look whether the settings can be read");
            false
        })
    }

    async fn review_queued(&self, stop: &CancellationToken) {
        let mut running = JoinSet::new();
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        while !stop.is_cancelled() {
            self.last_round.send_replace(Instant::now());
            self.fill(&mut running).await;
            tokio::select! {
                () = stop.cancelled() => {}
                Some(finished) = running.join_next() => log_panic(finished, "a review"),
                () = self.reviewer.queue.wait_for_push() => {}
                _ = sweep.tick() => self.recover().await,
            }
        }
        if !drain(&mut running, SHUTDOWN_GRACE).await {
            self.reviewer.interrupt.cancel();
            if !drain(&mut running, RELEASE_GRACE).await {
                tracing::warn!("stopped before every review finished");
            }
        }
    }

    /// Reads the rules of one repository at a time, beside the reviews.
    async fn read_rules(&self, stop: &CancellationToken) {
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        while !stop.is_cancelled() {
            let reader = Arc::clone(&self.reader);
            let interrupt = stop.clone();
            let is_ready = self.can_work().await;
            // In a task of its own, so that a crash ends only this reading.
            let work = tokio::spawn(async move {
                Ok::<_, anyhow::Error>(is_ready && reader.work_on_next(&interrupt).await?)
            });
            match work.await {
                Ok(Ok(true)) => continue,
                Ok(Ok(false)) => {}
                Ok(Err(error)) => {
                    let error = format!("{error:#}");
                    tracing::error!(error, "could not work on the queued readings");
                }
                Err(error) => log_panic(Err(error), "a reading"),
            }
            tokio::select! {
                () = stop.cancelled() => {}
                () = self.reader.store.wait_for_request() => {}
                _ = sweep.tick() => match self.reader.store.recover_abandoned().await {
                    Ok(0) => {}
                    Ok(count) => tracing::warn!(count, "recovered abandoned readings"),
                    Err(error) => tracing::error!(%error, "could not recover abandoned readings"),
                }
            }
        }
    }

    /// Works on proofs beside the reviews. Every step can be repeated, so nothing is waited for when
    /// the server stops.
    async fn prove(&self, stop: &CancellationToken) {
        let mut running = JoinSet::new();
        let mut sweep = tokio::time::interval(PROOF_SWEEP_EVERY);
        while !stop.is_cancelled() {
            while running.len() < PARALLEL_PROOFS && self.can_work().await {
                match self.prover.store.claim(LEASE).await {
                    Ok(Some(proof)) => {
                        let (prover, stop) = (Arc::clone(&self.prover), stop.clone());
                        let spending = self.reviewer.spending.clone();
                        running.spawn(async move {
                            let left_by = LeftBy {
                                proof: Some(proof.id),
                                ..LeftBy::default()
                            };
                            spending.take_over(left_by).await;
                            prover.work(proof, &stop).await;
                        });
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::error!(%error, "could not look for proofs");
                        break;
                    }
                }
            }
            tokio::select! {
                () = stop.cancelled() => {}
                Some(finished) = running.join_next() => log_panic(finished, "a proof"),
                () = self.prover.store.wait_for_one() => {}
                _ = sweep.tick() => {}
            }
        }
    }

    async fn queue_automatic_proofs(&self) {
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        loop {
            sweep.tick().await;
            if !self.reviewer.github.is_ready() {
                continue;
            }
            if let Err(error) = self.prover.store.queue_automatic().await {
                let error = format!("{error:#}");
                tracing::error!(error, "could not look for proofs that start by themselves");
            }
        }
    }

    /// Answers replies to findings beside the reviews. Every step can be repeated.
    async fn answer_replies(&self, stop: &CancellationToken) {
        let mut running = JoinSet::new();
        let mut sweep = tokio::time::interval(ANSWER_SWEEP_EVERY);
        while !stop.is_cancelled() {
            while running.len() < PARALLEL_ANSWERS && self.can_work().await {
                match self.answerer.store.claim(LEASE).await {
                    Ok(Some(job)) => {
                        let (answerer, stop) = (Arc::clone(&self.answerer), stop.clone());
                        let spending = self.reviewer.spending.clone();
                        running.spawn(async move {
                            let left_by = LeftBy {
                                answer: Some(job.id),
                                ..LeftBy::default()
                            };
                            spending.take_over(left_by).await;
                            answerer.work(job, &stop).await;
                        });
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::error!(%error, "could not look for replies");
                        break;
                    }
                }
            }
            tokio::select! {
                () = stop.cancelled() => {}
                Some(finished) = running.join_next() => log_panic(finished, "an answer"),
                () = self.answerer.store.wait_for_one() => {}
                _ = sweep.tick() => {}
            }
        }
    }

    async fn stop_leftover_runs(&self) {
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        loop {
            sweep.tick().await;
            if !self.reviewer.github.is_ready() {
                continue;
            }
            if let Err(error) = self.prover.stop_leftovers().await {
                tracing::error!(%error, "could not look for leftover workflow runs");
            }
        }
    }

    async fn fill(&self, running: &mut JoinSet<()>) {
        while running.len() < self.limit && self.can_work().await {
            match self.reviewer.queue.claim(LEASE).await {
                Ok(Some(job)) => {
                    let reviewer = Arc::clone(&self.reviewer);
                    running.spawn(async move {
                        let left_by = LeftBy {
                            review: Some(job.id),
                            ..LeftBy::default()
                        };
                        reviewer.spending.take_over(left_by).await;
                        reviewer.work(&job).await;
                    });
                }
                Ok(None) => return,
                Err(error) => {
                    tracing::error!(%error, "could not read the review queue");
                    return;
                }
            }
        }
    }

    async fn recover(&self) {
        match self.reviewer.queue.recover_abandoned().await {
            Ok(0) => {}
            Ok(count) => tracing::warn!(count, "recovered abandoned reviews"),
            Err(error) => tracing::error!(%error, "could not recover abandoned reviews"),
        }
        match self.reviewer.spending.count_lost_calls().await {
            Ok(0) => {}
            Ok(count) => tracing::warn!(count, "counted unfinished model calls"),
            Err(error) => tracing::error!(%error, "could not count unfinished model calls"),
        }
    }

    async fn answer_requests(&self) {
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                () = self.requests.wait_for_one() => {}
                _ = sweep.tick() => {}
            }
            let Reviewer { github, queue, .. } = &*self.reviewer;
            let Ok(client) = github.client() else {
                continue;
            };
            if !github.is_ready() {
                continue;
            }
            if let Err(error) = self.requests.answer(&client, queue).await {
                tracing::error!(%error, "could not look for requests for a review");
            }
        }
    }

    async fn remember_merges(&self) {
        let mut sweep = tokio::time::interval(MERGE_SWEEP_EVERY);
        let Reviewer {
            github, memories, ..
        } = &*self.reviewer;
        loop {
            tokio::select! {
                () = memories.wait_for_merge() => {}
                _ = sweep.tick() => {}
            }
            let Ok(client) = github.client() else {
                continue;
            };
            if !github.is_ready() {
                continue;
            }
            if let Err(error) = memories.take_merges(&client).await {
                tracing::error!(%error, "could not look for merged changes");
            }
            if let Err(error) = self.reviewer.update_vectors().await {
                let error = format!("{error:#}");
                tracing::warn!(error, "could not prepare the search by meaning");
            }
        }
    }

    async fn learn_from_comments(&self) {
        let mut sweep = tokio::time::interval(COMMENT_SWEEP_EVERY);
        // In a task of its own, so that a crash ends nothing else. It stops together with this.
        let mut work = JoinSet::new();
        loop {
            tokio::select! {
                () = self.answerer.store.wait_for_merge() => {}
                _ = sweep.tick() => {}
            }
            if !self.can_work().await {
                continue;
            }
            let learner = Arc::clone(&self.learner);
            work.spawn(async move { learner.work_on_due().await });
            while let Some(finished) = work.join_next().await {
                log_panic(finished, "learning from comments");
            }
        }
    }

    async fn settle_ended(&self) {
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        loop {
            sweep.tick().await;
            if !self.reviewer.github.is_ready() {
                continue;
            }
            match self.reviewer.queue.unsettled().await {
                Ok(reviews) => {
                    for review in reviews {
                        self.reviewer.settle(&review).await;
                    }
                }
                Err(error) => tracing::error!(%error, "could not look for unsettled reviews"),
            }
        }
    }

    async fn catch_up(&self) {
        let missing = MissingRepos::new(self.reviewer.pool.clone());
        let link = &self.reviewer.github;
        let mut checked: Option<Arc<GitHubApp>> = None;
        loop {
            // Without an App there is nothing to do until one is connected.
            let app = link.app();
            if let Some(app) = &app {
                let catch_up = CatchUp {
                    github: &app.client,
                    waits_for_install: app.waits_for_install,
                    queue: &self.reviewer.queue,
                    settings: &self.reviewer.settings,
                    missing: &missing,
                    accounts: &self.reviewer.accounts,
                    requests: &self.requests,
                    proofs: &self.prover.store,
                    answers: &self.answerer.store,
                    memories: &self.reviewer.memories,
                    knowledge: &self.reviewer.knowledge,
                    limits: self.search,
                };
                let is_known = checked
                    .as_ref()
                    .is_some_and(|checked| Arc::ptr_eq(checked, &app.client));
                if !is_known {
                    catch_up.check_events().await;
                    checked = Some(Arc::clone(&app.client));
                }
                let has_found = catch_up.run().await;
                if has_found
                    && app.waits_for_install
                    && let Err(error) = link.found_install(app).await
                {
                    let error = format!("{error:#}");
                    tracing::error!(error, "could not note that the App is installed");
                }
            }
            let is_waiting = app.is_some_and(|app| app.waits_for_install) && !link.is_ready();
            let pause = if is_waiting {
                LOOK_FOR_INSTALL_EVERY
            } else {
                CATCH_UP_EVERY
            };
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = link.wait_for_change() => {}
            }
        }
    }

    async fn forget_idle(&self) {
        let mut sweep = tokio::time::interval(FORGET_EVERY);
        loop {
            sweep.tick().await;
            let days = self.search.retention_days;
            let Reviewer {
                queue,
                knowledge,
                memories,
                ..
            } = &*self.reviewer;
            log_deleted(
                "reviews of idle pull requests",
                queue.forget_idle(days).await,
            );
            log_deleted("old readings", knowledge.forget_old(days).await);
            log_deleted("old merged changes", memories.forget_old().await);
            log_deleted("old proofs", self.prover.store.forget_old().await);
            if let Err(error) = self.requests.forget_old().await {
                tracing::error!(%error, "could not delete old requests for a review");
            }
        }
    }
}

fn log_deleted(what: &str, deleted: sqlx::Result<u64>) {
    match deleted {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "deleted {what}"),
        Err(error) => tracing::error!(%error, "could not delete {what}"),
    }
}

/// Returns false when work is left after `limit`.
async fn drain(running: &mut JoinSet<()>, limit: Duration) -> bool {
    let finish = async {
        while let Some(finished) = running.join_next().await {
            log_panic(finished, "a review");
        }
    };
    tokio::time::timeout(limit, finish).await.is_ok()
}

fn log_panic(finished: Result<(), tokio::task::JoinError>, work: &str) {
    if let Err(error) = finished {
        tracing::error!(error = %without_message(&error), "{work} stopped");
    }
}

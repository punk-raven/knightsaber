//! Proofs that start by themselves, once a pull request was reviewed and left alone for a while.
//! Plain code decides about each of them, because they run code and cost money.

use std::time::Duration;

use knightsaber_core::diff::{DiffLine, FileDiff, LineKind, PatchKind};
use knightsaber_core::filter::ReviewFilter;
use knightsaber_core::secret::Syntax;
use knightsaber_engine::is_test;
use knightsaber_github::{PullRequestInfo, RepoClient};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::store::{Proof, ProofStore};
use super::worker::{Prover, unprovable};
use crate::locks::begin_locked;
use crate::repos::ChosenRepos;
use crate::vault::random_secret;

/// How long nobody may have pushed.
const QUIET: Duration = Duration::from_secs(5 * 60);
const MOST_PER_PULL_REQUEST: i64 = 3;
/// A review that ended earlier starts nothing, for example after the server was off for long.
const LONGEST_AGO: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Held while the proofs of a day are counted.
const COUNT_LOCK: i64 = 0x7072_6f6f_665f_6e6f;

/// Which proofs start by themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AutomaticProofs {
    pub is_on: bool,
    pub repos: ChosenRepos,
    pub a_day: u32,
    /// Only reviews that ended after this second count, so that nothing older starts at once when
    /// it is switched on or gets other repositories.
    pub since: i64,
}

impl Default for AutomaticProofs {
    fn default() -> Self {
        Self {
            is_on: false,
            repos: ChosenRepos::default(),
            a_day: 10,
            since: 0,
        }
    }
}

impl AutomaticProofs {
    pub const HIGHEST_A_DAY: u32 = 100;

    pub fn switch(&mut self, is_on: bool) {
        if is_on && !self.is_on {
            self.begin_anew();
        }
        self.is_on = is_on;
    }

    pub fn choose(&mut self, repos: ChosenRepos) {
        if repos != self.repos {
            self.repos = repos;
            self.begin_anew();
        }
    }

    fn begin_anew(&mut self) {
        self.since = OffsetDateTime::now_utc().unix_timestamp();
    }

    fn is_for(&self, repo_id: i64) -> bool {
        self.is_on && self.repos.includes(repo_id)
    }
}

/// Whether a proof may use one of the few places.
enum Turn {
    Yes,
    /// Another proof of the same commit is there or on its way.
    Taken,
    PullRequestLimit,
    DayLimit,
}

impl ProofStore {
    /// Queues a proof for each pull request that was reviewed and has been quiet since. Everything
    /// it goes by is stored, so a restart changes nothing.
    pub async fn queue_automatic(&self) -> anyhow::Result<()> {
        let settings = self.settings().await?.automatic;
        while settings.is_on && self.queue_next(&settings).await? {}
        Ok(())
    }

    /// Also deletes why there was no proof of an earlier commit.
    async fn queue_next(&self, settings: &AutomaticProofs) -> anyhow::Result<bool> {
        let queued = sqlx::query(
            "WITH added AS (
                 INSERT INTO proofs (installation_id, repo_id, repo, number, commenter, title,
                                     head_sha, is_automatic, preview_token)
                 SELECT installation_id, repo_id, repo, number, '', COALESCE(title, ''),
                        head_sha, true, $5
                 FROM reviews AS r
                 WHERE status IN ('posted', 'saved', 'skipped')
                   AND finished_at > greatest(to_timestamp($1), now() - make_interval(secs => $2))
                   AND greatest(created_at, available_at) < now() - make_interval(secs => $3)
                   AND is_for($4, repo_id)
                   AND NOT EXISTS (
                       SELECT FROM reviews AS newer
                       WHERE newer.repo_id = r.repo_id AND newer.number = r.number
                         AND (newer.finished_at IS NULL OR newer.status <> 'superseded'
                              AND greatest(newer.created_at, newer.available_at)
                                > greatest(r.created_at, r.available_at)))
                   AND NOT EXISTS (
                       SELECT FROM proofs AS p
                       WHERE p.repo_id = r.repo_id AND p.number = r.number
                         AND (p.head_sha = r.head_sha OR p.status NOT IN ('done', 'replaced')))
                 ORDER BY finished_at LIMIT 1
                 ON CONFLICT DO NOTHING
                 RETURNING repo_id, number
             ), outdated AS (
                 DELETE FROM proofs USING added
                 WHERE proofs.repo_id = added.repo_id AND proofs.number = added.number
                   AND is_automatic AND counts_on IS NULL AND status = 'done'
             )
             SELECT FROM added",
        )
        .bind(settings.since as f64)
        .bind(LONGEST_AGO.as_secs_f64())
        .bind(QUIET.as_secs_f64())
        .bind(Json(&settings.repos))
        .bind(random_secret()?)
        .execute(self.pool())
        .await?;
        Ok(queued.rows_affected() > 0)
    }

    /// Looks once more at a proof that could not start, because the pull request has changed in
    /// another way than by a push.
    pub async fn look_again(&self, repo_id: i64, number: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE proofs SET status = 'queued', result = NULL, finished_at = NULL, attempts = 0,
                               claim = claim + 1, available_at = now()
             WHERE repo_id = $1 AND number = $2
               AND is_automatic AND counts_on IS NULL AND status = 'done'",
        )
        .bind(repo_id)
        .bind(number)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Counts a proof for today, unless a limit is reached.
    async fn take_turn(&self, proof: &Proof, a_day: u32) -> sqlx::Result<Turn> {
        let mut transaction = begin_locked(self.pool(), COUNT_LOCK).await?;
        let (is_taken, of_pull_request, today): (bool, i64, i64) = sqlx::query_as(
            "SELECT
                 EXISTS (SELECT FROM proofs WHERE repo_id = $1 AND number = $2 AND id <> $3
                         AND (head_sha = $4 OR status NOT IN ('done', 'replaced'))),
                 (SELECT count(*) FROM proofs
                  WHERE repo_id = $1 AND number = $2 AND counts_on IS NOT NULL),
                 (SELECT count(*) FROM proofs WHERE counts_on = utc_today())",
        )
        .bind(proof.repo_id)
        .bind(proof.number)
        .bind(proof.id)
        .bind(&proof.head_sha)
        .fetch_one(&mut *transaction)
        .await?;
        if is_taken {
            return Ok(Turn::Taken);
        }
        if of_pull_request >= MOST_PER_PULL_REQUEST {
            return Ok(Turn::PullRequestLimit);
        }
        if today >= i64::from(a_day) {
            return Ok(Turn::DayLimit);
        }
        sqlx::query("UPDATE proofs SET counts_on = utc_today() WHERE id = $1 AND claim = $2")
            .bind(proof.id)
            .bind(proof.claim)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Turn::Yes)
    }
}

impl Prover {
    /// Decides about a proof that nobody asked for. An error says why there is none, and `false`
    /// means that there is nothing to say either.
    pub(super) async fn may_start_alone(
        &self,
        proof: &mut Proof,
        repo: &RepoClient,
        change: &PullRequestInfo,
    ) -> anyhow::Result<bool> {
        let settings = self.store.settings().await?.automatic;
        if !settings.is_for(proof.repo_id) {
            return Ok(false);
        }
        if !change.is_open {
            return Err(unprovable("The pull request is closed."));
        }
        if change.is_draft {
            return Err(unprovable("The pull request is a draft."));
        }
        if change.head_sha != proof.head_sha {
            return Err(unprovable("There is a newer commit."));
        }
        if change.is_fork {
            return Err(unprovable("The pull request comes from a fork."));
        }
        let can_write = match &change.author {
            Some(author) if author.is_bot => {
                return Err(unprovable("A bot opened the pull request."));
            }
            Some(author) => repo.can_write(&author.login).await?,
            None => false,
        };
        if !can_write {
            return Err(unprovable("The author has no write access."));
        }
        let files = repo.changed_files(proof.number).await?;
        let filter = ReviewFilter::new(&[])?;
        if !files.iter().any(|file| can_run(&file.diff, &filter)) {
            return Err(unprovable("No code that runs has changed."));
        }
        let commit = repo.default_commit().await?;
        proof.workflow_sha = commit.ok_or_else(|| unprovable("The repository is empty."))?;
        self.guide(proof, repo).await?;
        self.workflows(proof).await?;
        // A step that is repeated has its turn already.
        if proof.counts_on.is_some() {
            return Ok(true);
        }
        match self.store.take_turn(proof, settings.a_day).await? {
            Turn::Yes => Ok(true),
            Turn::Taken => Ok(false),
            Turn::PullRequestLimit => Err(unprovable(format!(
                "{MOST_PER_PULL_REQUEST} proofs of this pull request have started by themselves, \
                 which is the most."
            ))),
            Turn::DayLimit => Err(unprovable(format!(
                "The limit of {} a day was reached.",
                settings.a_day
            ))),
        }
    }
}

/// Whether the change of a file can change what the app does. When in doubt, it can.
fn can_run(file: &FileDiff, filter: &ReviewFilter) -> bool {
    let has_code = match file.kind {
        PatchKind::Binary => false,
        PatchKind::TooLarge => true,
        PatchKind::Text => {
            let runs = |lines: &[DiffLine], at: usize| {
                let DiffLine { kind, text, .. } = &lines[at];
                *kind != LineKind::Context
                    && (!is_comment(&file.path, text)
                        || text.trim_start().starts_with("* ") && !is_in_comment(lines, at))
            };
            let mut hunks = file.hunks.iter().map(|hunk| &hunk.lines);
            hunks.any(|lines| (0..lines.len()).any(|at| runs(lines, at)))
        }
    };
    has_code
        && !filter.ignores(&file.path)
        && !is_test(&file.path)
        && !is_beside_the_app(&file.path)
}

/// Whether the path is that of a text for people, or of a setting for CI, editors or other tools.
fn is_beside_the_app(path: &str) -> bool {
    const TEXTS: [&str; 6] = ["md", "mdx", "markdown", "rst", "adoc", "txt"];
    const FILES: [&str; 12] = [
        "LICENSE",
        "NOTICE",
        "CODEOWNERS",
        "Jenkinsfile",
        "azure-pipelines.yml",
        ".gitlab-ci.yml",
        ".travis.yml",
        ".gitignore",
        ".gitattributes",
        ".editorconfig",
        ".dockerignore",
        ".pre-commit-config.yaml",
    ];
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    let is_text = ending.is_some_and(|ending| TEXTS.contains(&ending))
        // These install packages or build the app.
        && !name.starts_with("requirements")
        && name != "CMakeLists.txt";
    let mut folders = folders.split('/');
    let is_docs = path.starts_with("docs/") && Syntax::of(path) == Syntax::Text;
    is_text
        || is_docs
        || FILES.contains(&name)
        || folders.any(|folder| folder.starts_with('.') && folder != ".well-known")
}

/// Whether a line that begins with a star belongs to a long comment, and not to a product like
/// `price\n    * quantity`. All lines around it that begin with one belong together.
fn is_in_comment(lines: &[DiffLine], at: usize) -> bool {
    let has_star = |line: &&DiffLine| line.text.trim_start().starts_with('*');
    match lines[..at].iter().rev().find(|line| !has_star(line)) {
        Some(above) => above.text.trim_start().starts_with("/*"),
        // The beginning is not shown, so only the end can tell.
        None => {
            let mut own = lines[at..].iter().take_while(has_star);
            own.any(|line| line.text.contains("*/"))
                || lines[at..].iter().all(|line| has_star(&line))
        }
    }
}

/// Whether a changed line is empty or only a comment. What it cannot tell counts as code.
fn is_comment(path: &str, line: &str) -> bool {
    const WITH_HASH: [&str; 14] = [
        "py", "pyi", "rb", "sh", "bash", "yml", "yaml", "toml", "r", "jl", "ex", "exs", "graphql",
        "tf",
    ];
    let line = line.trim();
    let ending = path.rsplit_once('.').map_or("", |(_, ending)| ending);
    let starts: &[&str] = match ending {
        ending if WITH_HASH.contains(&ending) => &["#"],
        "sql" | "lua" | "hs" => &["--"],
        "html" | "vue" | "svelte" | "xml" => &["<!--", "//"],
        _ if Syntax::of(path) == Syntax::Code => &["//", "/*", "*/", "* "],
        _ => &[],
    };
    // `/* why */ run()` and `* { color: red }` are code.
    let has_more = line
        .split_once("*/")
        .or_else(|| line.split_once("-->"))
        .is_some_and(|(_, rest)| !rest.trim().is_empty());
    let is_rule =
        line.starts_with("* ") && !line.starts_with("* @") && line.ends_with(['{', '}', ';']);
    line.is_empty()
        || line == "*" && starts.contains(&"* ")
        || starts.iter().any(|start| line.starts_with(start)) && !has_more && !is_rule
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::FileStatus;

    use super::*;

    fn can_run_with(path: &str, patch: &str) -> bool {
        let count = |mark| 1 + patch.lines().filter(|line| line.starts_with(mark)).count();
        let (old, new) = (count('-'), count('+'));
        let patch = format!("@@ -1,{old} +1,{new} @@\n line\n{patch}");
        let file =
            FileDiff::from_hunks(path.into(), path.into(), FileStatus::Modified, &patch).unwrap();
        can_run(&file, &ReviewFilter::new(&[]).unwrap())
    }

    #[test]
    fn only_code_that_runs_counts() {
        for path in [
            "src/app.ts",
            "server.mjs",
            "styles/main.css",
            "package.json",
            "requirements.txt",
            "Dockerfile",
            "public/.well-known/app.json",
            "docs/site/page.tsx",
        ] {
            assert!(can_run_with(path, "+run()"), "{path}");
        }
        for path in [
            "README.md",
            "docs/setup.yaml",
            "LICENSE",
            "src/app.test.ts",
            "tests/helpers.py",
            "Cargo.lock",
            "web/package-lock.json",
            ".github/workflows/ci.yml",
            ".gitlab-ci.yml",
            ".knightsaber/PROOF.md",
            "public/logo.svg",
        ] {
            assert!(!can_run_with(path, "+run()"), "{path}");
        }
    }

    #[test]
    fn comments_do_not_run_but_code_beside_them_does() {
        for (path, patch) in [
            ("a.ts", "-// old\n+// new\n+"),
            ("a.ts", "+/**\n+ * Adds (or not).\n+ * @type {Sum}\n+ */"),
            ("a.py", "+# Why this is so."),
            ("a.sql", "+-- Why this is so."),
            ("a.html", "+<!-- A note -->"),
        ] {
            assert!(!can_run_with(path, patch), "{path} {patch}");
        }
        for (path, patch) in [
            ("a.ts", "+// new\n+run();"),
            ("a.ts", "-run();"),
            ("a.ts", "+/* why */ run();"),
            ("a.css", "+#menu { color: red }"),
            ("a.css", "+* { margin: 0 }"),
            ("a.c", "+#include <stdio.h>"),
            ("a.rs", "+#[inline]"),
            ("a.ts", "+run(); // new"),
            ("a.rs", "-    * quantity\n+    * amount"),
        ] {
            assert!(can_run_with(path, patch), "{path} {patch}");
        }
    }

    #[test]
    fn a_picture_does_not_run_and_a_huge_change_does() {
        let mut file =
            FileDiff::from_hunks("a.ts".into(), "a.ts".into(), FileStatus::Modified, "").unwrap();
        let filter = ReviewFilter::new(&[]).unwrap();
        for (kind, expected) in [
            (PatchKind::Text, false),
            (PatchKind::Binary, false),
            (PatchKind::TooLarge, true),
        ] {
            file.kind = kind;
            assert_eq!(can_run(&file, &filter), expected, "{kind:?}");
        }
    }
}

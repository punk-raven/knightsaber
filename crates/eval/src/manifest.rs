use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use knightsaber::git;
use knightsaber_core::diff::LineKind;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::PullRequest;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub cases: Vec<Case>,
}

/// One past change. Without bugs it is a clean case: no bug is known, which does not prove there is none.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    /// Folder of the repository below the one of the run, when the cases come from several.
    #[serde(default)]
    pub repo: PathBuf,
    /// Where the change can be read, when it is public.
    #[serde(default)]
    pub url: Option<String>,
    /// When the change was made, to tell whether a model can know it.
    #[serde(default)]
    pub date: Option<String>,
    pub base: String,
    pub head: String,
    /// Set when the commit message gives the bug away, so the reviewer gets no title or description.
    #[serde(default)]
    pub hide_message: bool,
    #[serde(default)]
    pub bugs: Vec<Bug>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bug {
    pub path: String,
    /// Lines are numbered as in the head version of the file.
    pub start_line: u32,
    pub end_line: u32,
    pub description: String,
    pub fix: String,
    pub category: BugCategory,
    pub confidence: Confidence,
    /// Set when the bug cannot be seen without code outside the change.
    #[serde(default)]
    pub outside: Option<Outside>,
}

/// The code that a change breaks without touching its file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outside {
    pub path: String,
    /// Numbered as in the head version of the file.
    pub line: u32,
    /// Why the change alone does not show the bug.
    pub why: String,
    /// Where the fix can be read.
    pub fix_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugCategory {
    Accessibility,
    Concurrency,
    Logic,
    Operations,
    Performance,
    Security,
    State,
}

/// How sure we are that the bug is real and visible in the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let manifest: Self = serde_json::from_str(&text)
            .with_context(|| format!("{} is not a valid manifest", path.display()))?;
        let mut ids = HashSet::new();
        for case in &manifest.cases {
            // The id names the result file.
            let is_plain = case
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
            ensure!(is_plain && !case.id.is_empty(), "bad case id {:?}", case.id);
            ensure!(ids.insert(&case.id), "case {} is listed twice", case.id);
        }
        Ok(manifest)
    }

    /// Returns one line per problem, so a single pass shows everything there is to fix.
    pub async fn check(&self, repo: &Path) -> Vec<String> {
        let mut problems = Vec::new();
        for case in &self.cases {
            if let Err(error) = case.check(repo, &mut problems).await {
                problems.push(format!("{}: {error:#}", case.id));
            }
        }
        problems
    }
}

impl Case {
    /// Loads only what a reviewer would have seen when the change was made.
    pub async fn load(&self, repo: &Path, whole: bool) -> Result<PullRequest> {
        let filter = ReviewFilter::new(&[])?;
        let repo = &repo.join(&self.repo);
        let mut pull_request = git::load(repo, &self.base, &self.head, &filter, whole).await?;
        if self.hide_message {
            pull_request.title.clear();
            pull_request.description.clear();
        }
        Ok(pull_request)
    }

    async fn check(&self, repo: &Path, problems: &mut Vec<String>) -> Result<()> {
        let pull_request = self.load(repo, false).await?;
        let repo = &repo.join(&self.repo);
        ensure_ancestor(repo, &self.base, &self.head).await?;
        ensure!(!pull_request.files.is_empty(), "there is nothing to review");
        for (number, bug) in (1..).zip(&self.bugs) {
            let place = bug.place_in(&pull_request);
            if let Err(error) = place.and(ensure_ancestor(repo, &self.head, &bug.fix).await) {
                problems.push(format!("{} bug {number}: {error:#}", self.id));
            }
            if let Some(outside) = &bug.outside
                && let Err(error) = outside.check(repo, self, &bug.fix).await
            {
                problems.push(format!("{} bug {number}: {error:#}", self.id));
            }
        }
        Ok(())
    }
}

impl Bug {
    fn place_in(&self, pull_request: &PullRequest) -> Result<()> {
        ensure!(self.start_line <= self.end_line, "the lines are reversed");
        let file = pull_request
            .files
            .iter()
            .find(|file| file.diff.path == self.path)
            .with_context(|| format!("{} is not part of the reviewed change", self.path))?;
        let lines = file.content.as_deref().unwrap_or_default().lines().count();
        ensure!(
            usize::try_from(self.end_line)? <= lines,
            "{} has only {lines} lines",
            self.path
        );
        let adds_a_line = file
            .diff
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| line.kind == LineKind::Added)
            .filter_map(|line| line.new_line)
            .any(|line| (self.start_line..=self.end_line).contains(&line));
        ensure!(
            adds_a_line,
            "the change adds none of lines {}-{} of {}",
            self.start_line,
            self.end_line,
            self.path
        );
        Ok(())
    }
}

impl Outside {
    async fn check(&self, repo: &Path, case: &Case, fix: &str) -> Result<()> {
        let (base, head) = (&case.base, &case.head);
        let changed = changed_paths(repo, &format!("{base}...{head}")).await?;
        ensure!(
            !changed.contains(&self.path),
            "the change itself touches {}",
            self.path
        );
        let fixed = changed_paths(repo, &format!("{fix}^..{fix}")).await?;
        ensure!(
            fixed.contains(&self.path),
            "the fix does not touch {}",
            self.path
        );
        let text = git::run(repo, &["show", &format!("{head}:{}", self.path)]).await?;
        let count = String::from_utf8_lossy(&text).lines().count();
        ensure!(
            (1..=count).contains(&usize::try_from(self.line)?),
            "{} has only {count} lines",
            self.path
        );
        Ok(())
    }
}

async fn changed_paths(repo: &Path, range: &str) -> Result<HashSet<String>> {
    let listing = git::run(repo, &["diff", "--name-only", "-z", "--no-renames", range]).await?;
    let listing = String::from_utf8_lossy(&listing);
    Ok(listing.split('\0').map(str::to_owned).collect())
}

async fn ensure_ancestor(repo: &Path, older: &str, newer: &str) -> Result<()> {
    git::run(repo, &["merge-base", "--is-ancestor", older, newer])
        .await
        .map(drop)
        .with_context(|| format!("{older} does not come before {newer}"))
}

//! Opens a pull request with files that a program wrote.

use futures_util::future::try_join_all;
use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::app::{GitHubError, RepoClient};
use crate::pull_request::BranchFile;

/// Files beyond this size count as there, but nobody reads them.
const MAX_FILE_BYTES: usize = 256 * 1024;

/// What a new pull request contains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    pub body: String,
    /// The path and the text of each file. It replaces one that is there.
    pub files: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProposedPull {
    pub number: i64,
    #[serde(rename = "html_url")]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposed {
    Opened(ProposedPull),
    /// An earlier one is still open. Nothing about it was changed, because someone may have worked
    /// on it.
    StillOpen(ProposedPull),
    NothingToDo,
    /// Without a first commit there is nothing to compare with.
    EmptyRepository,
}

impl RepoClient {
    /// Opens a pull request against the default branch. `draft` gets the files at `paths`, in the
    /// same order, and returns nothing when none has to change.
    ///
    /// Nothing is ever pushed to a branch that exists. A second pull request gets a branch with a
    /// number at the end of `branch`.
    pub async fn propose(
        &self,
        branch: &str,
        paths: &[&str],
        draft: impl FnOnce(&[BranchFile]) -> Option<Draft>,
    ) -> Result<Proposed, GitHubError> {
        #[derive(Deserialize)]
        struct About {
            default_branch: String,
            owner: Owner,
        }
        #[derive(Deserialize)]
        struct Owner {
            login: String,
        }
        #[derive(Deserialize)]
        struct Commit {
            tree: Created,
        }
        let about: About = self.read("reading the repository", "", &[]).await?;
        let base = about.default_branch;
        let Some(parent) = self.default_commit().await? else {
            return Ok(Proposed::EmptyRepository);
        };
        let taken = self.branches_like(branch).await?;
        for name in &taken {
            let head = format!("{}:{name}", about.owner.login);
            let open: Vec<ProposedPull> = self
                .read(
                    "looking for an open pull request",
                    "/pulls",
                    &[("state", "open"), ("head", &head)],
                )
                .await?;
            if let Some(pull) = open.into_iter().next() {
                return Ok(Proposed::StillOpen(pull));
            }
        }
        let files = paths
            .iter()
            .map(|path| self.branch_file(&parent, path, MAX_FILE_BYTES));
        let Some(draft) = draft(&try_join_all(files).await?) else {
            return Ok(Proposed::NothingToDo);
        };

        let path = format!("/git/commits/{parent}");
        let commit: Commit = self.read("reading a commit", &path, &[]).await?;
        let files = draft.files.iter().map(
            |(path, text)| json!({"path": path, "mode": "100644", "type": "blob", "content": text}),
        );
        let tree = json!({"base_tree": commit.tree.sha, "tree": files.collect::<Value>()});
        let tree: Created = self.add("writing the files", "/git/trees", &tree).await?;
        let commit = json!({"message": draft.title, "tree": tree.sha, "parents": [parent]});
        let commit: Created = self
            .add("writing the commit", "/git/commits", &commit)
            .await?;
        let name = free_name(branch, &taken);
        let reference = json!({"ref": format!("refs/heads/{name}"), "sha": commit.sha});
        let _: Value = self
            .add("creating the branch", "/git/refs", &reference)
            .await?;
        let pull = json!({"title": draft.title, "body": draft.body, "head": name, "base": base});
        let opened = self
            .add::<ProposedPull>("opening the pull request", "/pulls", &pull)
            .await;
        if opened.as_ref().is_err_and(GitHubError::is_refusal) {
            // Nobody needs the branch then. The reason why there is no pull request matters more.
            let path = format!("/git/refs/heads/{name}");
            let _ = self
                .send("removing the branch", self.request(Method::DELETE, &path))
                .await;
        }
        Ok(Proposed::Opened(opened?))
    }

    /// Lists `branch` and those with a number at the end, as [`free_name`] makes them.
    async fn branches_like(&self, branch: &str) -> Result<Vec<String>, GitHubError> {
        #[derive(Deserialize)]
        struct Reference {
            r#ref: String,
        }
        let path = format!("/git/matching-refs/heads/{branch}");
        let found: Vec<Reference> = self.read("looking for the branch", &path, &[]).await?;
        let names = found
            .iter()
            .filter_map(|found| found.r#ref.strip_prefix("refs/heads/"));
        let is_ours = |name: &&str| {
            let rest = name.strip_prefix(branch).unwrap_or(name);
            let number = rest.strip_prefix('-').unwrap_or("x");
            rest.is_empty() || number.bytes().all(|byte| byte.is_ascii_digit())
        };
        Ok(names.filter(is_ours).map(str::to_owned).collect())
    }

    async fn read<T: DeserializeOwned>(
        &self,
        action: &'static str,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, GitHubError> {
        let request = self.request(Method::GET, path).query(query);
        Ok(self.send(action, request).await?.json().await?)
    }

    async fn add<T: DeserializeOwned>(
        &self,
        action: &'static str,
        path: &str,
        body: &Value,
    ) -> Result<T, GitHubError> {
        let request = self.request(Method::POST, path).json(body);
        Ok(self.send(action, request).await?.json().await?)
    }
}

#[derive(Deserialize)]
struct Created {
    sha: String,
}

fn free_name(branch: &str, taken: &[String]) -> String {
    let numbered = (2..).map(|number| format!("{branch}-{number}"));
    std::iter::once(branch.to_owned())
        .chain(numbered)
        .find(|name| !taken.contains(name))
        .unwrap_or_default()
}

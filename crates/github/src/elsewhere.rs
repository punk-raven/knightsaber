//! Reads single documents of repositories that the App need not be installed on. Somebody types in
//! their addresses, so only GitHub itself is asked, and every read has limits.

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{ACCEPT, HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use thiserror::Error;

use crate::app::{GitHubApp, GitHubError, InstallationId, RepoClient, RepoName, Scope};
use crate::limited::{LimitedReads, ReadError, ReadLimits};
use crate::pull_request::in_address;

const LIMITS: ReadLimits = ReadLimits {
    commits: 0,
    requests: 30,
    response_bytes: 512 * 1024,
    total_bytes: 1024 * 1024,
    time: Duration::from_secs(20),
};
const DOCUMENTS: [&str; 4] = [".md", ".mdc", ".markdown", ".txt"];
/// The name of a branch can have slashes, and nothing in an address says where it ends.
const MAX_BRANCH_PARTS: usize = 6;

/// The address of a document as a browser shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentAddress {
    pub repo: RepoName,
    /// The parts of the branch, tag or commit and then those of the path.
    rest: Vec<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("expected an address like https://github.com/owner/repository/blob/main/guide.md")]
pub struct InvalidAddress;

impl DocumentAddress {
    /// `web` is where the pages of GitHub are, such as `https://github.com`.
    pub fn read(web: &str, address: &str) -> Result<Self, InvalidAddress> {
        let rest = address.trim().strip_prefix(web);
        let rest = rest.and_then(|rest| rest.strip_prefix('/'));
        let rest = rest.ok_or(InvalidAddress)?;
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let parts: Option<Vec<String>> = rest.split('/').map(decode).collect();
        let parts = parts.ok_or(InvalidAddress)?;
        let [owner, name, kind, rest @ ..] = &parts[..] else {
            return Err(InvalidAddress);
        };
        let repo = format!("{owner}/{name}").parse();
        let ending = rest.last().map(|name| name.to_ascii_lowercase());
        let is_document =
            ending.is_some_and(|name| DOCUMENTS.iter().any(|ending| name.ends_with(ending)));
        if kind != "blob" || rest.len() < 2 || !is_document {
            return Err(InvalidAddress);
        }
        Ok(Self {
            repo: repo.map_err(|_| InvalidAddress)?,
            rest: rest.to_vec(),
        })
    }
}

/// Reads one part of an address, or returns `None` when it could lead somewhere else.
fn decode(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let (code, after) = after.split_at_checked(2)?;
        bytes.extend(hex::decode(code).ok()?);
        rest = after;
    }
    let text = String::from_utf8(bytes).ok()?;
    let is_plain = !["", ".", ".."].contains(&&*text)
        && !text.contains(['/', '\\'])
        && !text.contains(char::is_control);
    is_plain.then_some(text)
}

/// What GitHub says about a repository.
#[derive(Debug, Clone)]
pub struct AboutRepo {
    /// Stays the same when the repository is renamed, and is never given to another one.
    pub id: i64,
    pub name: RepoName,
    /// Not everybody can read it.
    pub is_private: bool,
    /// Only people who were let in can read it, and not a whole company.
    pub is_closed: bool,
    default_branch: String,
}

/// A document at a commit that never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPlace {
    pub path: String,
    pub commit: String,
    /// The branch or tag where a newer version would be, such as `heads/main`.
    pub followed: String,
}

/// A repository whose documents can be read.
pub struct Elsewhere {
    client: RepoClient,
    pub about: AboutRepo,
}

impl GitHubApp {
    /// Opens another repository for `own`, which the App is installed on. That works when everybody
    /// can read it, or when the same installation has it. Returns `None` for every other one,
    /// without saying whether it exists.
    pub async fn elsewhere(
        self: &Arc<Self>,
        installation: InstallationId,
        own: &RepoName,
        repo: &RepoName,
    ) -> Result<Option<Elsewhere>, ReadError> {
        // A token of one repository also reads what is public, and nothing else.
        let mut scopes = vec![Scope::Repo(installation, own.clone())];
        // GitHub only asks for the name of a repository here, so the owner has to be compared.
        if own.owner().eq_ignore_ascii_case(repo.owner()) {
            scopes.push(Scope::Repo(installation, repo.clone()));
        }
        for scope in scopes {
            let client = self.client(scope).on_this_host()?;
            let client = RepoClient::new(client, repo.clone());
            let about = client.limited(LIMITS).about().await;
            match about {
                Ok(about) => return Ok(Some(Elsewhere { client, about })),
                Err(error) if is_refused(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

/// GitHub answers in several ways when there is no such thing for the one who asks.
fn is_refused(error: &ReadError) -> bool {
    matches!(
        error,
        ReadError::GitHub(GitHubError::Rejected { status, .. })
            if status.is_client_error() && *status != StatusCode::UNAUTHORIZED
    )
}

impl LimitedReads<'_> {
    pub async fn about(&self) -> Result<AboutRepo, ReadError> {
        #[derive(Deserialize)]
        struct Repo {
            id: i64,
            full_name: String,
            private: bool,
            visibility: Option<String>,
            default_branch: String,
        }
        let request = self.repo().request(Method::GET, "");
        let (_, repo): (_, Repo) = self.get_json("reading a repository", request).await?;
        let is_internal = repo.visibility.is_some_and(|own| own != "private");
        Ok(AboutRepo {
            id: repo.id,
            name: repo.full_name.parse().map_err(|_| ReadError::Unusable)?,
            is_private: repo.private,
            is_closed: repo.private && !is_internal,
            default_branch: repo.default_branch,
        })
    }

    /// Returns the commit of a branch or tag, such as `heads/main`.
    async fn commit_of(&self, name: &str) -> Result<Option<String>, ReadError> {
        let only_sha = HeaderValue::from_static("application/vnd.github.sha");
        let request = self
            .repo()
            .request(Method::GET, &format!("/commits/{}", in_address(name)))
            .headers(HeaderMap::from_iter([(ACCEPT, only_sha)]));
        match self.get("reading a branch", request).await {
            Err(error) if is_refused(&error) => Ok(None),
            answer => {
                let sha = String::from_utf8(answer?.1).ok();
                let sha = sha.filter(|sha| is_commit(sha));
                sha.map(Some).ok_or(ReadError::Unusable)
            }
        }
    }

    /// Whether a commit is part of a branch. GitHub also shows the commits of every fork under the
    /// name of a repository, so without this, anybody could write a guide in its name.
    async fn is_part_of(&self, branch: &str, commit: &str) -> Result<bool, ReadError> {
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
        }
        let path = format!("/compare/{}...{commit}", in_address(branch));
        let request = self.repo().request(Method::GET, &path);
        let request = request.query(&[("per_page", 1)]);
        match self.get_json("comparing commits", request).await {
            Ok((_, Comparison { status })) => Ok(matches!(&*status, "behind" | "identical")),
            // Only a commit that adds something has much to list.
            Err(ReadError::Unusable) => Ok(false),
            Err(error) if is_refused(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Elsewhere {
    /// Finds out where in an address the branch, tag or commit ends, and which commit it is now.
    /// When several fit, the first counts that has the document, and otherwise the first of all.
    /// Returns `None` when the repository has none of them.
    pub async fn find(
        &self,
        address: &DocumentAddress,
    ) -> Result<Option<DocumentPlace>, ReadError> {
        let reads = self.client.limited(LIMITS);
        let first = &address.rest[0];
        if is_commit(first) {
            let commit = first.to_ascii_lowercase();
            let branch = &self.about.default_branch;
            let is_part = reads.is_part_of(branch, &commit).await?;
            return Ok(is_part.then(|| DocumentPlace {
                path: address.rest[1..].join("/"),
                commit,
                followed: format!("heads/{branch}"),
            }));
        }
        let parts: Vec<&str> = address.rest.iter().map(String::as_str).collect();
        let (kinds, parts) = match &parts[..] {
            ["refs", kind @ ("heads" | "tags"), rest @ ..] => (vec![*kind], rest),
            // Others can write these, such as those of pull requests.
            ["refs", ..] => return Ok(None),
            all => (vec!["heads", "tags"], all),
        };
        let mut without_document = None;
        for end in 1..parts.len().min(MAX_BRANCH_PARTS + 1) {
            for kind in &kinds {
                let followed = format!("{kind}/{}", parts[..end].join("/"));
                if let Some(commit) = reads.commit_of(&followed).await? {
                    let place = DocumentPlace {
                        path: parts[end..].join("/"),
                        commit,
                        followed,
                    };
                    match reads.text(&place.commit, &place.path).await {
                        Ok(None) => {
                            without_document.get_or_insert(place);
                        }
                        // It is there. Whoever reads it says what is wrong with it.
                        Ok(Some(_)) | Err(ReadError::Unusable) => return Ok(Some(place)),
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(without_document)
    }

    /// Returns the commit that a branch or tag has now, or `None` when it is gone.
    pub async fn newest(&self, followed: &str) -> Result<Option<String>, ReadError> {
        self.client.limited(LIMITS).commit_of(followed).await
    }

    /// Returns the text of a document, or `None` when the commit does not have it.
    pub async fn text(&self, commit: &str, path: &str) -> Result<Option<String>, ReadError> {
        self.client.limited(LIMITS).text(commit, path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_documents_on_github_have_an_address() {
        let read = |address: &str| DocumentAddress::read("https://github.com", address);
        let found = read(" https://github.com/acme/guides/blob/main/a%20b/go.md?plain=1#L3 ");
        let found = found.unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(found.repo.to_string(), "acme/guides");
        assert_eq!(found.rest, ["main", "a b", "go.md"]);
        for wrong in [
            "",
            "acme/guides",
            "http://github.com/acme/guides/blob/main/go.md",
            "https://github.com.evil.test/acme/guides/blob/main/go.md",
            "https://evil.test/https://github.com/acme/guides/blob/main/go.md",
            "https://github.com@evil.test/acme/guides/blob/main/go.md",
            "https://raw.githubusercontent.com/acme/guides/main/go.md",
            "https://github.com/acme/guides/tree/main/go.md",
            "https://github.com/acme/guides/blob/go.md",
            "https://github.com/acme/guides/blob/main/main.go",
            "https://github.com/acme/guides/blob/main/../../../user.md",
            "https://github.com/acme/guides/blob/main/%2e%2e/go.md",
            "https://github.com/acme/guides/blob/main/a%2Fgo.md",
            "https://github.com/acme/guides/blob/main//go.md",
            "https://github.com/acme/guides/blob/main/%0a.md",
            "https://github.com/acme/guides/blob/main/%f.md",
            "https://github.com/acme/guides/blob/main/%ff.md",
            "https://github.com/../guides/blob/main/go.md",
        ] {
            assert_eq!(read(wrong), Err(InvalidAddress), "{wrong}");
        }
    }
}

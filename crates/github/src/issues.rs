//! The issues that a pull request is about.

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::json;

use crate::app::{GitHubError, RepoClient, RepoName};

/// GitHub lets people link ten, and words in the description can add some.
const MAX_LINKED: usize = 20;
const LINKED: &str = "\
query($owner: String!, $name: String!, $number: Int!, $first: Int!) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    pullRequest(number: $number) {
      closingIssuesReferences(first: $first) {
        nodes { number repository { nameWithOwner } }
      }
    }
  }
}";
/// The words that link an issue, as GitHub documents them.
const CLOSING_WORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub number: i64,
    pub title: String,
    pub body: String,
}

impl RepoClient {
    /// Lists the issues of this repository that merging the pull request closes, whether people
    /// linked them or the description names them. Those of other repositories are left out.
    pub async fn linked_issues(&self, number: i64) -> Result<Vec<i64>, GitHubError> {
        // GitHub answers with an error beside empty fields when it cannot tell.
        #[derive(Deserialize)]
        struct Answer {
            data: Option<Data>,
        }
        #[derive(Deserialize)]
        struct Data {
            repository: Option<Repository>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repository {
            name_with_owner: String,
            pull_request: Option<Pull>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Pull {
            closing_issues_references: Option<Linked>,
        }
        #[derive(Deserialize)]
        struct Linked {
            nodes: Vec<Option<Node>>,
        }
        #[derive(Deserialize)]
        struct Node {
            number: i64,
            repository: Named,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Named {
            name_with_owner: String,
        }
        let variables = json!({
            "owner": self.name().owner(), "name": self.name().name(),
            "number": number, "first": MAX_LINKED,
        });
        let response = self
            .query("listing linked issues", LINKED, &variables)
            .await?;
        let answer: Answer = response.json().await?;
        let Some(repository) = answer.data.and_then(|data| data.repository) else {
            return Ok(Vec::new());
        };
        let own = repository.name_with_owner;
        let linked = repository
            .pull_request
            .and_then(|pull| pull.closing_issues_references);
        let nodes = linked.map(|linked| linked.nodes).unwrap_or_default();
        let nodes = nodes.into_iter().flatten();
        Ok(nodes
            .filter(|node| node.repository.name_with_owner == own)
            .map(|node| node.number)
            .collect())
    }

    /// Reads an issue. Returns `None` for a pull request, and for an issue that is gone or that was
    /// moved to another repository.
    pub async fn issue(&self, number: i64) -> Result<Option<Issue>, GitHubError> {
        #[derive(Deserialize)]
        struct Found {
            number: i64,
            title: String,
            body: Option<String>,
            repository_url: String,
            /// Only there for a pull request, which GitHub also counts as an issue.
            pull_request: Option<serde::de::IgnoredAny>,
        }
        let request = self.request(Method::GET, &format!("/issues/{number}"));
        let found: Found = match self.send("reading an issue", request).await {
            Err(GitHubError::Rejected { status, .. })
                if [StatusCode::NOT_FOUND, StatusCode::GONE].contains(&status) =>
            {
                return Ok(None);
            }
            response => response?.json().await?,
        };
        // GitHub leads from the old number of a moved issue to its new place.
        let is_own = found
            .repository_url
            .to_lowercase()
            .ends_with(&format!("/repos/{}", self.name()).to_lowercase());
        Ok((is_own && found.pull_request.is_none()).then(|| Issue {
            number: found.number,
            title: found.title,
            body: found.body.unwrap_or_default(),
        }))
    }
}

/// Lists the issues of `repo` that a text says it closes, as in `Closes #12` or
/// `fixes: owner/name#12`. Every issue needs a word of its own.
#[must_use]
pub fn closing_references(text: &str, repo: &RepoName) -> Vec<i64> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut numbers = Vec::new();
    for pair in words.windows(2) {
        let word = pair[0].trim_start_matches(|c: char| !c.is_alphanumeric());
        let word = word.strip_suffix(':').unwrap_or(word).to_lowercase();
        if CLOSING_WORDS.contains(&word.as_str())
            && let Some(number) = reference(pair[1], repo)
            && !numbers.contains(&number)
        {
            numbers.push(number);
        }
    }
    numbers
}

/// Reads `#12` or `owner/name#12`, with what a sentence puts behind it.
fn reference(word: &str, repo: &RepoName) -> Option<i64> {
    let (name, rest) = word.split_once('#')?;
    if !name.is_empty() && !name.eq_ignore_ascii_case(&repo.to_string()) {
        return None;
    }
    let end = rest.find(|c: char| !c.is_ascii_digit());
    let (digits, after) = rest.split_at(end.unwrap_or(rest.len()));
    let ends_here = !after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-');
    let number = digits.parse().ok().filter(|number| *number > 0);
    number.filter(|_| ends_here)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_documented_words_link_and_only_issues_of_this_repository() {
        let repo: RepoName = "acme/web".parse().unwrap();
        for (text, expected) in [
            ("Closes #10", &[10][..]),
            ("CLOSES: #10. (fixed #11), resolve\n#12!", &[10, 11, 12]),
            (
                "Resolves #10, resolves #123, resolves Acme/Web#100",
                &[10, 123, 100],
            ),
            ("Fixes #10, #11", &[10]),
            ("fixes #10 and Fixes #10", &[10]),
            ("Fixes acme/secret#5", &[]),
            ("Fixes other/web#5", &[]),
            ("See #10. Part of #11. Closing #12", &[]),
            ("prefixes #1, fixes 12, fixes #, fixes #0, fixes #1a", &[]),
            ("fixes #99999999999999999999999", &[]),
        ] {
            assert_eq!(closing_references(text, &repo), expected, "{text}");
        }
    }
}

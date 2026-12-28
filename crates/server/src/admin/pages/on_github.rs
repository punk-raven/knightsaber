//! Addresses of what a page shows on GitHub, which can be a server of a company.

use std::sync::Arc;

use super::list::encode_path;

/// Where the pages of GitHub are, such as `https://github.com`.
#[derive(Debug, Clone)]
pub(in crate::admin) struct OnGitHub(Arc<str>);

impl OnGitHub {
    pub fn new(web: &str) -> Self {
        Self(web.into())
    }

    pub fn pull(&self, repo: &str, number: i64) -> String {
        format!("{}/{repo}/pull/{number}", self.0)
    }

    pub fn issue(&self, repo: &str, number: i64) -> String {
        format!("{}/{repo}/issues/{number}", self.0)
    }

    pub fn file(&self, repo: &str, commit: &str, path: &str) -> String {
        format!("{}/{repo}/blob/{commit}/{}", self.0, encode_path(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_lead_to_the_connected_github() {
        let own = OnGitHub::new("https://git.acme.test");
        assert_eq!(
            own.pull("acme/web", 7),
            "https://git.acme.test/acme/web/pull/7"
        );
        assert_eq!(
            own.issue("acme/web", 8),
            "https://git.acme.test/acme/web/issues/8"
        );
        assert_eq!(
            own.file("acme/web", "c1", "src/[id]/a b#.ts"),
            "https://git.acme.test/acme/web/blob/c1/src/%5Bid%5D/a%20b%23.ts"
        );
    }
}

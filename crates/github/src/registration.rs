//! Creates a GitHub App from a manifest, and reads how an App is set up.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use reqwest::header::{ACCEPT, USER_AGENT};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::{API_VERSION, GitHubApp, GitHubError, JSON, Scope, accept};
use crate::threads::REPLY_EVENT;

/// Someone waits for the answer in a browser.
const CONVERSION_TIMEOUT: Duration = Duration::from_secs(20);

/// What reviews need. An App without anything else is complete.
const PERMISSIONS: [(&str, &str); 5] = [
    ("checks", "write"),
    ("contents", "read"),
    ("issues", "write"),
    ("metadata", "read"),
    ("pull_requests", "write"),
];
/// Lets the App start proofs.
const PROOF_PERMISSION: (&str, &str) = ("actions", "write");
/// Lets the App open a pull request with the files for proofs. Reviews and proofs never ask for it.
const SETUP_PERMISSIONS: [(&str, &str); 2] = [("contents", "write"), ("workflows", "write")];
const EVENTS: [&str; 2] = ["pull_request", "issue_comment"];
/// A new App gets these too. One without them still does everything, only later.
const EXTRA_EVENTS: [&str; 1] = [REPLY_EVENT];

/// What people read about the App when they install it.
pub const DESCRIPTION: &str = "Reviews pull requests with inline comments, one-click fixes and a \
    summary. It never approves or merges. Someone with write access can comment /review to \
    ask for a review. It runs on a server that the owner of this App controls.";
/// Tells whoever clicks on the App what it is.
const HOMEPAGE: &str = "https://github.com/punk-raven/knightsaber";
/// GitHub wants a webhook in every manifest. This one is never called, because it is not active.
const NO_WEBHOOK: &str = "https://example.com/webhooks/github";

/// What GitHub is asked to create.
#[derive(Debug, Clone, Copy)]
pub struct Manifest<'a> {
    pub name: &'a str,
    /// The address at which GitHub reaches the server, without a slash at the end. Without one, the
    /// App gets no events.
    pub address: Option<&'a str>,
    pub webhook_path: &'a str,
    /// Where the browser goes once the App exists.
    pub redirect_url: &'a str,
    /// Where the browser goes once the App is installed.
    pub setup_url: &'a str,
    /// Whether the App may add the files for proofs to a repository, in a pull request.
    pub adds_proof_files: bool,
}

impl Manifest<'_> {
    #[must_use]
    pub fn to_json(self) -> Value {
        let webhook = self
            .address
            .map(|address| format!("{address}{}", self.webhook_path));
        let mut permissions = BTreeMap::from(PERMISSIONS);
        permissions.extend([PROOF_PERMISSION]);
        if self.adds_proof_files {
            permissions.extend(SETUP_PERMISSIONS);
        }
        json!({
            "name": self.name,
            "url": HOMEPAGE,
            "description": DESCRIPTION,
            "hook_attributes": {
                "active": webhook.is_some(),
                "url": webhook.as_deref().unwrap_or(NO_WEBHOOK),
            },
            "redirect_url": self.redirect_url,
            "setup_url": self.setup_url,
            "setup_on_update": true,
            "public": false,
            "default_permissions": permissions,
            "default_events": EVENTS.into_iter().chain(EXTRA_EVENTS).collect::<Vec<_>>(),
        })
    }
}

/// An App and where it belongs.
#[derive(Debug, Clone, Deserialize)]
pub struct AppInfo {
    pub client_id: String,
    pub slug: String,
    pub name: String,
    owner: Option<Owner>,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    #[serde(default)]
    pub events: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Owner {
    /// Missing when the App belongs to an enterprise.
    login: Option<String>,
    r#type: Option<String>,
}

impl AppInfo {
    /// The user or organization that the App belongs to.
    #[must_use]
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_ref()?.login.as_deref()
    }

    #[must_use]
    pub fn is_owned_by_organization(&self) -> bool {
        let owner = self.owner.as_ref();
        owner.and_then(|owner| owner.r#type.as_deref()) == Some("Organization")
    }

    /// Whether GitHub tells this App at once about replies to its comments.
    #[must_use]
    pub fn hears_replies(&self) -> bool {
        self.events.iter().any(|event| event == REPLY_EVENT)
    }

    /// Lists what a review needs and this App does not have, in the words of GitHub's pages.
    #[must_use]
    pub fn lacks(&self) -> Vec<String> {
        let permissions = PERMISSIONS.into_iter().filter_map(|(name, needed)| {
            let given = self.permissions.get(name).map(String::as_str);
            let is_enough = given == Some(needed) || given == Some("write");
            let access = if needed == "write" {
                "read and write"
            } else {
                "read"
            };
            (!is_enough).then(|| format!("the permission {} ({access})", title(name)))
        });
        let events = EVENTS.into_iter().filter_map(|name| {
            let is_sent = self.events.iter().any(|event| event == name);
            (!is_sent).then(|| format!("the event {}", title(name)))
        });
        permissions.chain(events).collect()
    }
}

/// Turns `pull_requests` into `Pull requests`.
fn title(name: &str) -> String {
    let mut title = name.replace('_', " ");
    if let Some(first) = title.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    title
}

/// An App that GitHub has just created, with the secrets that it tells only once.
#[derive(Debug, Deserialize)]
pub struct CreatedApp {
    #[serde(flatten)]
    pub info: AppInfo,
    #[serde(rename = "pem")]
    pub private_key: SecretString,
    pub webhook_secret: Option<SecretString>,
}

/// Fetches a created App with the code that GitHub gave to the browser. The code works once, so
/// nothing is tried twice here.
pub async fn fetch_created_app(base_url: &str, code: &str) -> Result<CreatedApp, GitHubError> {
    let http = reqwest::Client::builder()
        .timeout(CONVERSION_TIMEOUT)
        .build()?;
    let mut url = reqwest::Url::parse(base_url).map_err(|_| GitHubError::Address)?;
    url.path_segments_mut()
        .map_err(|()| GitHubError::Address)?
        .pop_if_empty()
        .extend(["app-manifests", code, "conversions"]);
    let response = http
        .post(url)
        .header(USER_AGENT, "knightsaber")
        .header(ACCEPT, JSON)
        .header("X-GitHub-Api-Version", API_VERSION)
        .send()
        .await?;
    let created = accept("creating the App", response).await?.json().await?;
    Ok(created)
}

impl GitHubApp {
    pub async fn info(self: &Arc<Self>) -> Result<AppInfo, GitHubError> {
        let client = self.client(Scope::App);
        let request = client.request(Method::GET, "/app");
        let response = client.send("reading the App", request).await?;
        Ok(response.json().await?)
    }

    /// Lists the accounts in which someone asked an owner for this App.
    pub async fn requesting_accounts(self: &Arc<Self>) -> Result<Vec<String>, GitHubError> {
        #[derive(Deserialize)]
        struct Request {
            account: Option<Owner>,
        }
        let requests: Vec<Request> = self
            .client(Scope::App)
            .list("listing requests for the App", "/app/installation-requests")
            .await?;
        let accounts = requests.into_iter().filter_map(|request| request.account);
        Ok(accounts.filter_map(|account| account.login).collect())
    }

    /// Tells where GitHub sends the events of this App, unless it was created without an address.
    pub async fn webhook_url(self: &Arc<Self>) -> Result<Option<String>, GitHubError> {
        #[derive(Deserialize)]
        struct Hook {
            url: Option<String>,
        }
        let client = self.client(Scope::App);
        let request = client.request(Method::GET, "/app/hook/config");
        let hook: Hook = client
            .send("reading the webhook", request)
            .await?
            .json()
            .await?;
        Ok(hook.url.filter(|url| url != NO_WEBHOOK))
    }

    /// Sets where GitHub sends events, and what it signs them with. Whether the webhook is active
    /// can only be changed on GitHub's page.
    pub async fn set_webhook(
        self: &Arc<Self>,
        url: Option<&str>,
        secret: &SecretString,
    ) -> Result<(), GitHubError> {
        let client = self.client(Scope::App);
        let request = client
            .request(Method::PATCH, "/app/hook/config")
            .json(&json!({
                "url": url.unwrap_or(NO_WEBHOOK),
                "content_type": "json",
                "secret": secret.expose_secret(),
            }));
        client.send("setting the webhook", request).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(change: impl FnOnce(&mut Value)) -> AppInfo {
        let mut app = json!({
            "id": 1, "client_id": "Iv1.a", "slug": "knightsaber-acme", "name": "knightsaber-acme",
            "owner": {"login": "acme", "type": "Organization"},
            "permissions": {
                "checks": "write", "contents": "read", "issues": "write", "metadata": "read",
                "pull_requests": "write",
            },
            "events": ["issue_comment", "pull_request"],
        });
        change(&mut app);
        serde_json::from_value(app).unwrap()
    }

    #[test]
    fn an_app_names_what_it_lacks_for_reviews() {
        let complete = info(|_| {});
        assert!(complete.lacks().is_empty());
        assert_eq!(complete.owner(), Some("acme"));
        assert!(complete.is_owned_by_organization());
        // More access than needed is fine.
        assert!(
            info(|app| app["permissions"]["contents"] = "write".into())
                .lacks()
                .is_empty()
        );
        let weak = info(|app| {
            app["permissions"]["pull_requests"] = "read".into();
            app["events"] = json!(["pull_request"]);
            app["owner"] = json!({"slug": "big", "name": "Big"});
        });
        assert_eq!(
            weak.lacks(),
            [
                "the permission Pull requests (read and write)",
                "the event Issue comment"
            ]
        );
        assert_eq!(weak.owner(), None);
    }

    #[test]
    fn a_manifest_asks_for_what_an_app_must_have_and_stays_private() {
        let manifest = Manifest {
            name: "knightsaber-acme",
            address: Some("https://reviews.example.com"),
            webhook_path: "/webhooks/github",
            redirect_url: "http://localhost:8080/setup/github/created",
            setup_url: "https://reviews.example.com/setup/repositories",
            adds_proof_files: true,
        };
        let local = Manifest {
            address: None,
            ..manifest
        }
        .to_json();
        let without_files = Manifest {
            adds_proof_files: false,
            ..manifest
        }
        .to_json();
        let manifest = manifest.to_json();
        assert_eq!(manifest["public"], false);
        assert_eq!(manifest["url"], HOMEPAGE);
        assert_eq!(manifest["description"], DESCRIPTION);
        assert_eq!(manifest["hook_attributes"]["active"], true);
        assert_eq!(
            manifest["hook_attributes"]["url"],
            "https://reviews.example.com/webhooks/github"
        );
        // Without an address, only the webhook is another.
        assert_eq!(
            local["hook_attributes"],
            json!({"url": NO_WEBHOOK, "active": false})
        );
        for same in [
            "url",
            "description",
            "default_events",
            "default_permissions",
        ] {
            assert_eq!(local[same], manifest[same], "{same}");
        }
        let created = info(|app| {
            app["permissions"] = manifest["default_permissions"].clone();
            app["events"] = manifest["default_events"].clone();
        });
        assert!(created.lacks().is_empty() && created.hears_replies());
        // An App from before there were answers goes on working.
        let older = info(|_| {});
        assert!(older.lacks().is_empty() && !older.hears_replies());
        // They have none of the permissions for proofs, and lack nothing for reviews.
        assert_eq!(
            manifest["default_permissions"],
            json!({"actions": "write", "checks": "write", "contents": "write", "issues": "write",
                   "metadata": "read", "pull_requests": "write", "workflows": "write"})
        );
        assert_eq!(
            without_files["default_permissions"],
            json!({"actions": "write", "checks": "write", "contents": "read", "issues": "write",
                   "metadata": "read", "pull_requests": "write"})
        );
    }

    #[test]
    fn the_secrets_of_a_new_app_are_never_printed() {
        let created: CreatedApp = serde_json::from_value(json!({
            "client_id": "Iv1.a", "slug": "a", "name": "A", "owner": null,
            "client_secret": "client-hush", "webhook_secret": "hook-hush", "pem": "key-hush",
        }))
        .unwrap();
        assert!(!format!("{created:?}").contains("hush"));
    }
}

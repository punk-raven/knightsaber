//! `.knightsaber/PROOF.md`: what a repository says about trying its app.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::script::{Step, is_path};

const LONGEST_START_SECONDS: u32 = 900;
const MAX_COMMAND_BYTES: usize = 4_000;

/// How the app is started. Everyone who can read the repository can read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppSettings {
    #[serde(default)]
    pub install: String,
    pub start: String,
    #[serde(default)]
    pub stop: String,
    pub address: String,
    /// A path that answers once the app can be used.
    #[serde(default = "root")]
    pub ready: String,
    #[serde(default = "two_minutes")]
    pub ready_seconds: u32,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub sign_in: Vec<Step>,
    /// Docker gives the app full power over the runner, so its results prove less.
    #[serde(default)]
    pub needs_docker: bool,
}

fn root() -> String {
    "/".into()
}

const fn two_minutes() -> u32 {
    120
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guide {
    pub text: String,
    pub app: AppSettings,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GuideError {
    #[error("it has no block that begins with ```json")]
    NoBlock,
    #[error("its JSON block cannot be read: {0}")]
    Unreadable(String),
    #[error("{0}")]
    Unusable(&'static str),
}

impl Guide {
    pub fn parse(file: &str) -> Result<Self, GuideError> {
        let mut text = String::new();
        let mut block: Option<String> = None;
        let mut is_inside = false;
        for line in file.lines() {
            if is_inside && line.trim() == "```" {
                is_inside = false;
            } else if block.is_none() && line.trim() == "```json" {
                is_inside = true;
                block = Some(String::new());
            } else if let (true, Some(block)) = (is_inside, &mut block) {
                block.push_str(line);
                block.push('\n');
            } else {
                text.push_str(line);
                text.push('\n');
            }
        }
        let block = block.ok_or(GuideError::NoBlock)?;
        let app: AppSettings = serde_json::from_str(&block)
            .map_err(|error| GuideError::Unreadable(error.to_string()))?;
        app.check().map_err(GuideError::Unusable)?;
        Ok(Self {
            text: text.trim().to_owned(),
            app,
        })
    }
}

impl AppSettings {
    fn check(&self) -> Result<(), &'static str> {
        if self.start.trim().is_empty() {
            return Err("\"start\" is empty");
        }
        let commands = [&self.install, &self.start, &self.stop];
        if commands
            .iter()
            .any(|command| command.len() > MAX_COMMAND_BYTES)
        {
            return Err("a command is too long. Put it into a script in the repository");
        }
        if !is_local(&self.address) {
            return Err("\"address\" has to look like http://127.0.0.1:3000");
        }
        if !is_path(&self.ready) {
            return Err("\"ready\" has to be a path such as /health");
        }
        if !(1..=LONGEST_START_SECONDS).contains(&self.ready_seconds) {
            return Err("\"ready_seconds\" has to be between 1 and 900");
        }
        let is_variable = |name: &String| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        if !self.env.keys().all(is_variable) {
            return Err("\"env\" has a name that is not a variable");
        }
        if self.env.values().any(|value| value.contains('\0')) {
            return Err("\"env\" has a value that cannot be set");
        }
        if !self.sign_in.iter().all(Step::is_allowed) {
            return Err("\"sign_in\" has a step that cannot be done");
        }
        if matches!(self.sign_in.first(), Some(first) if !matches!(first, Step::Open { .. })) {
            return Err("\"sign_in\" has to begin with the step \"open\"");
        }
        Ok(())
    }
}

/// The runner only tries what runs on itself.
fn is_local(address: &str) -> bool {
    let host = ["http://127.0.0.1", "http://localhost"];
    let rest = host.iter().find_map(|host| address.strip_prefix(host));
    let Some(rest) = rest else { return false };
    let port = rest.strip_prefix(':').map(str::parse::<u16>);
    rest.is_empty() || matches!(port, Some(Ok(1..)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = include_str!("../../../proof-runner/.knightsaber/PROOF.md");

    #[test]
    fn the_template_can_be_used_as_it_is() {
        let guide = Guide::parse(TEMPLATE).unwrap();
        assert_eq!(guide.app.start, "npm start");
        assert!(guide.text.starts_with("# How to try this app"));
        assert!(!guide.text.contains("ready_seconds"));
    }

    #[test]
    fn says_what_is_wrong_with_a_file() {
        assert_eq!(Guide::parse("# Hi"), Err(GuideError::NoBlock));
        let block = |settings: &str| Guide::parse(&format!("```json\n{settings}\n```"));
        assert!(matches!(block("{"), Err(GuideError::Unreadable(_))));
        let with = |more: &str| {
            block(&format!(
                r#"{{"start": "run", "address": "http://localhost:80"{more}}}"#
            ))
        };
        assert!(with("").is_ok());
        for wrong in [
            r#", "ready": "https://evil.test""#,
            r#", "ready_seconds": 9000"#,
            r#", "env": {"A B": "c"}"#,
            r#", "sign_in": [{"do": "open", "path": "//evil.test"}]"#,
            r#", "sign_in": [{"do": "press", "key": "Enter"}]"#,
        ] {
            assert!(
                matches!(with(wrong), Err(GuideError::Unusable(_))),
                "{wrong}"
            );
        }
        assert!(matches!(
            with(r#", "strat": """#),
            Err(GuideError::Unreadable(_))
        ));
        for address in [
            "https://example.com",
            "http://127.0.0.1.evil.test",
            "http://localhost@evil.test",
            "http://localhost:0",
            "http://localhost:80/path",
        ] {
            assert!(!is_local(address), "{address}");
        }
    }
}

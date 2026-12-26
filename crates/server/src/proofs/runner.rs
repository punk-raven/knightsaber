//! Where a proof runs.

use serde::{Deserialize, Serialize};

/// What the admin wants. A machine of one's own is not among the choices, because the code of a pull
/// request could leave something behind on it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunnerChoice {
    /// Blacksmith where the workflows of a repository already use it, and GitHub elsewhere.
    #[default]
    Auto,
    GitHub,
    Blacksmith,
}

const BLACKSMITH: &str = "blacksmith-";

/// Picks the label from the workflow files on the default branch.
pub(super) fn pick(choice: RunnerChoice, workflows: &[String]) -> &'static str {
    let labels = || workflows.iter().flat_map(|file| labels(file));
    let uses_blacksmith = match choice {
        RunnerChoice::Auto => labels().next().is_some(),
        RunnerChoice::GitHub => false,
        RunnerChoice::Blacksmith => true,
    };
    let is_intel = labels().next().is_some() && !labels().any(|label| label.ends_with("-arm"));
    match (uses_blacksmith, is_intel) {
        (true, true) => "blacksmith-4vcpu-ubuntu-2404",
        (true, false) => "blacksmith-4vcpu-ubuntu-2404-arm",
        (false, true) => "ubuntu-24.04",
        (false, false) => "ubuntu-24.04-arm",
    }
}

/// The runner of GitHub with the same kind of processor, for a job that Blacksmith leaves waiting.
pub(super) fn fallback(label: &str) -> Option<&'static str> {
    label.starts_with(BLACKSMITH).then(|| {
        if label.ends_with("-arm") {
            "ubuntu-24.04-arm"
        } else {
            "ubuntu-24.04"
        }
    })
}

fn labels(workflow: &str) -> impl Iterator<Item = &str> {
    let lines = workflow.lines().map(|line| line.split(" #").next());
    let lines = lines
        .flatten()
        .filter(|line| !line.trim_start().starts_with('#'));
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    lines
        .flat_map(move |line| line.split(move |c| !is_part(c)))
        .filter(|word| {
            let rest = word.strip_prefix(BLACKSMITH);
            rest.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blacksmith_is_used_where_the_repository_uses_it() {
        let auto = |file: &str| pick(RunnerChoice::Auto, &[file.to_owned()]);
        assert_eq!(auto("runs-on: ubuntu-latest"), "ubuntu-24.04-arm");
        assert_eq!(
            auto("runs-on: [blacksmith-2vcpu-ubuntu-2204]"),
            "blacksmith-4vcpu-ubuntu-2404"
        );
        assert_eq!(
            auto("runs-on: \"blacksmith-8vcpu-ubuntu-2404-arm\""),
            "blacksmith-4vcpu-ubuntu-2404-arm"
        );
        for no_label in [
            "# runs-on: blacksmith-2vcpu-ubuntu-2204",
            "runs-on: x # not blacksmith-2vcpu-ubuntu-2204",
            "uses: useblacksmith/checkout",
            "name: blacksmith-tests",
        ] {
            assert_eq!(auto(no_label), "ubuntu-24.04-arm", "{no_label}");
        }
    }

    #[test]
    fn the_setting_wins_and_the_fallback_keeps_the_processor() {
        let intel = ["runs-on: blacksmith-2vcpu-ubuntu-2404".to_owned()];
        assert_eq!(pick(RunnerChoice::GitHub, &intel), "ubuntu-24.04");
        let label = pick(RunnerChoice::Blacksmith, &[]);
        assert_eq!(fallback(label), Some("ubuntu-24.04-arm"));
        assert_eq!(
            fallback("blacksmith-4vcpu-ubuntu-2404"),
            Some("ubuntu-24.04")
        );
        assert_eq!(fallback("ubuntu-24.04"), None);
    }
}

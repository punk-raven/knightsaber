//! The workflow file is what keeps the code of a pull request away from everything of value.

const WORKFLOW: &str =
    include_str!("../../../proof-runner/.github/workflows/knightsaber-proof.yml");

fn lines() -> impl Iterator<Item = &'static str> {
    let code = WORKFLOW.lines().map(|line| line.split(" #").next());
    code.flatten().filter(|line| !line.trim().starts_with('#'))
}

#[test]
fn every_action_is_pinned_to_a_commit() {
    let mut count = 0;
    for line in lines() {
        let Some((_, action)) = line.split_once("uses:") else {
            continue;
        };
        let (name, commit) = action.trim().split_once('@').unwrap();
        assert!(name.starts_with("actions/"), "{name}");
        let is_commit = commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit());
        assert!(is_commit, "{name} is not pinned: {commit}");
        count += 1;
    }
    assert!(count >= 5);
}

#[test]
fn only_a_person_or_the_app_can_start_it() {
    let triggers: Vec<_> = lines()
        .skip_while(|line| *line != "on:")
        .skip(1)
        .take_while(|line| line.starts_with(' ') || line.is_empty())
        .filter(|line| line.starts_with("  ") && !line.starts_with("   "))
        .collect();
    assert_eq!(triggers, ["  workflow_dispatch:"]);
}

/// Repositories have their own copy of the file, so the server can only change the limit this way.
#[test]
fn the_server_sets_the_time_limit() {
    let limits: Vec<_> = lines()
        .map(str::trim)
        .filter(|line| line.starts_with("timeout-minutes:"))
        .collect();
    assert_eq!(limits, ["timeout-minutes: ${{ fromJSON(inputs.minutes) }}"]);
}

#[test]
fn it_holds_nothing_worth_stealing() {
    let text: Vec<_> = lines().map(str::trim).collect();
    assert!(text.contains(&"permissions: {}"));
    assert!(text.contains(&"cache-mode: none"));
    let rights = text.iter().filter(|line| line.ends_with(": write"));
    assert_eq!(rights.count(), 0);
    assert!(!WORKFLOW.contains("secrets."));
    assert!(!WORKFLOW.contains("id-token"));
    let checkouts = text
        .iter()
        .filter(|line| line.contains("actions/checkout@"));
    let kept_out = text
        .iter()
        .filter(|line| **line == "persist-credentials: false");
    assert_eq!(checkouts.count(), kept_out.count());
}

/// An input inside a script would be run as code.
#[test]
fn no_input_ends_up_in_a_script() {
    let mut script_indent = None;
    for line in lines().filter(|line| !line.trim().is_empty()) {
        let indent = line.len() - line.trim_start().len();
        if script_indent.is_some_and(|script| indent <= script) {
            script_indent = None;
        }
        let start = line.trim().trim_start_matches("- ");
        if start.starts_with("run:") {
            script_indent = Some(indent);
        }
        if script_indent.is_some() {
            assert!(!line.contains("${{"), "{line}");
        }
    }
}

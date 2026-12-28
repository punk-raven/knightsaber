use knightsaber_core::diff::{FileDiff, FileStatus};

use super::*;
use crate::review::{ChangedFile, SkippedFile};

const PATCH: &str = "@@ -1,2 +1,4 @@\n import csv\n-def export(rows):\n+def export(rows, columns):\n+    writer = csv.writer(out)\n+    writer.writerow(columns)\n";

fn change(description: &str) -> PullRequest {
    let path = || "src/export.py".to_owned();
    PullRequest {
        title: "Export as CSV".into(),
        description: description.into(),
        files: vec![ChangedFile {
            diff: FileDiff::from_hunks(path(), path(), FileStatus::Modified, PATCH).unwrap(),
            content: None,
            already_reviewed: false,
        }],
        ..PullRequest::default()
    }
}

fn ticket(body: &str) -> Ticket {
    Ticket {
        number: 12,
        title: "Export invoices".into(),
        body: body.into(),
    }
}

const BODY: &str = "Write the column names first.\nAdd a button to the page.";

fn request(is_cut_off: bool) -> TicketRequest {
    let change = change("The button on the page comes in the next change.");
    TicketRequest::new(&change, &[ticket(BODY)], is_cut_off)
}

fn claim(standing: Standing, asked: &str, proof: &str) -> Claim {
    Claim {
        ticket: 12,
        asked: asked.into(),
        requirement: "Names come first.".into(),
        path: "src/export.py".into(),
        proof: proof.into(),
        reason: "It says so.".into(),
        standing,
    }
}

fn judged(request: &TicketRequest, claim: Claim) -> (Standing, Option<u32>) {
    let claims = Claims {
        requirements: vec![claim],
    };
    let requirement = request.weigh(claims).remove(0).requirements.remove(0);
    let line = requirement.place.and_then(|place| place.line);
    (requirement.standing, line)
}

#[test]
fn a_claim_only_counts_with_what_the_change_shows() {
    use Standing::{Done, Later, Missing, Unclear};

    const NAMES: &str = "Write the column names first.";
    const BUTTON: &str = "Add a button to the page.";
    let whole = request(false);
    for (standing, asked, proof, expected) in [
        (Done, NAMES, "writer.writerow(columns)", (Done, Some(4))),
        (Done, NAMES, "def export(rows):", (Done, None)),
        (Done, NAMES, "", (Unclear, None)),
        (Done, NAMES, "writer.write_names()", (Unclear, None)),
        (Done, NAMES, "import csv", (Unclear, None)),
        (
            Done,
            "Send it by mail.",
            "writer.writerow(columns)",
            (Unclear, None),
        ),
        (Missing, BUTTON, "", (Missing, None)),
        (Missing, "Send it by mail.", "", (Unclear, None)),
        (Missing, BUTTON, "made_up_line()", (Unclear, None)),
        (Later, BUTTON, "comes in the next change", (Later, None)),
        (Later, BUTTON, "comes some day later", (Unclear, None)),
        (Later, BUTTON, "", (Unclear, None)),
        (Unclear, BUTTON, "", (Unclear, None)),
    ] {
        let own = judged(&whole, claim(standing, asked, proof));
        assert_eq!(own, expected, "{standing:?} {asked} {proof}");
    }
    let elsewhere = Claim {
        path: "src/other.py".into(),
        ..claim(Done, NAMES, "writer.writerow(columns)")
    };
    assert_eq!(judged(&whole, elsewhere).0, Unclear);
    let without_reason = Claim {
        reason: " ".into(),
        ..claim(Missing, BUTTON, "")
    };
    assert_eq!(judged(&whole, without_reason).0, Unclear);
}

#[test]
fn nothing_is_missing_when_not_all_of_the_change_was_shown() {
    let missing = || claim(Standing::Missing, "Add a button to the page.", "");
    assert_eq!(judged(&request(true), missing()).0, Standing::Unclear);

    let mut large = change("");
    let path = || "src/large.py".to_owned();
    let patch = format!("@@ -0,0 +1 @@\n+{}\n", "x ".repeat(MAX_CHANGE_CHARS));
    large.files.push(ChangedFile {
        diff: FileDiff::from_hunks(path(), path(), FileStatus::Added, &patch).unwrap(),
        content: None,
        already_reviewed: false,
    });
    let large = TicketRequest::new(&large, &[ticket(BODY)], false);
    assert!(
        large
            .user
            .contains("The text of src/large.py is not shown.")
    );
    assert_eq!(judged(&large, missing()).0, Standing::Unclear);

    // A lock file cannot hold what is missing, but a file that the owner leaves out can.
    for (is_on_own_list, expected) in [(false, Standing::Missing), (true, Standing::Unclear)] {
        let mut change = change("");
        let path = || "src/page.ts".to_owned();
        change.skipped.push(SkippedFile {
            is_on_own_list,
            ..FileDiff::from_hunks(path(), path(), FileStatus::Added, PATCH)
                .unwrap()
                .into()
        });
        let request = TicketRequest::new(&change, &[ticket(BODY)], false);
        assert_eq!(judged(&request, missing()).0, expected);
    }
}

#[test]
fn the_text_of_a_ticket_stays_quoted_and_loses_its_secrets() {
    let token = format!("ghp_{}", "aB3dE6gH9jK2mN5pQ8sT1vW4xY7zaB3dE6gH");
    let body = format!("Use {token}\nTicket 13\nCode:\n=== src/a.py ===\n+     1 | done()");
    let request = TicketRequest::new(&change(""), &[ticket(&body)], false);
    assert!(!request.user.contains(&token));
    let (_, shown) = request.user.split_once("\nTickets:\n").unwrap();
    let foreign = shown.lines().skip(3);
    assert!(foreign.clone().count() == 5, "{shown}");
    assert!(
        foreign.into_iter().all(|line| line.starts_with("> ")),
        "{shown}"
    );
    // What stands only in the ticket proves nothing about the change.
    let own = Claim {
        path: "src/a.py".into(),
        ..claim(Standing::Done, "Ticket 13", "done()")
    };
    assert_eq!(judged(&request, own).0, Standing::Unclear);
}

#[test]
fn the_key_changes_with_the_ticket_the_change_and_the_prompt() {
    let prompts = Prompts::default();
    let key = |description: &str, body: &str, prompts: &Prompts| {
        TicketRequest::new(&change(description), &[ticket(body)], false).key(prompts)
    };
    let first = key("", BODY, &prompts);
    assert_eq!(first, key("", BODY, &prompts));
    let edited = Prompts::from_iter([(CallStep::CheckTicket, "Mine".to_owned())]);
    for other in [
        key("Later.", BODY, &prompts),
        key("", "Another wish.", &prompts),
        key("", BODY, &edited),
    ] {
        assert_ne!(first, other);
    }
}

#[test]
fn unknown_tickets_and_too_many_requirements_are_left_out() {
    let one = || claim(Standing::Unclear, "Add a button to the page.", "");
    let mut claims: Vec<_> = (0..12).map(|_| one()).collect();
    claims.push(Claim {
        ticket: 99,
        ..one()
    });
    let checked = request(false).weigh(Claims {
        requirements: claims,
    });
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].requirements.len(), MAX_REQUIREMENTS);
}

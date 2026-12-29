//! Compares a pull request with the issues that it closes, beside the rest of its review.
//!
//! Only issues of the same repository are read. Whoever sees the pull request sees those too, so
//! nothing can become known that way. The result changes neither the score nor the check, and what
//! goes wrong here never stops a review.

use knightsaber_core::diff::FileDiff;
use knightsaber_engine::answer::own_words;
use knightsaber_engine::ticket::{CheckedTicket, Requirement, Standing, Ticket, TicketRequest};
use knightsaber_engine::{ChangedFile, Crew, PullRequest, SkippedFile};
use knightsaber_github::{GitHubError, RepoClient, RepoName, closing_references};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use sqlx::types::Json;

use crate::markdown::{code, safe_line, shorten};
use crate::queue::Job;

const MAX_TICKETS: usize = 3;
/// Numbers that are looked up at most, because some can turn out to be no issues.
const MAX_LOOKED_UP: usize = 6;
const MAX_PATH_BYTES: usize = 200;
const MAX_TEXT_BYTES: usize = 1_000;

const UNREADABLE: &str = "GitHub did not give the linked issue";

/// How a review compared a change with its issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TicketCheck {
    /// Names what the model was told, to use its answer again. Empty when nothing was asked.
    key: String,
    /// Empty when there is a problem.
    pub tickets: Vec<CheckedTicket>,
    /// Why nothing was compared, to follow "because".
    pub problem: Option<String>,
}

impl TicketCheck {
    fn failed(key: String, problem: &str) -> Self {
        Self {
            key,
            tickets: Vec::new(),
            problem: Some(problem.to_owned()),
        }
    }
}

/// The pull request as it is now.
pub(crate) struct Subject {
    pub title: String,
    pub description: String,
    pub files: Vec<FileDiff>,
    /// Files that no model reads.
    pub skipped: Vec<SkippedFile>,
    /// GitHub lists only a part of the changed files.
    pub is_cut_off: bool,
}

/// Returns nothing when no issue is linked. Never fails.
pub(crate) async fn check(
    pool: &PgPool,
    job: &Job,
    repo: &RepoClient,
    crew: &Crew,
    subject: Subject,
) -> Option<TicketCheck> {
    let check = compare(pool, job, repo, crew, subject).await;
    // Kept at once, so that another attempt of the review does not pay for it again.
    if let Err(error) = store(pool, job, check.as_ref()).await {
        tracing::warn!(%error, "could not store how the change compares with its issues");
    }
    check
}

async fn compare(
    pool: &PgPool,
    job: &Job,
    repo: &RepoClient,
    crew: &Crew,
    subject: Subject,
) -> Option<TicketCheck> {
    let tickets = match read_tickets(job, repo, &subject.description).await {
        Ok(tickets) if tickets.is_empty() => return None,
        Ok(tickets) => tickets,
        Err(error) => {
            tracing::warn!(%error, "could not read the linked issues");
            return Some(TicketCheck::failed(String::new(), UNREADABLE));
        }
    };
    let is_cut_off = subject.is_cut_off;
    let request = TicketRequest::new(&pull_request(subject), &tickets, is_cut_off);
    let key = request.key(&crew.prompts);
    match answered(pool, job, &key).await {
        Ok(Some(known)) => return Some(known),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not look up an earlier comparison"),
    }
    Some(match request.ask(crew).await {
        Ok(tickets) => TicketCheck {
            key,
            tickets,
            problem: None,
        },
        Err(problem) => TicketCheck::failed(key, problem),
    })
}

fn pull_request(subject: Subject) -> PullRequest {
    let files = subject.files.into_iter().map(|diff| ChangedFile {
        diff,
        content: None,
        already_reviewed: false,
    });
    PullRequest {
        title: subject.title,
        description: subject.description,
        files: files.collect(),
        skipped: subject.skipped,
        ..PullRequest::default()
    }
}

/// Takes the issues that GitHub links, or else those that the description says it closes. GitHub
/// links none for a pull request that does not go to the default branch.
async fn read_tickets(
    job: &Job,
    repo: &RepoClient,
    description: &str,
) -> Result<Vec<Ticket>, GitHubError> {
    let mut numbers = repo
        .linked_issues(job.number)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "reading linked issues from the description instead");
            Vec::new()
        });
    if numbers.is_empty()
        && let Ok(name) = job.repo.parse::<RepoName>()
    {
        numbers = closing_references(&spoken(description), &name);
    }
    let mut tickets = Vec::new();
    for number in numbers.into_iter().take(MAX_LOOKED_UP) {
        if let Some(issue) = repo.issue(number).await? {
            tickets.push(Ticket {
                number: issue.number,
                title: issue.title,
                body: without_comments(&issue.body),
            });
        }
        if tickets.len() == MAX_TICKETS {
            break;
        }
    }
    Ok(tickets)
}

/// Leaves out code, quotes and hidden comments, in which GitHub links nothing.
fn spoken(description: &str) -> String {
    let text = own_words(&without_comments(description));
    // Code in a line ends with its paragraph.
    let paragraphs = text.split("\n\n").map(without_code);
    paragraphs.collect::<Vec<_>>().join("\n\n")
}

/// Puts a backtick in the place of `code` and ``code``. One that nothing closes is only a character.
fn without_code(paragraph: &str) -> String {
    let mut rest = paragraph;
    let mut shown = String::with_capacity(rest.len());
    while let Some((before, ticks, after)) = next_ticks(rest) {
        shown.push_str(before);
        shown.push_str(" ` ");
        let mut inside = after;
        rest = loop {
            match next_ticks(inside) {
                Some((_, closing, behind)) if closing == ticks => break behind,
                Some((_, _, behind)) => inside = behind,
                None => break after,
            }
        };
    }
    shown.push_str(rest);
    shown
}

/// Returns what stands before the next backticks, how many there are, and what follows them.
fn next_ticks(text: &str) -> Option<(&str, usize, &str)> {
    let (before, from) = text.split_at(text.find('`')?);
    let after = from.trim_start_matches('`');
    Some((before, from.len() - after.len(), after))
}

/// Leaves out what GitHub hides, such as the hints of a template.
fn without_comments(text: &str) -> String {
    let mut rest = text;
    let mut shown = String::with_capacity(text.len());
    while let Some((before, after)) = rest.split_once("<!--") {
        shown.push_str(before);
        rest = after.split_once("-->").map_or("", |(_, after)| after);
    }
    shown.push_str(rest);
    shown
}

/// Finds what a model said to the same question about this pull request.
async fn answered(pool: &PgPool, job: &Job, key: &str) -> sqlx::Result<Option<TicketCheck>> {
    let known: Option<Json<TicketCheck>> = sqlx::query_scalar(
        "SELECT tickets FROM reviews
         WHERE repo_id = $1 AND number = $2 AND tickets ->> 'key' = $3
           AND tickets ->> 'problem' IS NULL
         LIMIT 1",
    )
    .bind(job.repo_id)
    .bind(job.number)
    .bind(key)
    .fetch_optional(pool)
    .await?;
    Ok(known.map(|Json(known)| known))
}

async fn store(pool: &PgPool, job: &Job, check: Option<&TicketCheck>) -> sqlx::Result<()> {
    sqlx::query("UPDATE reviews SET tickets = $3 WHERE id = $1 AND claim = $2")
        .bind(job.id)
        .bind(job.claim)
        .bind(check.map(Json))
        .execute(pool)
        .await?;
    Ok(())
}

pub(crate) const fn standing(standing: Standing) -> &'static str {
    match standing {
        Standing::Done => "Done",
        Standing::Missing => "Missing",
        Standing::Later => "Left for later",
        Standing::Unclear => "Cannot be told",
    }
}

/// Like `Ticket #12: 3 done, 1 missing, 1 cannot be told`.
pub(crate) fn headline(ticket: &CheckedTicket) -> String {
    let counted = [
        (Standing::Done, "done"),
        (Standing::Missing, "missing"),
        (Standing::Later, "left for later"),
        (Standing::Unclear, "cannot be told"),
    ]
    .into_iter()
    .filter_map(|(standing, name)| {
        let own = ticket.requirements.iter();
        let count = own.filter(|own| own.standing == standing).count();
        (count > 0).then(|| format!("{count} {name}"))
    });
    let counted: Vec<_> = counted.collect();
    let counted = if counted.is_empty() {
        "nothing exact to compare".to_owned()
    } else {
        counted.join(", ")
    };
    format!("Ticket #{}: {counted}", ticket.number)
}

/// The requirements as entries of a list in a comment.
pub(crate) fn list_items(ticket: &CheckedTicket) -> Vec<String> {
    if ticket.requirements.is_empty() {
        return vec!["The issue does not say exactly what has to change.".to_owned()];
    }
    ticket.requirements.iter().map(list_item).collect()
}

fn list_item(requirement: &Requirement) -> String {
    let name = standing(requirement.standing);
    let mut item = format!(
        "\n- **{name}** · {}",
        safe_line(&requirement.text, MAX_TEXT_BYTES)
    );
    if let Some(place) = place(requirement) {
        item.push(' ');
        item.push_str(&code(&place));
    }
    if !requirement.reason.is_empty() {
        item.push_str("<br>");
        item.push_str(&safe_line(&requirement.reason, MAX_TEXT_BYTES));
    }
    item
}

/// Like `src/till.py:4`.
pub(crate) fn place(requirement: &Requirement) -> Option<String> {
    let place = requirement.place.as_ref()?;
    let path = shorten(&place.path, MAX_PATH_BYTES);
    Some(match place.line {
        Some(line) => format!("{path}:{line}"),
        None => path,
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::markdown::test_util::{hostile_text, read};
    use knightsaber_engine::ticket::Place;

    fn ticket(standings: &[Standing], text: &str) -> CheckedTicket {
        let requirements = standings.iter().map(|standing| Requirement {
            text: text.to_owned(),
            standing: *standing,
            reason: text.to_owned(),
            place: Some(Place {
                path: text.to_owned(),
                line: Some(4),
            }),
        });
        CheckedTicket {
            number: 12,
            title: "Export".into(),
            requirements: requirements.collect(),
        }
    }

    #[test]
    fn the_headline_counts_only_what_is_there() {
        use Standing::{Done, Later, Missing, Unclear};

        for (standings, expected) in [
            (
                &[Unclear, Done, Missing, Done][..],
                "2 done, 1 missing, 1 cannot be told",
            ),
            (&[Later], "1 left for later"),
            (&[], "nothing exact to compare"),
        ] {
            let headline = headline(&ticket(standings, "x"));
            assert_eq!(headline, format!("Ticket #12: {expected}"));
        }
    }

    #[test]
    fn hidden_text_and_code_link_nothing() {
        let name = "acme/web".parse().unwrap();
        let text = "<!-- Closes #1 -->Fixes #2\n> Closes #3\n```\nCloses #4\n```\n\
                    Write `Closes #5` for it. Closes #6 <!-- Closes #7";
        assert_eq!(closing_references(&spoken(text), &name), [2, 6]);
        let text = "Handle the ` key. Closes #1\n\nWrite ``Closes `#2` `` or ``Closes #3``.\n\n\
                    One ` more. Closes #4";
        assert_eq!(closing_references(&spoken(text), &name), [1, 4]);
    }

    proptest! {
        #[test]
        fn hostile_requirements_reach_nobody(text in hostile_text()) {
            let items = list_items(&ticket(&[Standing::Done, Standing::Missing], &text));
            let shown = read(&items.concat());
            shown.assert_reaches_nobody();
            prop_assert!(shown.links.is_empty() && shown.blocks.is_empty());
        }
    }
}

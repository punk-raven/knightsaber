//! Compares a change with what its tickets ask for.
//!
//! A model says what a ticket asks for and where the change does it. A claim only counts when the
//! code finds the quoted words and lines again. The result informs people and decides nothing.

pub(crate) mod prompt;
#[cfg(test)]
mod tests;

use std::fmt::Write;

use knightsaber_core::diff::LineKind;
use knightsaber_llm::{CallStep, LlmError, Prompt, Purpose};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use self::prompt::CHECK_TICKET;
use crate::batch::{Batch, plan};
use crate::crew::Crew;
use crate::docs::{EDITED_PROMPT, NO_ANSWER, NO_MODEL, NO_MONEY};
use crate::knowledge::is_limit;
use crate::prompt::user_prompt;
use crate::prompts::Prompts;
use crate::redact::{Syntax, hide_tokens, show_line, show_lines};
use crate::review::{PullRequest, file_list};
use crate::vet::{is_long, is_shown, squash};

const MAX_REQUIREMENTS: usize = 8;
const MAX_TITLE_CHARS: usize = 300;
const MAX_BODY_CHARS: usize = 8_000;
const MAX_CHANGE_CHARS: usize = 120_000;
const MAX_PROOF_LINES: usize = 8;
const MAX_SENTENCE_CHARS: usize = 300;
const MAX_OUTPUT_TOKENS: u32 = 16_000;

const NOT_WHOLE: &str = "Only a part of the change could be looked at.";
const NOT_PROVEN: &str = "The change does not show this clearly.";

/// An issue as people wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub number: i64,
    pub title: String,
    pub body: String,
}

/// How the change stands to one requirement.
// Without doc comments on the names, for the same reason as in `Harm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Done,
    Missing,
    Later,
    Unclear,
}

/// A changed line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub path: String,
    /// Missing for a line that was removed.
    pub line: Option<u32>,
}

/// The texts come from a model and can hold any Markdown, but no secrets and only one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub text: String,
    pub standing: Standing,
    pub reason: String,
    pub place: Option<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedTicket {
    pub number: i64,
    pub title: String,
    /// Empty when the ticket asks for nothing exact.
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Claims {
    requirements: Vec<Claim>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Claim {
    /// The number of the ticket.
    ticket: i64,
    /// The words of the ticket that ask for it, copied exactly.
    asked: String,
    requirement: String,
    /// The file that shows it, or nothing.
    path: String,
    /// The lines or words that decide it, copied exactly.
    proof: String,
    /// What decides it, in one short sentence.
    reason: String,
    standing: Standing,
}

struct ShownTicket {
    number: i64,
    title: String,
    /// All that was shown of it, squashed.
    text: String,
}

struct ShownLine {
    path: String,
    /// The path as the model saw it.
    shown_path: String,
    number: Option<u32>,
    is_changed: bool,
    /// Squashed.
    text: String,
}

/// The question about the tickets of one pull request.
pub struct TicketRequest {
    user: String,
    tickets: Vec<ShownTicket>,
    lines: Vec<ShownLine>,
    /// The title and the description, squashed.
    description: String,
    /// The model sees every changed line that a review reads.
    is_whole: bool,
}

impl TicketRequest {
    /// `is_cut_off` tells that the pull request has more files than are listed.
    #[must_use]
    pub fn new(pull_request: &PullRequest, tickets: &[Ticket], is_cut_off: bool) -> Self {
        let mut plan = plan(&pull_request.files, MAX_CHANGE_CHARS, 1);
        let shown = plan.batches.pop().unwrap_or_default();
        // What the ticket asks for can be in there.
        let mut skipped = pull_request.skipped.iter();
        let has_own_gap = skipped.any(|file| file.is_on_own_list);
        let mut changes = format!("All changed files:\n{}", file_list(pull_request));
        for left_out in &plan.not_reviewed {
            let path = show_line(&left_out.path);
            let _ = writeln!(changes, "The text of {path} is not shown.");
        }
        if is_cut_off {
            changes.push_str("There are more files that are not listed.\n");
        }
        let _ = write!(changes, "\nCode:\n{}", shown.text);
        let mut user = user_prompt(pull_request, "", &changes, "");
        user.push_str("\nTickets:\n");
        let tickets = tickets.iter();
        let tickets = tickets
            .map(|ticket| show_ticket(&mut user, ticket))
            .collect();
        let description = show_lines(pull_request.description.lines(), Syntax::Text).join("\n");
        Self {
            user: hide_tokens(&user).into_owned(),
            tickets,
            lines: lines_of(&shown),
            description: squash(&hide_tokens(&format!(
                "{}\n{description}",
                show_line(&pull_request.title)
            ))),
            is_whole: plan.not_reviewed.is_empty() && !is_cut_off && !has_own_gap,
        }
    }

    /// Stays the same for as long as the model would be told the same.
    #[must_use]
    pub fn key(&self, prompts: &Prompts) -> String {
        let mut hash = Sha256::new();
        hash.update(prompts.system(&CHECK_TICKET));
        hash.update([0]);
        hash.update(&self.user);
        hex::encode(hash.finalize())
    }

    /// Returns the tickets in the order they were given, or says why there is no answer.
    pub async fn ask(&self, crew: &Crew) -> Result<Vec<CheckedTicket>, &'static str> {
        let answer = crew
            .model(CallStep::CheckTicket)
            .complete::<Claims>(&Prompt {
                purpose: Purpose::of(CallStep::CheckTicket),
                system: &crew.prompts.system(&CHECK_TICKET),
                user: &self.user,
                max_output_tokens: MAX_OUTPUT_TOKENS,
            })
            .await;
        match answer {
            Ok(answer) => Ok(self.weigh(answer.output)),
            Err(error) => {
                tracing::warn!(%error, "going on without comparing the change with its tickets");
                Err(match &error {
                    error if is_limit(error) => NO_MONEY,
                    LlmError::NoGateway => NO_MODEL,
                    error if crew.prompts.may_explain(CallStep::CheckTicket, error) => {
                        EDITED_PROMPT
                    }
                    _ => NO_ANSWER,
                })
            }
        }
    }

    fn weigh(&self, claims: Claims) -> Vec<CheckedTicket> {
        let tickets = self.tickets.iter().map(|ticket| CheckedTicket {
            number: ticket.number,
            title: ticket.title.clone(),
            requirements: Vec::new(),
        });
        let mut checked: Vec<_> = tickets.collect();
        for claim in claims.requirements {
            let at = |ticket: &ShownTicket| ticket.number == claim.ticket;
            let Some(at) = self.tickets.iter().position(at) else {
                continue;
            };
            let requirements = &mut checked[at].requirements;
            if requirements.len() < MAX_REQUIREMENTS {
                requirements.extend(self.judge(&self.tickets[at], &claim));
            }
        }
        checked
    }

    /// Keeps what a claim says only when what it quotes was shown.
    fn judge(&self, ticket: &ShownTicket, claim: &Claim) -> Option<Requirement> {
        let text = sentence(&claim.requirement);
        if text.is_empty() {
            return None;
        }
        let reason = sentence(&claim.reason);
        let place = self.find(&claim.path, &claim.proof);
        let is_proven = is_shown(&claim.asked, &ticket.text)
            && match claim.standing {
                Standing::Done => place.is_some(),
                Standing::Missing => {
                    let has_no_proof = squash(&claim.proof).is_empty();
                    self.is_whole && !reason.is_empty() && (has_no_proof || place.is_some())
                }
                Standing::Later => {
                    is_long(&squash(&claim.proof)) && is_shown(&claim.proof, &self.description)
                }
                Standing::Unclear => true,
            };
        let (standing, reason) = if is_proven {
            (claim.standing, reason)
        } else if claim.standing == Standing::Missing && !self.is_whole {
            (Standing::Unclear, NOT_WHOLE.to_owned())
        } else {
            (Standing::Unclear, NOT_PROVEN.to_owned())
        };
        let has_place = matches!(standing, Standing::Done | Standing::Missing);
        Some(Requirement {
            text,
            standing,
            reason,
            place: place.filter(|_| has_place),
        })
    }

    /// Finds the first changed line of a quote. Returns `None` when one of its lines was not shown
    /// in this file, or when none of them was changed.
    fn find(&self, path: &str, quote: &str) -> Option<Place> {
        let own = self.lines.iter().filter(|line| line.shown_path == path);
        let quoted: Vec<String> = quote
            .lines()
            .map(squash)
            .filter(|line| !line.is_empty())
            .collect();
        if quoted.len() > MAX_PROOF_LINES {
            return None;
        }
        let mut place = None;
        for wanted in &quoted {
            let is_same = |line: &&ShownLine| {
                line.text == *wanted || (is_long(wanted) && line.text.contains(wanted))
            };
            let mut same = own.clone().filter(is_same).peekable();
            same.peek()?;
            place = place.or_else(|| same.find(|line| line.is_changed && is_long(wanted)));
        }
        place.map(|line| Place {
            path: line.path.clone(),
            line: line.number,
        })
    }
}

fn show_ticket(user: &mut String, ticket: &Ticket) -> ShownTicket {
    let title = cut(&show_line(ticket.title.trim()), MAX_TITLE_CHARS).to_owned();
    // Cut only afterwards, so that no half of a secret is left at the end.
    let whole = show_lines(ticket.body.lines(), Syntax::Text).join("\n");
    let body = cut(&whole, MAX_BODY_CHARS);
    let _ = writeln!(user, "\nTicket {}\nTitle: {title}", ticket.number);
    // Quoted, so that no line of it can pass for something else.
    for line in body.lines() {
        let _ = writeln!(user, "> {line}");
    }
    if body.len() < whole.len() {
        user.push_str("The rest of this ticket is not shown.\n");
    }
    ShownTicket {
        number: ticket.number,
        text: squash(&hide_tokens(&format!("{title}\n{body}"))),
        title,
    }
}

fn lines_of(shown: &Batch<'_>) -> Vec<ShownLine> {
    let files = shown.files.iter().flat_map(|file| {
        let path = &file.diff.path;
        let shown_path = show_line(path);
        let lines: Vec<_> = file
            .diff
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .collect();
        let texts = lines.iter().map(|line| line.text.as_str());
        let texts = show_lines(texts, Syntax::of(path));
        let lines = lines.into_iter().zip(texts);
        let lines = lines.map(move |(line, text)| ShownLine {
            path: path.clone(),
            shown_path: shown_path.clone(),
            number: line.new_line,
            is_changed: line.kind != LineKind::Context,
            text: squash(&text),
        });
        lines.collect::<Vec<_>>()
    });
    files.collect()
}

/// Puts a text of the model on one line. No secret may come back in it.
fn sentence(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    cut(&show_line(&words.join(" ")), MAX_SENTENCE_CHARS).to_owned()
}

fn cut(text: &str, max_chars: usize) -> &str {
    let end = text.char_indices().nth(max_chars);
    end.map_or(text, |(end, _)| &text[..end])
}

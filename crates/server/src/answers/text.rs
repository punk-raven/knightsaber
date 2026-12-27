//! What an answer says on GitHub. A model writes only the reason. What happens to the finding is
//! said by fixed sentences, so that no comment can make it promise anything.

use std::fmt::Write;

use knightsaber_engine::answer::Proof;
use knightsaber_github::CommentId;

use super::Verdict;
use super::decisions::DecisionKind;
use crate::art::Picture;
use crate::look::Look;
use crate::markdown::{code, code_block, safe};

/// The only thing that somebody without write access is ever told.
pub(crate) const NO_ACCESS: &str = "I only answer people with write access to this repository.";
/// Ends every answer with the newest comment that it covers. It must differ from the end of a
/// comment about a finding, because those are marked as outdated later.
const MARKER: &str = "\n\n<!-- ai-review-answer:";
/// Stands in the marker of a text that answers nothing yet.
const NOTHING: CommentId = CommentId(0);

/// Everything that the text depends on.
#[derive(Debug, Default)]
pub(super) struct Facts<'a> {
    /// What the model says.
    pub reason: &'a str,
    pub proof: Option<&'a Proof>,
    /// The line where the finding is now.
    pub line: u32,
    pub head_sha: &'a str,
    /// What was decided before and still counts.
    pub decided: Option<DecisionKind>,
    /// Whether a person may set the finding aside.
    pub can_set_aside: bool,
}

/// Writes the answer without its marker, as it is kept for the panel too.
pub(super) fn write(verdict: Verdict, facts: &Facts<'_>, look: &Look) -> String {
    let commit = code(facts.head_sha.get(..7).unwrap_or(facts.head_sha));
    let reason = safe(facts.reason);
    let (picture, text) = match verdict {
        Verdict::Explained => (explained(facts), with_state(&reason, facts)),
        Verdict::Stands => (still(facts), with_state(&reason, facts)),
        Verdict::Wrong => {
            let text = format!(
                "You are right, thank you. {reason}{}\n\nI dropped this finding. It will not come \
                 back in this pull request while this code stays the same.",
                quote(facts.proof)
            );
            let line = (
                Picture::AnswerWrong,
                "Answer: Dropped. The finding was wrong",
            );
            (Some(line), text)
        }
        Verdict::Fixed => {
            let text = format!(
                "Yes, this is fixed in {commit}. {reason}{}",
                quote(facts.proof)
            );
            let line = (
                Picture::AnswerFixed,
                "Answer: Fixed. Checked in the newest commit",
            );
            (Some(line), text.trim_end().to_owned())
        }
        Verdict::Unchanged => {
            let line = (
                Picture::AnswerUnchanged,
                "Answer: Not fixed yet. This line has not changed",
            );
            let text = format!(
                "I do not see it yet. Line {} is the same in the newest commit {commit}. Did you \
                 push?",
                facts.line
            );
            (Some(line), text)
        }
        Verdict::SetAside => {
            let line = (
                Picture::AnswerAside,
                "Answer: Set aside. A person decided this",
            );
            let text = "Set aside, as you decided. I will not bring it up again in this pull \
                        request. The summary lists it under \"Set aside\" with your name.";
            (Some(line), text.to_owned())
        }
        Verdict::Reopened => (None, "This finding counts again.".to_owned()),
        Verdict::IsOpen => (None, "This finding is open already.".to_owned()),
        Verdict::Secret => {
            let text = "A leaked secret stays on the list. Replace it with a new one and remove it \
                        from the code, because everybody who can read the repository can use it.";
            (still(facts), text.to_owned())
        }
        Verdict::Scanned => {
            let text = "A scanner found this and looks again at every push. The finding goes away \
                        once the scanner no longer finds it.";
            (still(facts), with_state(text, facts))
        }
        Verdict::NoAccess => (None, NO_ACCESS.to_owned()),
        Verdict::ThreadLimit => {
            let text = "I have answered enough here. A person decides from now on. \"won't fix\" and \
                        \"reopen\" still work.";
            (None, text.to_owned())
        }
        Verdict::PullLimit => {
            let text = "I have reached the limit for answers in this pull request today. A person \
                        decides from now on. \"won't fix\" and \"reopen\" still work.";
            (None, text.to_owned())
        }
        Verdict::NotForMe => (None, String::new()),
    };
    match picture {
        Some((picture, alt)) => format!("{}\n\n{text}", look.banner(picture, alt)),
        None => text,
    }
}

/// Said once in a pull request, while the answer waits for money.
pub(super) const WAITS: &str = "This server has reached its spending limit. I answer once it is \
                                reset. \"won't fix\" and \"reopen\" work right away.";

pub(super) fn with_marker(text: &str, newest: Option<CommentId>) -> String {
    format!("{text}{MARKER}{} -->", newest.unwrap_or(NOTHING).0)
}

/// Returns the newest comment that one of our own texts answers.
pub(super) fn answered_by(body: &str) -> Option<CommentId> {
    // GitHub may trim the end of a comment.
    let (_, end) = body.rsplit_once(MARKER)?;
    let id = end.trim_end().strip_suffix(" -->")?.parse().ok()?;
    Some(CommentId(id)).filter(|id| *id != NOTHING)
}

/// What a comment says to people, without the line at its top and without our marker.
pub(crate) fn plain(body: &str) -> &str {
    let text = body.rsplit_once(MARKER).map_or(body, |(text, _)| text);
    let (first, rest) = text.split_once("\n\n").unwrap_or((text, ""));
    let is_line = ["<picture>", "**Answer: "]
        .iter()
        .any(|start| first.starts_with(start));
    if is_line { rest } else { text }
}

type Line = (Picture, &'static str);

/// The pictures say that the finding stays open, which is not true after a decision.
fn explained(facts: &Facts<'_>) -> Option<Line> {
    let line = (Picture::AnswerExplained, "Answer: Stays open. Here is why");
    facts.decided.is_none().then_some(line)
}

fn still(facts: &Facts<'_>) -> Option<Line> {
    let line = (
        Picture::AnswerStill,
        "Answer: Stays open. The code still shows it",
    );
    facts.decided.is_none().then_some(line)
}

fn with_state(reason: &str, facts: &Facts<'_>) -> String {
    let state = match facts.decided {
        None if facts.can_set_aside => {
            "The finding stays open. If this is fine for you, answer \"won't fix\"."
        }
        None => "The finding stays open.",
        Some(DecisionKind::SetAside) => {
            "The finding stays set aside. Answer \"reopen\" to make it count again."
        }
        Some(DecisionKind::Wrong | DecisionKind::Fixed) => {
            "The finding stays off the list. Answer \"reopen\" to make it count again."
        }
    };
    format!("{reason}\n\n{state}").trim_start().to_owned()
}

fn quote(proof: Option<&Proof>) -> String {
    let mut text = String::new();
    if let Some(Proof {
        path,
        line,
        code: own,
    }) = proof
    {
        let _ = write!(
            text,
            "\n\n{} line {line}:\n{}",
            code(path),
            code_block("", own)
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::look::test_util::with_address;
    use crate::markdown::test_util::{hostile_text, read};
    use crate::publish::COMMENT_MARKER;

    #[test]
    fn every_verdict_reads_well() {
        for verdict in Verdict::ALL.iter().copied() {
            let facts = Facts {
                reason: "The code says so.",
                line: 4,
                head_sha: "8f475d9aaaa",
                ..Facts::default()
            };
            let body = write(verdict, &facts, &Look::default());
            let shown = read(&body);
            assert!(shown.pictures.len() <= 1, "{body}");
            for (file, text) in &shown.pictures {
                assert!(file.starts_with("answer-"), "{body}");
                assert!(text.starts_with("Answer: "), "{body}");
            }
            assert_eq!(shown, read(&write(verdict, &facts, &with_address())));
        }
    }

    #[test]
    fn an_answer_is_recognized_and_is_no_finding() {
        let body = with_marker("Text", Some(CommentId(41)));
        assert_eq!(answered_by(&body), Some(CommentId(41)));
        assert_eq!(answered_by(&with_marker("Text", None)), None);
        assert!(!body.ends_with(COMMENT_MARKER));
    }

    proptest! {
        #[test]
        fn a_model_can_neither_reach_anybody_nor_forge_a_marker(reason in hostile_text()) {
            let facts = Facts { reason: &reason, ..Facts::default() };
            let text = write(Verdict::Explained, &facts, &with_address());
            read(&text).assert_reaches_nobody();
            prop_assert_eq!(answered_by(&text), None);
        }
    }
}

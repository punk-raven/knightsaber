//! What a model may answer, and what of it counts.

use schemars::JsonSchema;
use serde::Deserialize;

use super::shown::ShownCode;
use super::{Answer, Lesson, Outcome, Talk, own_words};
use crate::redact::{hide_tokens, show_line};
use crate::vet::squash;

const MAX_REPLY_CHARS: usize = 600;
pub(crate) const MAX_LESSON_CHARS: usize = 200;
/// Fewer letters than this can stand in any comment by chance.
const MIN_WISH_CHARS: usize = 4;

// Without doc comments on the names, for the same reason as in `Harm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Question,
    Objection,
    SaysFixed,
    SetAside,
    Reopen,
    NotForMe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Ruling {
    Stands,
    Wrong,
    Fixed,
    Unclear,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    kind: Kind,
    /// The words of the newest comment that set the finding aside or bring it back.
    wish: String,
    ruling: Ruling,
    /// The shown lines that decide it, copied exactly.
    proof: String,
    /// The answer to the person.
    reply: String,
    lesson: Option<String>,
    /// The number of an earlier lesson that says the same.
    same_lesson_as: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verdict {
    Holds,
    Fails,
    Unclear,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Second {
    /// The shown lines that decide it, copied exactly.
    pub proof: String,
    /// What decides it, in one short sentence.
    pub reason: String,
    pub verdict: Verdict,
}

impl Draft {
    /// Decides what the answer leads to. Whether a finding was wrong or is fixed still needs a
    /// second look.
    pub fn weigh(self, talk: &Talk<'_>, code: &ShownCode) -> Answer {
        let proof = code.find(&self.proof, talk);
        let is_wished = is_wished(&self.wish, talk.newest());
        let outcome = match (self.kind, self.ruling) {
            (Kind::NotForMe, _) => Outcome::NotForMe,
            (Kind::SetAside, _) if is_wished => Outcome::SetAside,
            (Kind::Reopen, _) if is_wished => Outcome::Reopened,
            // Only an objection or a fix can end a finding. A question never does.
            (Kind::Objection | Kind::SaysFixed, Ruling::Wrong) => Outcome::Wrong,
            (Kind::Objection | Kind::SaysFixed, Ruling::Fixed) => Outcome::Fixed,
            (Kind::Question, _) => Outcome::Explained,
            _ => Outcome::Stands,
        };
        let gives_reason = matches!(self.kind, Kind::Objection | Kind::SetAside);
        let lessons = talk.lessons.len();
        let lesson = self.lesson.as_deref().map(show_line).and_then(|lesson| {
            let text: String = lesson.trim().chars().take(MAX_LESSON_CHARS).collect();
            let same_as = self.same_lesson_as.and_then(|number| number.checked_sub(1));
            (gives_reason && !text.is_empty()).then_some(Lesson {
                text,
                same_as: same_as.filter(|at| *at < lessons),
            })
        });
        Answer {
            outcome,
            text: shorten(&self.reply),
            proof,
            lesson,
        }
    }
}

/// Whether these words stand in the comment itself, and not only in what it quotes.
fn is_wished(wish: &str, comment: &str) -> bool {
    let wish = squash(wish).to_lowercase();
    let own = squash(&own_words(comment)).to_lowercase();
    wish.chars().count() >= MIN_WISH_CHARS && own.contains(&wish)
}

/// Neither Postgres nor GitHub accepts a NUL, and no secret may come back.
pub(super) fn shorten(text: &str) -> String {
    let text = hide_tokens(text.trim()).replace('\0', "");
    if text.chars().count() <= MAX_REPLY_CHARS {
        return text;
    }
    let cut: String = text.chars().take(MAX_REPLY_CHARS).collect();
    let end = cut.rfind(". ").map_or(cut.len(), |at| at + 1);
    cut[..end].to_owned()
}

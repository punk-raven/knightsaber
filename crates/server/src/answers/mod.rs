//! Answers replies to findings, and keeps what people decide in them.

mod decisions;
mod elsewhere;
mod lessons;
mod merged;
mod store;
mod text;
mod triage;
mod worker;

pub(crate) use decisions::{Decision, DecisionKind, Decisions, reopen};
pub(crate) use elsewhere::settled_elsewhere;
pub(crate) use lessons::{Lessons, Place, Suggestion};
pub(crate) use merged::CommentLearner;
pub(crate) use store::{AnswerStatus, Answers, Reply, StoredAnswer, Trial};
pub(crate) use text::plain;
pub(crate) use worker::Answerer;

macro_rules! verdicts {
    ($($(#[$note:meta])* $verdict:ident,)+) => {
        /// What came of a comment.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
        #[sqlx(type_name = "text", rename_all = "snake_case")]
        pub(crate) enum Verdict {
            $($(#[$note])* $verdict,)+
        }

        #[cfg(test)]
        impl Verdict {
            const ALL: &[Self] = &[$(Self::$verdict,)+];
        }
    };
}

verdicts! {
    Explained,
    /// The code still shows the problem.
    Stands,
    Wrong,
    Fixed,
    /// Somebody said that it is fixed, but the lines are the same.
    Unchanged,
    SetAside,
    Reopened,
    /// Nothing was decided that could be undone.
    IsOpen,
    /// Nobody can talk a leaked secret away.
    Secret,
    /// Only the scanner itself can tell that something is gone.
    Scanned,
    NoAccess,
    ThreadLimit,
    PullLimit,
    NotForMe,
}

impl Verdict {
    /// What it does to the finding. `None` leaves everything as it is.
    pub fn decision(self) -> Option<DecisionKind> {
        match self {
            Self::Wrong => Some(DecisionKind::Wrong),
            Self::Fixed => Some(DecisionKind::Fixed),
            Self::SetAside => Some(DecisionKind::SetAside),
            _ => None,
        }
    }
}

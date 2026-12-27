//! Proofs: a pull request is tried in the real app, the old version against the new one.
//!
//! The app and the browser run in a GitHub Actions workflow of the repository. This server plans
//! what to try, starts and follows the workflow, judges what comes back and reports it. Nothing that
//! comes from a workflow is ever run or trusted here.

mod automatic;
mod budget;
mod comment;
mod own;
mod runner;
mod store;
mod worker;

use anyhow::Result;
use aws_lc_rs::rand;

pub(crate) use automatic::AutomaticProofs;
pub(crate) use comment::{ci_row, clock, short, word};
pub(crate) use own::{MAX_TEXT_CHARS, PROOF, ProofDraft, ProofField, StoredOwn};
pub(crate) use runner::RunnerChoice;
pub(crate) use store::{Proof, ProofRequest, ProofRow, ProofSettings, ProofStatus, ProofStore};
pub(crate) use worker::Prover;

/// Each has to stand alone on a line, like the command for a review.
const COMMANDS: [&str; 3] = ["/prove", "/proof", "prove it"];

pub(crate) fn asks_for_proof(comment: &str) -> bool {
    comment.lines().any(|line| {
        let line = line.trim().trim_end_matches(['.', '!']).to_lowercase();
        COMMANDS.contains(&line.as_str())
    })
}

/// 32 random bytes that nobody can guess.
fn secret() -> Result<String> {
    let mut bytes = [0_u8; 32];
    rand::fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_to_stand_alone_on_a_line() {
        for asks in [
            "/prove",
            "Prove it!",
            "Nice.\r\n\r\n prove it. \r\nThanks",
            "/proof",
        ] {
            assert!(asks_for_proof(asks), "{asks:?}");
        }
        for says_nothing in [
            "",
            "Can you prove it",
            "> prove it",
            "`/prove`",
            "/prove now",
        ] {
            assert!(!asks_for_proof(says_nothing), "{says_nothing:?}");
        }
    }
}

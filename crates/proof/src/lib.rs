//! Tries a pull request in the real app: plans what to test, reads what a runner saw, and judges.
//!
//! Nothing here starts an app or a browser. The runner does that, and all that it sends back counts
//! as written by the author of the pull request. The program decides from the evidence whether a
//! claim is proven. A model can plan, and it can take a "proven" away, but never give one.

mod clean;
mod doubt;
mod evidence;
mod guide;
mod judge;
mod plan;
mod preview;
mod script;
mod setup;
mod wire;

pub use clean::clean_line;
pub use doubt::doubt;
pub use evidence::{Evidence, Expected, MAX_ARCHIVE_BYTES, Refused, SHOT_SIZE, file_name};
pub use guide::{AppSettings, Guide, GuideError};
pub use judge::{Counts, Judged, Outcome, ProofResult, Verdict, judge};
pub use plan::{Gap, MAX_OWN, OwnProof, Plan, Request, plan, plan_own, repair};
pub use preview::{Clip, Tone, preview};
pub use script::{Check, Item, Kind, Own, Role, Step};
pub use setup::open_setup;
/// What the steps of a proof tell their models, in the order in which they are asked.
#[must_use]
pub fn default_prompts() -> [&'static knightsaber_engine::DefaultPrompt; 3] {
    [&plan::PLAN, &plan::REPAIR, &doubt::DOUBT]
}

pub use wire::{
    Attempt, FORMAT, Moment, Order, OrderTooLarge, Problem, Report, Side, SideReport, Stop,
};

#[cfg(test)]
mod tests {
    use knightsaber_engine::{Prompts, says_text_is_data};
    use sha2::{Digest, Sha256};

    use super::*;

    /// Whoever changes one of these texts on purpose changes its hash here.
    #[test]
    fn a_prompt_that_nobody_edited_is_the_same_to_the_byte() {
        let hashes = default_prompts().map(|prompt| {
            assert!(says_text_is_data(prompt.text));
            assert_eq!(prompt.text.trim(), prompt.text);
            hex::encode(Sha256::digest(Prompts::default().system(prompt)))
        });
        assert_eq!(
            hashes,
            [
                "04f0f9bcd1d05fe2133004e14340e4588b5d0ecd62b94b33e9ff1ae8ae10714d",
                "5bc8538a33f6e382d3f50707436512f71604b513e04ea2c5ef3a88556dc59090",
                "926752306f653425fb08f75b0ab0cb1bc15171a973659a8cde0cceaa51ab626a",
            ]
        );
    }
}

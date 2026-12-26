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
mod wire;

pub use clean::clean_line;
pub use doubt::doubt;
pub use evidence::{Evidence, Expected, MAX_ARCHIVE_BYTES, Refused, SHOT_SIZE, file_name};
pub use guide::{AppSettings, Guide, GuideError};
pub use judge::{Counts, Judged, Outcome, ProofResult, Verdict, judge};
pub use plan::{Gap, Plan, Request, plan, repair};
pub use preview::{Clip, Tone, preview};
pub use script::{Check, Item, Kind, Role, Step};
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
    use knightsaber_engine::Prompts;
    use sha2::{Digest, Sha256};

    use super::*;

    /// Whoever changes one of these texts on purpose changes its hash here.
    #[test]
    fn a_prompt_that_nobody_edited_is_the_same_to_the_byte() {
        let hashes = default_prompts().map(|prompt| {
            let saved = Prompts::from_iter([(prompt.step, prompt.guidance())]);
            let system = Prompts::default().system(prompt);
            assert_eq!(saved.system(prompt), system);
            let last = prompt.fixed();
            assert!(last.rsplit("\n\n").next().unwrap().contains("data"));
            hex::encode(Sha256::digest(system))
        });
        assert_eq!(
            hashes,
            [
                "4705df863f59ceb4b8b6953e5c751f465e6481c039582a3ed7552674a17986be",
                "5bc8538a33f6e382d3f50707436512f71604b513e04ea2c5ef3a88556dc59090",
                "926752306f653425fb08f75b0ab0cb1bc15171a973659a8cde0cceaa51ab626a",
            ]
        );
    }
}

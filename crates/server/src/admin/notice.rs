//! What happened to the last form, told once on the next page.

use std::fmt;

use knightsaber_llm::NamedGateway;
use serde::{Deserialize, Serialize};

use super::settings::{HIGHEST_PROOF_USD, LOWEST_PROOF_USD};
use crate::draft::{Invalid, Refused, Thing};
use crate::knowledge::GuideProblem;
use crate::proofs::{AutomaticProofs, ProofSettings};
use crate::providers::{BadModels, BadName};
use crate::scans::InvalidNames;
use crate::settings::{InvalidStep, Limits};
use crate::unread::InvalidIgnored;

/// Travels in an address, so it is one of a fixed list and never text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Done {
    Saved,
    /// Something is off, and the prompts that used it have another model.
    Replaced,
    Added,
    Removed,
    KeySaved,
    ServerSaved,
    ModelsSaved,
    KeyAccepted,
    ListUpdated,
    Created,
    /// Too many are on already.
    CreatedOff,
    KnowledgeAdded,
    KnowledgeAddedOff,
    ProofAdded,
    Dismissed,
    Forgotten,
    Kept,
    Deleted,
    Reset,
    CommonAgain,
    AccountAllowed,
    AccountStopped,
    GuideAdded,
    GuideIsNewest,
    GuideHasNewer,
    GuideTaken,
    GuideRemoved,
}

/// Why nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The provider said no to the key.
    KeyRefused(NamedGateway),
    /// The provider could not be asked.
    NoAnswer(NamedGateway),
    /// An own server answered, but says nothing about its models.
    NoList(NamedGateway),
    /// A model whose name someone has entered gave no answer.
    ModelFailed {
        model: String,
        reason: String,
    },
    BadName(BadName),
    BadHeader(knightsaber_llm::KeyHeaderError),
    BadModels(BadModels),
    NoKey,
    BadAddress(knightsaber_llm::AddressError),
    NoSecret,
    /// The provider itself says that the account has no zero data retention.
    KeepsData(NamedGateway),
    Amount,
    ProofAmount,
    ProofMinutes,
    ProofsADay,
    /// The amounts are fine alone, but not together.
    Limits,
    /// The limit for a reading is on another page than the one for a day.
    DayBelowReading,
    Prices,
    NoPrice,
    /// The model that was chosen to take over cannot be used any more.
    ReplacementGone,
    /// Prompts or models are not as the dialog showed them.
    UsersChanged,
    Models(InvalidStep),
    Invalid(Invalid),
    Refused(Thing, Refused),
    /// Not the name of an account on GitHub.
    Account,
    PrivatePackages(InvalidNames),
    IgnoredPaths(InvalidIgnored),
    Guide(GuideProblem),
    /// No rule was ticked.
    NothingPicked,
}

impl fmt::Display for Done {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Saved => "Saved",
            Self::Replaced => "Switched off. The prompts have their new models.",
            Self::Added => "Provider added",
            Self::Removed => "Provider removed",
            Self::KeySaved => "Key saved. Now switch on the models you want.",
            Self::ServerSaved => "Server saved",
            Self::ModelsSaved => "Models saved. Now switch on the ones you want.",
            Self::KeyAccepted => "Key accepted",
            Self::ListUpdated => "List updated",
            Self::Created => "Prompt added. It runs from the next review on.",
            Self::CreatedOff => "Prompt added, but it is off. Too many are on already.",
            Self::KnowledgeAdded => "Added. The next review knows it.",
            Self::KnowledgeAddedOff => "Added, but it is off. Too many are on already.",
            Self::ProofAdded => "Proof added. It runs with the next proof.",
            Self::Dismissed => "Dismissed. It does not come up again.",
            Self::Forgotten => "Forgotten. It does not come back.",
            Self::Kept => "Kept. It is suggested again only when much more is rejected.",
            Self::Deleted => "Deleted",
            Self::Reset => "The default is in use again",
            Self::CommonAgain => "The version for all repositories is in use again",
            Self::AccountAllowed => "Account allowed",
            Self::AccountStopped => "knightsaber no longer works for this account",
            Self::GuideAdded => "Added. Read the rules to see what is in it.",
            Self::GuideIsNewest => "This is the newest text",
            Self::GuideHasNewer => "There is a newer version",
            Self::GuideTaken => "The newer version is being read",
            Self::GuideRemoved => "Removed, with the rules from it",
        })
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyRefused(gateway) => write!(formatter, "{gateway} did not accept this key."),
            Self::NoAnswer(gateway) if gateway.kind.is_own_server() => {
                let name = gateway.own_name.as_deref().unwrap_or("Your server");
                write!(
                    formatter,
                    "{name} did not answer. Check the address and try again."
                )
            }
            Self::NoAnswer(gateway) => write!(formatter, "{gateway} did not answer. Try again."),
            Self::NoList(gateway) => write!(
                formatter,
                "{gateway} answered, but gave no list of models. Check whether the address has to \
                 end with /v1, or enter the names of the models by hand."
            ),
            Self::ModelFailed { model, reason } => {
                write!(formatter, "The test of {model} failed: {reason}")
            }
            Self::BadName(reason) => write!(formatter, "{reason}"),
            Self::BadHeader(reason) => write!(formatter, "{reason}"),
            Self::BadModels(reason) => write!(formatter, "{reason}"),
            Self::NoKey => formatter.write_str("Paste a key first."),
            Self::BadAddress(error) => write!(formatter, "{error}"),
            Self::NoSecret => formatter.write_str(NO_SECRET),
            Self::KeepsData(gateway) => write!(
                formatter,
                "{gateway} says that your account does not have zero data retention. Switch it on there first."
            ),
            Self::Amount => write!(
                formatter,
                "Enter an amount between {} and {} dollars.",
                Limits::LOWEST_USD,
                Limits::HIGHEST_USD
            ),
            Self::ProofAmount => write!(
                formatter,
                "The limit for a proof has to be between {LOWEST_PROOF_USD} and {HIGHEST_PROOF_USD} dollars.",
            ),
            Self::ProofMinutes => write!(
                formatter,
                "The time limit has to be between {} and {} whole minutes.",
                ProofSettings::LOWEST_MINUTES,
                ProofSettings::HIGHEST_MINUTES
            ),
            Self::ProofsADay => write!(
                formatter,
                "Enter a whole number between 1 and {}.",
                AutomaticProofs::HIGHEST_A_DAY
            ),
            Self::Limits => formatter
                .write_str("One review or one reading cannot have a higher limit than a day."),
            Self::DayBelowReading => formatter.write_str(
                "Reading the rules once has a higher limit than this day. Lower it under Proofs and rules first.",
            ),
            Self::Prices => formatter.write_str("Enter both prices. Zero means free."),
            Self::NoPrice => formatter.write_str("Set a price first, so the spending limits work."),
            Self::ReplacementGone => {
                formatter.write_str("This model cannot be used any more. Choose another one.")
            }
            Self::UsersChanged => formatter
                .write_str("Someone changed the settings meanwhile. Look at this again."),
            Self::Models(reason) => write!(formatter, "{reason}"),
            Self::Invalid(reason) => write!(formatter, "{reason}"),
            Self::PrivatePackages(reason) => write!(formatter, "{reason}"),
            Self::IgnoredPaths(reason) => write!(formatter, "{reason}"),
            Self::NothingPicked => formatter.write_str("Tick at least one rule."),
            Self::Guide(problem) => write!(formatter, "{problem}"),
            Self::Refused(thing, reason) => formatter.write_str(&reason.describe(*thing)),
            Self::Account => {
                formatter.write_str("Enter the name as it stands in its GitHub address.")
            }
        }
    }
}

pub(super) const NO_SECRET: &str =
    "To save keys here, set KNIGHTSABER_SECRET_KEY in .env and restart knightsaber.";

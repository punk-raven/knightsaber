//! What happened to the last form, told once on the next page.

use std::fmt;

use knightsaber_llm::GatewayKind;
use serde::{Deserialize, Serialize};

use crate::prompts::{InvalidPrompt, Refused};
use crate::settings::{InvalidStep, Limits, names};

/// Travels in an address, so it is one of a fixed list and never text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Done {
    Saved,
    Added,
    Removed,
    KeySaved,
    KeyAccepted,
    ListUpdated,
    Created,
    /// Too many are on already.
    CreatedOff,
    Deleted,
    Reset,
    AccountAllowed,
    AccountStopped,
}

/// Why nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The provider said no to the key.
    KeyRefused(GatewayKind),
    /// The provider could not be asked.
    NoAnswer(GatewayKind),
    NoKey,
    BadAddress(knightsaber_llm::AddressError),
    NoSecret,
    Amount,
    /// The amounts are fine alone, but not together.
    Limits,
    Prices,
    NoPrice,
    Used(Vec<String>),
    Models(InvalidStep),
    Prompt(InvalidPrompt),
    Refused(Refused),
    /// Not the name of an account on GitHub.
    Account,
}

impl fmt::Display for Done {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Saved => "Saved",
            Self::Added => "Provider added",
            Self::Removed => "Provider removed",
            Self::KeySaved => "Key saved. Now switch on the models you want.",
            Self::KeyAccepted => "Key accepted",
            Self::ListUpdated => "List updated",
            Self::Created => "Prompt added. It runs from the next review on.",
            Self::CreatedOff => "Prompt added, but it is off. Too many are on already.",
            Self::Deleted => "Prompt deleted",
            Self::Reset => "The default is in use again",
            Self::AccountAllowed => "Account allowed",
            Self::AccountStopped => "Knightsaber no longer works for this account",
        })
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyRefused(kind) => write!(formatter, "{kind} did not accept this key."),
            Self::NoAnswer(GatewayKind::OwnServer) => {
                formatter.write_str("Your server did not answer. Check the address and try again.")
            }
            Self::NoAnswer(kind) => write!(formatter, "{kind} did not answer. Try again."),
            Self::NoKey => formatter.write_str("Paste a key first."),
            Self::BadAddress(error) => write!(formatter, "{error}"),
            Self::NoSecret => formatter.write_str(NO_SECRET),
            Self::Amount => write!(
                formatter,
                "Enter an amount between {} and {} dollars.",
                Limits::LOWEST_USD,
                Limits::HIGHEST_USD
            ),
            Self::Limits => formatter
                .write_str("One review or one reading cannot have a higher limit than a day."),
            Self::Prices => formatter.write_str("Enter both prices. Zero means free."),
            Self::NoPrice => formatter.write_str("Set a price first, so the spending limits work."),
            Self::Used(steps) => {
                write!(
                    formatter,
                    "Used by {}. Pick another model first.",
                    names(steps)
                )
            }
            Self::Models(reason) => write!(formatter, "{reason}"),
            Self::Prompt(reason) => write!(formatter, "{reason}"),
            Self::Refused(reason) => write!(formatter, "{reason}"),
            Self::Account => {
                formatter.write_str("Enter the name as it stands in its GitHub address.")
            }
        }
    }
}

pub(super) const NO_SECRET: &str =
    "To save keys here, set KNIGHTSABER_SECRET_KEY in .env and restart Knightsaber.";

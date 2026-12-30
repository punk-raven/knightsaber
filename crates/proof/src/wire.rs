//! What the server tells the runner, and what the runner sends back.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::guide::AppSettings;
use crate::script::Item;

/// Changes when the server and the runner program no longer understand each other.
pub const FORMAT: u32 = 1;
/// GitHub takes 65,535 characters for all inputs of a workflow together.
const MAX_ORDER_CHARS: usize = 60_000;

/// The order travels as one input of the workflow.
#[derive(Debug, Serialize)]
pub struct Order<'a> {
    /// The one-time value that the result has to name.
    pub proof: &'a str,
    pub app: &'a AppSettings,
    pub items: &'a [Item],
}

#[derive(Debug, Error)]
#[error("the plan is too large for one workflow run")]
pub struct OrderTooLarge;

impl Order<'_> {
    pub fn to_input(&self) -> Result<String, OrderTooLarge> {
        let order = serde_json::to_string(self).map_err(|_| OrderTooLarge)?;
        if order.chars().count() > MAX_ORDER_CHARS {
            return Err(OrderTooLarge);
        }
        Ok(order)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Old,
    New,
}

impl fmt::Display for Side {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Old => "old",
            Self::New => "new",
        })
    }
}

/// When a picture was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Moment {
    /// After the first page has opened.
    Start,
    /// After the last check.
    End,
}

/// Everything that the runner writes down. The author of a pull request may have written it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Report {
    pub(crate) format: u32,
    pub(crate) proof: String,
    pub(crate) run: String,
    pub(crate) attempt: String,
    pub(crate) base: String,
    pub(crate) head: String,
    pub out_of_time: bool,
    pub old: Option<SideReport>,
    pub new: Option<SideReport>,
    pub(crate) items: HashMap<String, Attempts>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SideReport {
    pub problem: Option<Problem>,
    /// It was still getting ready when the time ran out. Older runner programs do not say so.
    #[serde(default)]
    pub late: bool,
    pub seconds: u32,
    pub log: String,
}

/// Why a version could not be tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Install,
    Start,
    SignIn,
    /// Something else answered at the address of the app.
    Busy,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub(crate) struct Attempts {
    pub old: Vec<Attempt>,
    pub new: Vec<Attempt>,
}

impl Attempts {
    pub fn of(&self, side: Side) -> &[Attempt] {
        match side {
            Side::Old => &self.old,
            Side::New => &self.new,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Attempt {
    pub stopped: Option<Stopped>,
    pub steps_ms: Vec<u32>,
    pub checks: Vec<bool>,
    pub checked_ms: Option<u32>,
    pub length_ms: u32,
    pub address: String,
    pub text: String,
    pub outline: String,
    pub page_errors: Vec<String>,
    pub server_errors: Vec<String>,
    pub target: Option<(i32, i32)>,
    /// What was downloaded. Older runner programs do not say.
    #[serde(default)]
    pub files: Option<Vec<Downloaded>>,
}

/// A file that the app gave to the browser.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Downloaded {
    pub name: String,
    /// The part that a check is about, or the beginning. Nothing for a file that is no text, that is
    /// too large or that did not arrive.
    pub text: Option<String>,
}

/// The step that could not be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Stopped {
    pub step: usize,
    pub why: Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    NotFound,
    Ambiguous,
    Failed,
}

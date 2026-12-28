//! Reads what an admin has written into a form, and says why it cannot be kept. The same for
//! prompts, knowledge and proofs.

use std::fmt;

use knightsaber_engine::knowledge::{Matcher, Scope, is_valid_glob};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const MAX_NAME_CHARS: usize = 60;
const MAX_PATTERNS: usize = 20;

/// What an admin can write, with how much of it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Thing {
    pub one: &'static str,
    pub many: &'static str,
    /// How many can be stored.
    pub most: usize,
    /// How many can be on.
    pub most_on: usize,
}

/// Why nothing was changed. Can travel in an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refused {
    /// Someone else has saved it since the form was opened.
    Changed,
    Gone,
    NameTaken,
    TooMany,
    TooManyOn,
    /// It cannot be on, because all its repositories are gone.
    ReposGone,
}

impl Refused {
    pub fn describe(self, thing: Thing) -> String {
        let Thing {
            one,
            many,
            most,
            most_on,
        } = thing;
        match self {
            Self::Changed => format!(
                "Someone else changed this {one} since you opened it. Your text is still here. \
                 Save again to replace theirs."
            ),
            Self::Gone => format!(
                "Someone else deleted this {one}. Your text is still here. Save it as a new one."
            ),
            Self::NameTaken => format!("Another {one} has this name already."),
            Self::TooMany => format!("There are {most} {many} already. Delete one first."),
            Self::TooManyOn => {
                format!(
                    "At most {most_on} {many} can be on for a repository. Switch one off first."
                )
            }
            Self::ReposGone => "Its repository is gone. Choose another one first.".to_owned(),
        }
    }
}

/// Why a form cannot be saved as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Invalid {
    NoName,
    LongName,
    /// Says what to write.
    NoText(&'static str),
    /// The template for a new prompt still has its open place.
    NoWish,
    LongText {
        chars: usize,
        most: usize,
    },
    /// Like `LongText`, for one of several texts, with its name.
    LongPart {
        what: &'static str,
        chars: usize,
        most: usize,
    },
    UnknownRepo(String),
    /// The most that can be chosen.
    TooManyRepos(usize),
    BadPattern(String),
    TooManyPatterns,
}

impl fmt::Display for Invalid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoName => formatter.write_str("Enter a name."),
            Self::LongName => write!(
                formatter,
                "The name can have at most {MAX_NAME_CHARS} characters."
            ),
            Self::NoText(what) => formatter.write_str(what),
            Self::NoWish => formatter.write_str("Write what to look for in the marked place."),
            Self::LongText { chars, most } => write!(
                formatter,
                "The text has {chars} characters. At most {most} are allowed."
            ),
            Self::LongPart { what, chars, most } => write!(
                formatter,
                "The {what} has {chars} characters. At most {most} are allowed."
            ),
            Self::UnknownRepo(name) => {
                write!(formatter, "knightsaber is not installed on {name}.")
            }
            Self::TooManyRepos(most) => write!(
                formatter,
                "Choose at most {most} repositories, or none for all."
            ),
            Self::BadPattern(pattern) => {
                write!(formatter, "{pattern} is not a folder or file pattern.")
            }
            Self::TooManyPatterns => {
                write!(
                    formatter,
                    "Choose at most {MAX_PATTERNS} folders or patterns."
                )
            }
        }
    }
}

pub(crate) fn read_name(name: &str) -> Result<String, Invalid> {
    let name: Vec<&str> = name.split_whitespace().collect();
    let mut name = name.join(" ");
    name.retain(|character| !character.is_control());
    match name.chars().count() {
        0 => Err(Invalid::NoName),
        chars if chars > MAX_NAME_CHARS => Err(Invalid::LongName),
        _ => Ok(name),
    }
}

/// Reads a text of at most so many characters. Browsers send other line ends than they show.
/// `missing` says what to write.
pub(crate) fn read_text(text: &str, most: usize, missing: &'static str) -> Result<String, Invalid> {
    let text = text.replace("\r\n", "\n").replace('\0', "");
    let text = text.trim();
    match text.chars().count() {
        0 => Err(Invalid::NoText(missing)),
        chars if chars > most => Err(Invalid::LongText { chars, most }),
        _ => Ok(text.to_owned()),
    }
}

/// Reads a text that can be left empty. `what` names it.
pub(crate) fn read_part(
    text: &str,
    most: usize,
    what: &'static str,
) -> Result<Option<String>, Invalid> {
    match read_text(text, most, "") {
        Ok(text) => Ok(Some(text)),
        Err(Invalid::LongText { chars, most }) => Err(Invalid::LongPart { what, chars, most }),
        Err(_) => Ok(None),
    }
}

pub(crate) fn read_patterns(patterns: &[String]) -> Result<Vec<String>, Invalid> {
    let mut globs = Vec::new();
    for pattern in patterns.iter().filter(|pattern| !pattern.trim().is_empty()) {
        let pattern = pattern.trim().to_owned();
        if !is_valid_glob(&pattern) {
            return Err(Invalid::BadPattern(pattern));
        }
        if !globs.contains(&pattern) {
            globs.push(pattern);
        }
    }
    if globs.len() > MAX_PATTERNS {
        return Err(Invalid::TooManyPatterns);
    }
    Ok(globs)
}

/// The files that stored patterns are about.
pub(crate) fn scope(patterns: &[String]) -> Scope {
    Scope {
        globs: patterns.to_vec(),
        ..Scope::default()
    }
}

/// Returns nothing for patterns that cannot be read, which were not saved by this version.
pub(crate) fn matcher(patterns: &[String]) -> Option<Matcher> {
    let matcher = scope(patterns).matcher();
    matcher
        .inspect_err(|error| tracing::error!(%error, "a stored pattern is unreadable"))
        .ok()
}

/// Names one state of what a form can change, so that a form that shows an older one is noticed.
pub(crate) fn state(shown: &impl Serialize) -> String {
    let shown = serde_json::to_vec(shown).unwrap_or_default();
    let mut state = hex::encode(Sha256::digest(shown));
    state.truncate(16);
    state
}

/// Tells a name that is used twice from other errors.
pub(crate) fn name_taken<T>(result: sqlx::Result<T>) -> sqlx::Result<Result<T, Refused>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            Ok(Err(Refused::NameTaken))
        }
        Err(error) => Err(error),
    }
}

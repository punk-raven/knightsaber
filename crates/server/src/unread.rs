//! The files that no model reads: the list of the owner, and what people are told about them.
//!
//! Only the models of a review go by it. The scanners get every changed file.

use knightsaber_engine::knowledge::{Matcher, is_valid_glob};
use knightsaber_engine::{NotReviewed, SkippedFile, SkippedPlace, skipped_code};
use serde::{Deserialize, Serialize};

use crate::draft;
use crate::finding_text::MAX_LINE_BYTES;
use crate::markdown::{more, shorten};
use crate::settings::names;

const MAX_IGNORED: usize = 100;
const MAX_PATTERN_CHARS: usize = 200;
/// How many files or folders with skipped code are named.
const MAX_PLACES: usize = 5;

/// Why a list of files to leave out cannot be saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum InvalidIgnored {
    #[error(
        "\"{0}\" is not a folder or file pattern. Write one such as gen/** or *.pb.go on each line."
    )]
    BadPattern(String),
    #[error(
        "Enter at most {MAX_IGNORED} patterns, each with at most {MAX_PATTERN_CHARS} characters."
    )]
    TooMany,
    /// It would leave out everything else.
    #[error("A pattern with ! only makes an exception. Add what to leave out as well.")]
    OnlyExceptions,
}

/// Reads one pattern from each line, or says which one is wrong.
pub(crate) fn read_ignored(text: &str) -> Result<Vec<String>, InvalidIgnored> {
    let mut patterns: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if line.chars().count() > MAX_PATTERN_CHARS {
            return Err(InvalidIgnored::TooMany);
        }
        if !is_valid_glob(line) {
            return Err(InvalidIgnored::BadPattern(line.to_owned()));
        }
        if !patterns.iter().any(|pattern| pattern == line) {
            patterns.push(line.to_owned());
        }
    }
    if patterns.len() > MAX_IGNORED {
        return Err(InvalidIgnored::TooMany);
    }
    if !patterns.is_empty() && patterns.iter().all(|pattern| pattern.starts_with('!')) {
        return Err(InvalidIgnored::OnlyExceptions);
    }
    Ok(patterns)
}

/// The list of the owner, ready to be asked. A list that cannot be read leaves nothing out.
#[derive(Debug, Default)]
pub(crate) struct OwnList(Option<Matcher>);

impl OwnList {
    pub fn new(patterns: &[String]) -> Self {
        // Without any pattern, a matcher takes every file.
        let has_any = patterns.iter().any(|pattern| !pattern.starts_with('!'));
        Self(has_any.then(|| draft::matcher(patterns)).flatten())
    }

    pub fn names(&self, path: &str) -> bool {
        self.0.as_ref().is_some_and(|list| list.matches(path))
    }
}

/// Files that the built-in list leaves out although they can hold code that runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct UnreadCode {
    pub files: usize,
    /// Only the first ones, because a pull request can change any number of folders.
    pub places: Vec<SkippedPlace>,
}

impl UnreadCode {
    pub fn of(skipped: &[SkippedFile]) -> Self {
        let mut places = skipped_code(skipped);
        let files = places.iter().map(|place| place.files).sum();
        places.truncate(MAX_PLACES);
        for place in &mut places {
            place.path = shorten(&place.path, MAX_LINE_BYTES);
        }
        Self { files, places }
    }

    /// How many files are in none of the places.
    pub fn unnamed(&self) -> usize {
        let named: usize = self.places.iter().map(|place| place.files).sum();
        self.files.saturating_sub(named)
    }

    /// Tells the panel, or the log of a workflow.
    pub fn note(&self) -> Option<String> {
        let places = self.places.iter();
        let mut places: Vec<String> = places
            .map(|place| format!("{} ({})", place.path, place.reason))
            .collect();
        places.extend(more(self.unnamed(), "file"));
        (!places.is_empty()).then(|| {
            let places = places.join(", ");
            format!("Not reviewed, although it can be code that runs: {places}.")
        })
    }
}

/// What to tell about the files that no model reads.
#[derive(Debug)]
pub(crate) struct Unread {
    /// Lock files, data and deleted files, which are only counted.
    pub usual: usize,
    /// Those on the list of the owner.
    pub named: Vec<NotReviewed>,
    pub code: UnreadCode,
}

impl Unread {
    pub fn of(skipped: &[SkippedFile]) -> Self {
        let named = skipped.iter().filter(|file| file.is_on_own_list);
        let named: Vec<_> = named
            .map(|file| NotReviewed {
                path: file.path.clone(),
                reason: "it is on the list of files to leave out, under Settings > Reviews",
            })
            .collect();
        let code = UnreadCode::of(skipped);
        Self {
            usual: skipped.len() - named.len() - code.files,
            named,
            code,
        }
    }

    /// Tells the panel which files were not read.
    pub fn notes(&self) -> impl Iterator<Item = String> {
        self.own_list_note().into_iter().chain(self.code.note())
    }

    fn own_list_note(&self) -> Option<String> {
        let paths: Vec<&str> = self.named.iter().map(|file| file.path.as_str()).collect();
        (!paths.is_empty()).then(|| {
            let paths = names(&paths);
            format!("Not reviewed because of your list of files to leave out: {paths}.")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_line_by_line_or_refused_with_a_reason() {
        let read = read_ignored(" gen/** \r\n\r\n*.sql\ngen/**\n!gen/keep.ts\n");
        assert_eq!(read.unwrap(), ["gen/**", "*.sql", "!gen/keep.ts"]);
        assert!(read_ignored("").unwrap().is_empty());
        for bad in ["a[", "{a", "!"] {
            let error = read_ignored(&format!("ok\n{bad}")).unwrap_err();
            assert_eq!(error, InvalidIgnored::BadPattern(bad.to_owned()));
        }
        assert_eq!(read_ignored("!src"), Err(InvalidIgnored::OnlyExceptions));
        let many: String = (0..=MAX_IGNORED).map(|n| format!("{n}\n")).collect();
        // Characters count, and not bytes.
        assert!(read_ignored(&"ж".repeat(MAX_PATTERN_CHARS)).is_ok());
        for text in [many, "x".repeat(MAX_PATTERN_CHARS + 1)] {
            assert_eq!(read_ignored(&text), Err(InvalidIgnored::TooMany));
        }
    }

    #[test]
    fn only_what_the_list_names_is_left_out() {
        let list = |patterns: &[&str]| {
            OwnList::new(&Vec::from_iter(
                patterns.iter().map(|own| (*own).to_owned()),
            ))
        };
        let own = list(&["gen/**", "*.sql", "!gen/keep.ts"]);
        assert!(own.names("gen/deep/a.ts") && own.names("db/old.sql"));
        assert!(!own.names("gen/keep.ts") && !own.names("src/a.ts"));
        for harmless in [&[][..], &["!src"], &["a["]] {
            assert!(!list(harmless).names("lib/a.ts"), "{harmless:?}");
        }
    }
}

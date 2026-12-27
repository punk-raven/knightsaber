//! Finds the lines of versions in JSON, whose reader does not tell them.

use std::collections::HashMap;

/// The line for each version in the way package managers write it: the name opens an object, and
/// `"version"` follows on a line of its own. A file in one line has none.
pub(super) struct VersionLines<'a>(HashMap<(&'a str, &'a str), u32>);

impl<'a> VersionLines<'a> {
    pub fn of(text: &'a str) -> Self {
        let mut lines = HashMap::new();
        let mut name = "";
        for (number, line) in (1..).zip(text.lines()) {
            let Some((key, value)) = line.trim().split_once("\": ") else {
                continue;
            };
            let key = key.trim_start_matches('"');
            if value == "{" {
                name = key;
            } else if key == "version" {
                let version = value.trim_end_matches(',').trim_matches('"');
                lines.entry((name, version)).or_insert(number);
            }
        }
        Self(lines)
    }

    pub fn get(&self, name: &str, version: &str) -> u32 {
        self.0.get(&(name, version)).copied().unwrap_or(1)
    }
}

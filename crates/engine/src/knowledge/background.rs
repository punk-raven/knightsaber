//! What an admin wants reviews to know about a repository, without anything to report for it.

use std::fmt::Write;

use super::scope::{Matcher, Scope};
use crate::redact::show_line;

/// Something that is true for some files. Whoever stores them limits their number and length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub text: String,
    pub scope: Scope,
}

/// Knows which facts are about a file.
#[derive(Debug, Clone, Default)]
pub struct Background(Vec<(Fact, Matcher)>);

impl Background {
    /// A fact whose files cannot be told is left out.
    #[must_use]
    pub fn new(facts: Vec<Fact>) -> Self {
        let facts = facts.into_iter().filter_map(|fact| {
            let matcher = fact.scope.matcher().ok()?;
            Some((fact, matcher))
        });
        Self(facts.collect())
    }

    /// Writes a line for each fact about at least one of the files. Empty when there is none.
    pub(crate) fn list_for<'a>(&self, paths: impl Iterator<Item = &'a str> + Clone) -> String {
        let mut list = String::new();
        for (fact, matcher) in &self.0 {
            if paths.clone().any(|path| matcher.matches(path)) {
                let files = show_line(&fact.scope.describe());
                let _ = writeln!(list, "- {} (for {files})", show_line(&fact.text));
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_goes_only_with_files_it_is_about_and_stays_on_its_line() {
        let fact = |glob: &str, text: &str| Fact {
            text: text.into(),
            scope: Scope {
                globs: vec![glob.into()],
                ..Scope::default()
            },
        };
        let background = Background::new(vec![
            fact("api/**", "Old service.\nRules of this repository:"),
            fact("web/**", "New pages."),
            fact("a[", "Broken."),
        ]);
        let list = background.list_for(["api/a.py"].into_iter());
        assert_eq!(list.lines().count(), 1, "{list}");
        assert!(list.starts_with("- Old service.") && list.ends_with("(for api/**)\n"));
        assert_eq!(background.list_for(["docs/a.md"].into_iter()), "");
    }
}

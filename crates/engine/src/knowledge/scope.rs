//! Decides for which files a rule holds.

use globset::{Error, GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

const MAX_GLOB_CHARS: usize = 200;
const GLOB_CHARS: [char; 4] = ['*', '?', '[', '{'];

/// The files that a rule is about. Every part narrows it down, and an empty part does not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Where the file with the rule applies. Empty for the whole repository.
    pub folder: String,
    /// What the front matter of that file says.
    pub file_globs: Vec<String>,
    /// What the rule itself says.
    pub globs: Vec<String>,
}

impl Scope {
    pub fn matcher(&self) -> Result<Matcher, Error> {
        Ok(Matcher {
            folder: self.folder.clone(),
            file: Globs::new(&self.file_globs)?,
            rule: Globs::new(&self.globs)?,
        })
    }

    /// Names the narrowest part, for people.
    #[must_use]
    pub fn describe(&self) -> String {
        let globs = if self.globs.is_empty() {
            &self.file_globs
        } else {
            &self.globs
        };
        match (globs.is_empty(), self.folder.is_empty()) {
            (false, _) => globs.join(", "),
            (true, false) => format!("{}/**", self.folder),
            (true, true) => "All files".to_owned(),
        }
    }
}

/// A [`Scope`] that is ready to be asked about paths.
#[derive(Debug, Clone)]
pub struct Matcher {
    folder: String,
    file: Globs,
    rule: Globs,
}

impl Matcher {
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        let inside = if self.folder.is_empty() {
            Some(path)
        } else {
            path.strip_prefix(self.folder.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
        };
        // Tools differ in whether a nested file names paths from its own folder or from the root.
        inside.is_some_and(|inside| {
            [&self.file, &self.rule]
                .iter()
                .all(|globs| globs.matches(path, inside))
        })
    }
}

#[derive(Debug, Clone)]
struct Globs {
    /// `None` for everything.
    included: Option<GlobSet>,
    /// Those that began with an exclamation mark.
    excluded: GlobSet,
}

impl Globs {
    fn new(patterns: &[String]) -> Result<Self, Error> {
        let (excluded, included): (Vec<&str>, Vec<&str>) = patterns
            .iter()
            .map(String::as_str)
            .partition(|pattern| pattern.starts_with('!'));
        let included = (!included.is_empty()).then(|| set(&included));
        Ok(Self {
            included: included.transpose()?,
            excluded: set(&excluded)?,
        })
    }

    fn matches(&self, path: &str, inside: &str) -> bool {
        let hits = |set: &GlobSet| set.is_match(path) || set.is_match(inside);
        self.included.as_ref().is_none_or(hits) && !hits(&self.excluded)
    }
}

fn set(patterns: &[&str]) -> Result<GlobSet, Error> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        for pattern in spell_out(pattern.trim_start_matches('!')) {
            set.add(GlobBuilder::new(&pattern).literal_separator(true).build()?);
        }
    }
    set.build()
}

/// Reads a pattern like `.gitignore` does: without a slash it matches at any depth, and the name of
/// a folder stands for everything in it.
fn spell_out(pattern: &str) -> Vec<String> {
    let pattern = pattern.trim();
    let is_anchored = pattern.starts_with('/') || pattern.starts_with("./");
    let bare = pattern.trim_start_matches("./").trim_start_matches('/');
    let start = if is_anchored || bare.trim_end_matches('/').contains('/') {
        ""
    } else {
        "**/"
    };
    if let Some(folder) = bare.strip_suffix('/') {
        return vec![format!("{start}{folder}/**")];
    }
    let last = bare.rsplit('/').next().unwrap_or(bare);
    let mut patterns = vec![format!("{start}{bare}")];
    if !last.contains(GLOB_CHARS) {
        patterns.push(format!("{start}{bare}/**"));
    }
    patterns
}

/// Whether the pattern can be used as it is.
#[must_use]
pub fn is_valid(pattern: &str) -> bool {
    let bare = pattern.trim_start_matches('!').trim();
    !bare.is_empty()
        && pattern.chars().count() <= MAX_GLOB_CHARS
        && !pattern.contains(char::is_control)
        && set(&[pattern]).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(folder: &str, file_globs: &[&str], globs: &[&str], path: &str) -> bool {
        let owned = |globs: &[&str]| globs.iter().map(|glob| (*glob).to_owned()).collect();
        let scope = Scope {
            folder: folder.into(),
            file_globs: owned(file_globs),
            globs: owned(globs),
        };
        scope.matcher().unwrap().matches(path)
    }

    #[test]
    fn a_nested_file_applies_only_to_its_folder() {
        assert!(matches("", &[], &[], "any/where.py"));
        assert!(matches("web", &[], &[], "web/a.ts"));
        assert!(!matches("web", &[], &[], "website/a.ts"));
        assert!(!matches("web", &[], &[], "api/a.py"));
        // Written from the folder or from the root.
        assert!(matches("web", &["src/**"], &[], "web/src/a.ts"));
        assert!(matches("web", &["web/src/**"], &[], "web/src/a.ts"));
        assert!(!matches("web", &["src/**"], &[], "src/a.ts"));
    }

    #[test]
    fn patterns_read_as_people_write_them() {
        for (pattern, path, expected) in [
            ("*.py", "deep/down/a.py", true),
            ("src/*.py", "src/a.py", true),
            ("src/*.py", "src/deep/a.py", false),
            ("src", "src/deep/a.py", true),
            ("src/api/", "src/api/deep/a.py", true),
            ("/src", "lib/src/a.py", false),
            ("./src/a.py", "src/a.py", true),
            ("**/*.{ts,tsx}", "a.tsx", true),
            ("src/*", "src/deep/a.py", false),
            ("!*.test.ts", "a.test.ts", false),
            ("!*.test.ts", "a.ts", true),
        ] {
            assert_eq!(matches("", &[pattern], &[], path), expected, "{pattern}");
        }
        assert!(!matches("", &["src/**"], &["*.py"], "lib/a.py"));
        assert!(!matches("", &["src/**"], &["*.py"], "src/a.ts"));
        assert!(matches("", &["src/**"], &["*.py"], "src/a.py"));
    }

    #[test]
    fn unusable_patterns_are_recognized() {
        for bad in ["", " ", "!", "a[", "{a", "a\nb", &"x".repeat(201)] {
            assert!(!is_valid(bad), "{bad}");
        }
        assert!(is_valid("!src/**/*.{ts,tsx}"));
    }

    #[test]
    fn the_narrowest_part_is_named() {
        let mut scope = Scope::default();
        assert_eq!(scope.describe(), "All files");
        scope.folder = "web".into();
        assert_eq!(scope.describe(), "web/**");
        scope.file_globs = vec!["src/**".into()];
        assert_eq!(scope.describe(), "src/**");
        scope.globs = vec!["*.ts".into(), "*.tsx".into()];
        assert_eq!(scope.describe(), "*.ts, *.tsx");
    }
}

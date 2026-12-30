//! Says which files of a large repository a change uses, so that a host can leave out the others.

use std::collections::HashSet;
use std::sync::LazyLock;

use knightsaber_core::diff::LineKind;
use regex::Regex;

use super::{Family, is_manifest};
use crate::related::{defined_name, is_indexed, is_test, names};
use crate::review::ChangedFile;

/// The start of a definition in Go, Rust, Java and JavaScript. The methods of Java come with their
/// class.
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)\b(?:
            (?:class|interface|enum|record|type|struct|trait|union|function\*?|const|static|mod)
            | fn | func(?:\s*\([^)]*\))?
            | impl(?:<[^>]*>)?(?:\s+[\w:]+(?:<[^>]*>)?\s+for)?
        )\s+([A-Za-z_$][\w$]*)",
    )
    .expect("the definition pattern is valid")
});
static TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z]\w{2,}").expect("the type pattern is valid"));

/// What a change names.
#[derive(Debug, Default)]
pub struct UsedNames {
    names: HashSet<String>,
    paths: HashSet<String>,
}

impl UsedNames {
    /// Takes all names of the added lines. Of the lines around them only the types count, which say
    /// what a method belongs to, because short names of methods are defined nearly everywhere.
    #[must_use]
    pub fn of(files: &[ChangedFile]) -> Self {
        let mut used = Self::default();
        let new = files.iter().filter(|file| !file.already_reviewed);
        for file in new.filter(|file| Family::of(&file.diff.path).is_some()) {
            used.paths.insert(file.diff.path.clone());
            let added = file.diff.lines();
            let added = added.filter(|line| line.kind == LineKind::Added);
            for line in added {
                // Nearly every file of Python defines names like `__init__`.
                let named = names(&line.text).filter(|name| !name.starts_with("__"));
                used.names.extend(named.map(str::to_owned));
            }
            let types = TYPE.find_iter(file.content.as_deref().unwrap_or_default());
            used.names
                .extend(types.map(|found| found.as_str().to_owned()));
        }
        used
    }

    /// Whether a file defines something that the change names, or belongs to the change.
    pub fn filter(self) -> impl Fn(&str, &str) -> bool + Send + 'static {
        move |path, content| {
            if self.names.is_empty() {
                return false;
            }
            if is_manifest(path) || self.paths.contains(path) {
                return true;
            }
            // Definitions in tests are never shown.
            if Family::of(path).is_none() || is_test(path) {
                return false;
            }
            if is_indexed(path) {
                let mut defined = content.lines().filter_map(defined_name);
                return defined.any(|name| self.names.contains(name));
            }
            let mut defined = DEFINITION.captures_iter(content);
            defined.any(|found| self.names.contains(&found[1]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::diff::parse;

    fn kept(path: &str, content: &str, added: &str, files: &[(&str, &str)]) -> Vec<String> {
        let patch = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,0 +1,1 @@\n+{added}\n"
        );
        let diff = parse(&patch).unwrap().remove(0);
        let changed = ChangedFile {
            diff,
            content: Some(content.to_owned()),
            already_reviewed: false,
        };
        let is_used = UsedNames::of(&[changed]).filter();
        let files = files.iter().filter(|(path, text)| is_used(path, text));
        files.map(|(path, _)| (*path).to_owned()).collect()
    }

    #[test]
    fn keeps_what_defines_a_name_of_the_change() {
        let python = [
            ("api/base.py", "class Endpoint:\n    pass\n"),
            ("api/rate.py", "def add_rate():\n    pass\n"),
            ("tests/rate.py", "def add_rate():\n    pass\n"),
            ("api/user.py", "x = add_rate()\n"),
            ("api/get.py", "def get():\n    pass\n"),
            (
                "api/other.py",
                "class Other:\n    def __init__(self):\n        pass\n",
            ),
            ("notes.md", "class Endpoint"),
        ];
        let content = "class Report(Endpoint):\n    y = get()\n    x = add_rate()\n";
        let found = kept("a.py", content, "    x = add_rate(__init__())", &python);
        assert_eq!(found, ["api/base.py", "api/rate.py"]);
    }

    #[test]
    fn keeps_the_types_that_methods_belong_to() {
        let java = [
            (
                "Schema.java",
                "public class Schema {\n  void find() {}\n}\n",
            ),
            ("Other.java", "public class Other {\n  Schema schema;\n}\n"),
        ];
        let content = "class A {\n  Schema schema;\n  void a() { schema.find(); }\n}\n";
        let found = kept("A.java", content, "  void a() { schema.find(); }", &java);
        assert_eq!(found, ["Schema.java"]);

        let go = [
            ("go.mod", "module shop\n"),
            (
                "tax/rate.go",
                "package tax\n\nfunc (r *Rate) AddRate() {}\n",
            ),
            ("tax/other.go", "package tax\n\nfunc Other() {}\n"),
        ];
        let found = kept("till.go", "package till\n", "var x = r.AddRate()", &go);
        assert_eq!(found, ["go.mod", "tax/rate.go"]);

        let rust = [
            ("src/rate.rs", "impl<T> Show for Rate<T> {}\n"),
            ("src/other.rs", "pub fn other() {}\n"),
        ];
        let found = kept("src/a.rs", "", "let x: Rate = add_rate();", &rust);
        assert!(found.is_empty(), "a type without the text of the file");
        let found = kept("src/a.rs", "let x: Rate = y;", "let x: Rate = y;", &rust);
        assert_eq!(found, ["src/rate.rs"]);
    }

    #[test]
    fn a_change_without_code_keeps_nothing() {
        let files = [("go.mod", "module shop\n"), ("a.py", "def a():\n")];
        assert!(kept("README.md", "Shop", "Shop", &files).is_empty());
    }
}

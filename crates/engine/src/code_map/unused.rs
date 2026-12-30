//! Finds functions and classes that nothing uses: new ones that nobody calls yet, and older ones whose
//! last use the change took away. Only Python and TypeScript, because compilers and linters of the
//! other languages tell it by themselves.
//!
//! A name counts as used when it stands anywhere else, also in a text or a comment. That misses some,
//! and hardly ever accuses code that is used.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use knightsaber_core::diff::LineKind;
use serde::{Deserialize, Serialize};

use super::altered::words_of;
use super::outline::{Definition, Family, Kind, read};
use super::packages::{is_generated, is_own};
use super::readability::added_lines;
use super::search::Words;
use super::{MAX_LOOK, MAX_TIME};
use crate::docs::before;
use crate::related::{SourceFile, is_test};
use crate::review::{ChangedFile, PullRequest};

/// More than this come only from changes that nobody follows anyway.
const MAX_CANDIDATES: usize = 2_000;

/// A function or class that no other code names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unused {
    pub path: String,
    pub name: String,
    /// Counted from 1.
    pub line: usize,
    /// It is older, and the change took away its last use.
    pub was_used: bool,
}

struct Candidate {
    file: usize,
    name: String,
    lines: Range<usize>,
    was_used: bool,
}

/// Looks through the whole code of the repository, which can take seconds.
#[must_use]
pub fn find_unused(pull_request: &PullRequest) -> Vec<Unused> {
    let codebase = &pull_request.codebase;
    // Where a part is missing, nobody can say that nothing uses it.
    if codebase.is_part() {
        return Vec::new();
    }
    let code: Vec<Arc<SourceFile>> = codebase.all().cloned().collect();
    among(&pull_request.files, &code, codebase.misses_scripts())
}

fn among(changed: &[ChangedFile], code: &[Arc<SourceFile>], misses_scripts: bool) -> Vec<Unused> {
    let deadline = Instant::now() + MAX_TIME;
    let by_path: HashMap<&str, &ChangedFile> = changed
        .iter()
        .map(|file| (file.diff.path.as_str(), file))
        .collect();
    let skips_scripts = misses_scripts || code.iter().any(|file| uses_components(file));
    let removed = removed_words(changed);
    let gone = Words::new(removed.iter().map(String::as_str));
    let mut candidates = Vec::new();
    for (index, file) in code.iter().enumerate() {
        if Instant::now() > deadline || candidates.len() > MAX_CANDIDATES {
            return Vec::new();
        }
        let own = by_path.get(file.path.as_str());
        let has_gone = || {
            let words = gone.as_ref();
            words.is_some_and(|words| words.find(&file.content).next().is_some())
        };
        if skips_scripts && is_script(&file.path) {
            continue;
        }
        if !can_tell(file) || (own.is_none() && !has_gone()) {
            continue;
        }
        let Some((outline, _)) = read(&file.path, &file.content, Instant::now() + MAX_LOOK) else {
            continue;
        };
        let old = own.and_then(|own| before(&own.diff, &file.content));
        let old_words: HashSet<&str> = old.iter().flat_map(|old| words_of(old)).collect();
        let added = own.map(|own| added_lines(&own.diff)).unwrap_or_default();
        let lines: Vec<&str> = file.content.lines().collect();
        for own in &outline.definitions {
            let is_new = added.contains(&own.lines.start) && !old_words.contains(own.name);
            let was_used = !is_new && removed.contains(own.name);
            if (is_new || was_used) && is_found_by_name_only(own, &lines) {
                candidates.push(Candidate {
                    file: index,
                    name: own.name.to_owned(),
                    lines: own.lines.clone(),
                    was_used,
                });
            }
        }
    }
    let Some(words) = Words::new(candidates.iter().map(|own| own.name.as_str())) else {
        return Vec::new();
    };
    let mut open: HashSet<usize> = (0..candidates.len()).collect();
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, own) in candidates.iter().enumerate() {
        by_name.entry(&own.name).or_default().push(index);
    }
    for (index, file) in code.iter().enumerate() {
        if Instant::now() > deadline {
            return Vec::new();
        }
        let ends: Vec<usize> = file.content.match_indices('\n').map(|(at, _)| at).collect();
        for (at, name) in words.find(&file.content) {
            let line = ends.partition_point(|end| *end < at);
            for own in by_name.get(name).into_iter().flatten() {
                let candidate = &candidates[*own];
                if candidate.file != index || !candidate.lines.contains(&line) {
                    open.remove(own);
                }
            }
        }
    }
    let mut open: Vec<usize> = open.into_iter().collect();
    open.sort_unstable();
    let found = open.into_iter().map(|index| {
        let own = &candidates[index];
        Unused {
            path: code[own.file].path.clone(),
            name: own.name.clone(),
            line: own.lines.start + 1,
            was_used: own.was_used,
        }
    });
    found.collect()
}

fn is_script(path: &str) -> bool {
    Family::of(path) == Some(Family::Script)
}

/// Whether a script loads a file of Svelte, Vue or Astro. Those can use any other script, and are not
/// among the files that a review reads.
fn uses_components(file: &SourceFile) -> bool {
    const ENDINGS: [&str; 3] = [".svelte", ".vue", ".astro"];
    let ends_text = |at: usize| file.content[at..].starts_with(['\'', '"']);
    is_script(&file.path)
        && ENDINGS.iter().any(|ending| {
            let mut found = file.content.match_indices(ending);
            found.any(|(at, _)| ends_text(at + ending.len()))
        })
}

/// Names that the change takes away somewhere and does not write again.
fn removed_words(changed: &[ChangedFile]) -> HashSet<String> {
    let words = |kind| -> HashSet<String> {
        let lines = changed.iter().flat_map(|file| file.diff.lines());
        let lines = lines.filter(|line| line.kind == kind);
        let words = lines.flat_map(|line| words_of(&line.text));
        // Shorter ones are mostly variables.
        words
            .filter(|word| word.len() > 3)
            .map(str::to_owned)
            .collect()
    };
    let added = words(LineKind::Added);
    let mut removed = words(LineKind::Removed);
    removed.retain(|word| !added.contains(word));
    removed
}

/// Whether what a file defines is used by its name. Frameworks load some files by their place.
fn can_tell(file: &SourceFile) -> bool {
    const FOLDERS: [&str; 12] = [
        "pages",
        "routes",
        "migrations",
        "management",
        "commands",
        "plugins",
        "scripts",
        "bin",
        "examples",
        "docs",
        "stories",
        "alembic",
    ];
    // Next.js looks for these names, in any folder below `app`.
    const FILES: [&str; 12] = [
        "page",
        "layout",
        "route",
        "loading",
        "error",
        "global-error",
        "not-found",
        "template",
        "default",
        "middleware",
        "proxy",
        "instrumentation",
    ];
    let path = &file.path;
    let name = path.rsplit('/').next().unwrap_or(path);
    let is_by_place = path.split('/').any(|part| FOLDERS.contains(&part))
        || name
            .split('.')
            .next()
            .is_some_and(|stem| FILES.contains(&stem))
        || [".config.", ".stories.", ".d.ts"]
            .iter()
            .any(|part| name.contains(part))
        || matches!(
            name,
            "settings.py" | "conftest.py" | "setup.py" | "wsgi.py" | "asgi.py" | "manage.py"
        );
    Family::of(path).is_some_and(|family| !family.is_typed())
        && !is_by_place
        && !is_test(path)
        && is_own(path)
        && !is_generated(&file.content)
}

/// Leaves out what something else can find: by a decorator, a base class or a known name.
fn is_found_by_name_only(own: &Definition<'_>, lines: &[&str]) -> bool {
    let is_decorator =
        |line: Option<&&str>| line.is_some_and(|line| line.trim_start().starts_with('@'));
    let start = own.lines.start;
    let head = lines.get(start).copied().unwrap_or_default();
    own.owner.is_none()
        && own.kind != Kind::Value
        && own.bases.is_empty()
        && !own.name.starts_with("__")
        && !matches!(
            own.name,
            "main" | "handler" | "default" | "setup" | "register"
        )
        && !head.contains("export default")
        && !is_decorator(lines.get(start))
        && !is_decorator(start.checked_sub(1).and_then(|line| lines.get(line)))
}

#[cfg(test)]
mod tests {
    use super::super::tests::change;
    use super::*;
    use crate::related::Codebase;

    fn found(files: &[(&str, &str, &str)], others: &[(&str, &str)]) -> Vec<(String, usize, bool)> {
        let found = find_unused(&change(files, others)).into_iter();
        found
            .map(|own| (own.name, own.line, own.was_used))
            .collect()
    }

    const NEW: &str = "def used():\n    return 1\n\n\ndef lonely():\n    return lonely\n";

    #[test]
    fn a_new_function_that_nothing_names_is_told() {
        let others = [("app.py", "from shop.cart import used\nused()\n")];
        let change = [("shop/cart.py", "", NEW)];
        assert_eq!(found(&change, &others), [("lonely".into(), 5, false)]);
        let text = [others[0], ("urls.py", "HANDLER = \"shop.cart.lonely\"\n")];
        assert_eq!(found(&change, &text), []);
    }

    #[test]
    fn an_older_function_that_loses_its_last_use_is_told() {
        let cart = ("shop/cart.py", "def price_label(x):\n    return x\n");
        let change = [(
            "shop/page.py",
            "from shop.cart import price_label\nshow(price_label(1))\n",
            "show(1)\n",
        )];
        assert_eq!(found(&change, &[cart]), [("price_label".into(), 1, true)]);
        let other = ("bill.py", "from shop.cart import price_label\n");
        assert_eq!(found(&change, &[cart, other]), []);
    }

    #[test]
    fn what_a_framework_finds_by_itself_is_left_alone() {
        for (path, code) in [
            ("shop/a.py", "@task\ndef lonely():\n    pass\n"),
            ("shop/a.py", "class Order(Model):\n    pass\n"),
            ("shop/migrations/a.py", "def lonely():\n    pass\n"),
            ("shop/tests/a.py", "def lonely():\n    pass\n"),
            (
                "src/pages/a.tsx",
                "export function Lonely() { return 1; }\n",
            ),
            (
                "src/a.tsx",
                "export default function Lonely() { return 1; }\n",
            ),
            ("src/a.go", "package a\n\nfunc lonely() {}\n"),
        ] {
            assert_eq!(found(&[(path, "", code)], &[]), [], "{path} {code}");
        }
        let script = "export function lonely() {\n  return 1;\n}\n";
        assert_eq!(found(&[("src/a.ts", "", script)], &[]).len(), 1);
        // Nobody has read what the component uses.
        let main = ("src/main.ts", "import App from './App.vue';\n");
        assert_eq!(found(&[("src/a.ts", "", script)], &[main]), []);
    }

    fn found_in_scripts(others: &[(&str, &str)]) -> usize {
        let script = "export function lonely() {\n  return 1;\n}\n";
        found(&[("src/a.ts", "", script)], others).len()
    }

    #[test]
    fn a_part_of_a_repository_proves_nothing() {
        let mut part = change(&[("shop/cart.py", "", NEW)], &[]);
        part.codebase = part.codebase.as_part();
        assert_eq!(find_unused(&part), []);

        let script = "export function lonely() {\n  return 1;\n}\n";
        let files = [("src/a.ts", "", script), ("shop/cart.py", "", NEW)];
        let mut own = change(&files, &[]);
        own.codebase = own.codebase.missing_scripts();
        let found = find_unused(&own).into_iter().map(|own| own.path);
        assert!(found.into_iter().all(|path| path == "shop/cart.py"));
        // A plain script that was read counts like any other.
        let user = ("src/old.js", "import { lonely } from './a';\n");
        assert_eq!(found_in_scripts(&[user]), 0);
        assert_eq!(found_in_scripts(&[]), 1);
        for (path, can) in [
            ("a/b.js", true),
            ("App.vue", true),
            ("jest.config.js", false),
            ("a.py", false),
        ] {
            assert_eq!(Codebase::can_use_scripts(path), can, "{path}");
        }
    }
}

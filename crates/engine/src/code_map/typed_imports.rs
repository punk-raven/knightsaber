//! Finds the files that imports in Go, Rust and Java mean, from the paths of a few files alone. What
//! a module or a crate is called is not known here, so the longest end that fits counts.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::outline::Family;
use crate::related::is_test;

/// Names like `utils` say too little when more files than this have them.
const MAX_CANDIDATES: usize = 50;
/// A longer list of names comes only from a program.
const MAX_USE_BYTES: usize = 4_000;
/// Names behind these say nothing about a file any more.
const MAX_PARTS: usize = 20;
/// Files that stand for the folder they are in.
const FOLDER_FILES: [&str; 3] = ["mod", "lib", "main"];
/// Folders in which each file is a Rust crate of its own.
const CRATE_FOLDERS: [&str; 4] = ["bin", "tests", "examples", "benches"];

/// `import "a/b"`, also with a name, or `import (` with all lines to its end.
static GO: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)^import\s*(?:\(([^)]*)\)|([^\n(]*))"));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| pattern(r#"["`]([^"`\n]+)["`]"#));
/// `import static com.acme.Cart.total;` or `import com.acme.*;`.
static JAVA: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^\s*import\s+(?:static\s+)?([\w.]+?)(\.\*)?\s*;"));
/// `mod cart;` or `pub(crate) use crate::cart::{Cart, tax};`.
static RUST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?m)^\s*(?:pub(?:\([^)\n]*\))?\s+)?(?:mod\s+(?:r#)?(\w+)\s*;|use\s+([^;]+);)")
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"\w+|[{},*]"));

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the pattern for imports is valid")
}

/// The parts of a path, and the file they lead to.
type Place<'a> = (Vec<&'a str>, usize);

/// Files of typed languages by what an import can call them.
#[derive(Default)]
pub(super) struct TypedFiles<'a> {
    /// The parts of each Go folder and each Java class, by the last one.
    by_end: HashMap<(Family, &'a str), Vec<Place<'a>>>,
    /// The files of each Java package, by the last part of its folder.
    java_folders: HashMap<&'a str, Vec<Place<'a>>>,
    /// Rust modules by their parts, such as `core/src/tax` for `core/src/tax/mod.rs`.
    modules: HashMap<Vec<&'a str>, Vec<usize>>,
    /// The folders with the code of each Rust crate, by the name of the folder around them.
    crates: HashMap<String, Vec<Vec<&'a str>>>,
}

impl<'a> TypedFiles<'a> {
    pub fn new(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut files = Self::default();
        let paths: Vec<&str> = paths.into_iter().collect();
        let libraries: HashSet<&str> = paths
            .iter()
            .filter_map(|path| path.strip_suffix("lib.rs"))
            .collect();
        for (index, path) in paths.iter().copied().enumerate() {
            let Some(family) = Family::of(path).filter(|family| family.is_typed()) else {
                continue;
            };
            let (folder, name) = split(path);
            let mut whole = folder.clone();
            whole.push(name);
            match family {
                // No other package can import a test.
                Family::Go if is_test(path) => {}
                // The library next to it has the modules, and nothing can import a program.
                Family::Rust
                    if path
                        .strip_suffix("main.rs")
                        .is_some_and(|own| libraries.contains(own)) => {}
                Family::Go => files.add_end(family, folder, index),
                Family::Java => {
                    if let Some(last) = folder.last() {
                        let own = files.java_folders.entry(last).or_default();
                        own.push((folder, index));
                    }
                    files.add_end(family, whole, index);
                }
                _ => {
                    let module = if FOLDER_FILES.contains(&name) {
                        folder
                    } else {
                        whole
                    };
                    files.add_crate(&module);
                    files.modules.entry(module).or_default().push(index);
                }
            }
        }
        files
    }

    fn add_crate(&mut self, module: &[&'a str]) {
        let source = module.iter().position(|part| *part == "src");
        let Some(at) = source.filter(|at| *at > 0) else {
            return;
        };
        let name = module[at - 1].replace('-', "_");
        let roots = self.crates.entry(name).or_default();
        let root = &module[..=at];
        if !roots.iter().any(|own| own == root) {
            roots.push(root.to_vec());
        }
    }

    fn add_end(&mut self, family: Family, parts: Vec<&'a str>, index: usize) {
        if let Some(last) = parts.last() {
            let own = self.by_end.entry((family, last)).or_default();
            own.push((parts, index));
        }
    }

    /// The files that the imports in the `text` of the file at `path` mean.
    pub fn imported(&self, family: Family, path: &str, text: &str) -> Vec<usize> {
        match family {
            Family::Go => self.go(text),
            Family::Java => self.java(text),
            Family::Rust => self.rust(path, text),
            _ => Vec::new(),
        }
    }

    fn go(&self, text: &str) -> Vec<usize> {
        let blocks = GO.captures_iter(text);
        let blocks = blocks.filter_map(|own| own.get(1).or_else(|| own.get(2)));
        let names = blocks.flat_map(|own| QUOTED.captures_iter(own.as_str()));
        let mut found = Vec::new();
        for name in names.filter_map(|own| own.get(1)) {
            let parts: Vec<&str> = name.as_str().split('/').collect();
            // Names without a dot are kept for the packages that come with Go.
            if !parts[0].contains('.') {
                continue;
            }
            let last = parts[parts.len() - 1];
            let Some(ends) = self.by_end.get(&(Family::Go, last)) else {
                continue;
            };
            let shared = |own: &[&str]| {
                let pairs = own.iter().rev().zip(parts.iter().rev());
                pairs.take_while(|(one, other)| one == other).count()
            };
            let longest = ends.iter().map(|(own, _)| shared(own)).max();
            let own = ends.iter().filter(|(own, _)| Some(shared(own)) == longest);
            extend_with_few(&mut found, own.map(|(_, index)| *index).collect());
        }
        found
    }

    fn java(&self, text: &str) -> Vec<usize> {
        let mut found = Vec::new();
        for import in JAVA.captures_iter(text) {
            let parts: Vec<&str> = import[1].split('.').collect();
            // What stands behind a class is something in it.
            let mut ends = (2..=parts.len()).rev().map(|end| &parts[..end]);
            let class = ends.find_map(|own| {
                let known = self.by_end.get(&(Family::Java, *own.last()?))?;
                let fitting = known.iter().filter(|(path, _)| path.ends_with(own));
                let fitting: Vec<usize> = fitting.map(|(_, index)| *index).collect();
                (!fitting.is_empty()).then_some(fitting)
            });
            let package = || {
                let last = parts.last().filter(|_| import.get(2).is_some())?;
                let known = self.java_folders.get(last)?.iter();
                let fitting = known.filter(|(folder, _)| folder.ends_with(&parts));
                Some(fitting.map(|(_, index)| *index).collect())
            };
            extend_with_few(&mut found, class.or_else(package).unwrap_or_default());
        }
        found
    }

    fn rust(&self, path: &str, text: &str) -> Vec<usize> {
        let (folder, name) = split(path);
        let mut own = folder.clone();
        if !FOLDER_FILES.contains(&name) {
            own.push(name);
        }
        let is_crate = folder.last().is_some_and(|own| CRATE_FOLDERS.contains(own));
        let mut found = Vec::new();
        for item in RUST.captures_iter(text) {
            if let Some(name) = item.get(1) {
                let child = |folder: &[&str]| self.module(folder, &[name.as_str()]);
                let mut inside = child(&own);
                // The modules of a crate that is one file stand next to it.
                if inside.is_empty() && is_crate {
                    inside = child(&folder);
                }
                extend_with_few(&mut found, inside);
            } else if let Some(tree) = item.get(2) {
                for used in used_paths(tree.as_str()) {
                    extend_with_few(&mut found, self.used(&own, &used));
                }
            }
        }
        found
    }

    /// The module that a path in a `use` leads to, seen from the module `own`.
    fn used(&self, own: &[&str], path: &[&str]) -> Vec<usize> {
        let (Some(first), rest) = (path.first(), path.get(1..).unwrap_or_default()) else {
            return Vec::new();
        };
        let source = own.iter().rposition(|part| *part == "src");
        match *first {
            "std" | "core" | "alloc" => Vec::new(),
            "self" => self.module(own, rest),
            "crate" => {
                let end = source.map_or(own.len(), |at| at + 1);
                self.module_or_root(&own[..end], rest)
            }
            "super" => {
                let more = rest.iter().take_while(|part| **part == "super").count();
                let end = own.len().saturating_sub(1 + more);
                self.module_or_root(&own[..end], &rest[more..])
            }
            name => {
                let inside = self.module(own, path);
                if !inside.is_empty() {
                    return inside;
                }
                let other = self.crate_like(name, rest);
                if !other.is_empty() {
                    return other;
                }
                // A test or a program names the library that it stands next to.
                let crates = own.iter().rposition(|part| CRATE_FOLDERS.contains(part));
                let Some(end) = source.or(crates) else {
                    return Vec::new();
                };
                let mut library = own[..end].to_vec();
                library.push("src");
                self.module(&library, rest)
            }
        }
    }

    /// The deepest module that `path` names below `from`. What stands behind it is something in it.
    fn module(&self, from: &[&str], path: &[&str]) -> Vec<usize> {
        let mut parts = [from, path].concat();
        while parts.len() > from.len() {
            if let Some(found) = self.modules.get(&parts) {
                return found.clone();
            }
            parts.pop();
        }
        Vec::new()
    }

    fn module_or_root(&self, from: &[&str], path: &[&str]) -> Vec<usize> {
        let inside = self.module(from, path);
        if inside.is_empty() {
            return self.modules.get(from).cloned().unwrap_or_default();
        }
        inside
    }

    /// The module `path` of the crate `name`, whose folder often leaves out the first words.
    fn crate_like(&self, name: &str, path: &[&str]) -> Vec<usize> {
        let ends = name.match_indices('_').map(|(at, _)| &name[at + 1..]);
        let mut known = std::iter::once(name)
            .chain(ends)
            .filter_map(|end| self.crates.get(end));
        // Several can have such a name.
        match known.next().map(Vec::as_slice) {
            Some([root]) => self.module_or_root(root, path),
            _ => Vec::new(),
        }
    }
}

/// The folder in parts, and the name of the file without its ending.
fn split(path: &str) -> (Vec<&str>, &str) {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folder = folder.split('/').filter(|part| !part.is_empty()).collect();
    (folder, name.rsplit_once('.').map_or(name, |(name, _)| name))
}

fn extend_with_few(found: &mut Vec<usize>, own: Vec<usize>) {
    if own.len() <= MAX_CANDIDATES {
        found.extend(own);
    }
}

/// Writes out `a::{b, c::{self, d as e}}` as `a::b`, `a::c` and `a::c::d`.
fn used_paths(tree: &str) -> Vec<Vec<&str>> {
    let mut paths = Vec::new();
    if tree.len() > MAX_USE_BYTES {
        return paths;
    }
    let mut path: Vec<&str> = Vec::new();
    let mut around: Vec<usize> = Vec::new();
    let (mut is_named, mut is_other_name) = (false, false);
    for token in TOKEN.find_iter(tree).map(|token| token.as_str()) {
        match token {
            "{" => {
                around.push(path.len());
                is_named = false;
            }
            "," | "}" => {
                if is_named {
                    paths.push(path.clone());
                }
                path.truncate(around.last().copied().unwrap_or_default());
                is_named = false;
                if token == "}" {
                    around.pop();
                }
            }
            "as" => is_other_name = true,
            _ if is_other_name => is_other_name = false,
            // `a::{self}` and `a::*` mean `a`.
            "self" if !path.is_empty() => is_named = true,
            "*" => is_named = true,
            // Before a name that is also a word of the language.
            "r" if tree.contains("r#") => {}
            name => {
                if path.len() < MAX_PARTS {
                    path.push(name);
                }
                is_named = true;
            }
        }
    }
    if is_named {
        paths.push(path);
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(paths: &[&str], text: &str) -> Vec<usize> {
        let family = Family::of(paths[0]).unwrap();
        let files = TypedFiles::new(paths.iter().copied());
        let mut found = files.imported(family, paths[0], text);
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn go_imports_mean_all_files_of_a_folder() {
        let user = |text| {
            found(
                &[
                    "shop/till.go",
                    "tax/rate.go",
                    "tax/table.go",
                    "tax/rate_test.go",
                    "old/tax/rate.go",
                    "json/read.go",
                ],
                text,
            )
        };
        assert_eq!(user("import \"github.com/acme/shop/tax\""), [1, 2, 4]);
        assert_eq!(user("import \"github.com/acme/shop/old/tax\""), [4]);
        let block =
            "package shop\n\nimport (\n\t\"encoding/json\"\n\n\tt \"acme.test/old/tax\"\n)\n";
        assert_eq!(user(block), [4]);
        assert_eq!(user("import . `acme.test/json`"), [5]);
        assert_eq!(user("import \"acme.test/other\""), [0; 0]);
        assert_eq!(user("var x = \"acme.test/tax\""), [0; 0]);
    }

    #[test]
    fn java_imports_mean_a_class_or_a_package() {
        let user = |text| {
            found(
                &[
                    "src/main/java/com/acme/Till.java",
                    "src/main/java/com/acme/cart/Cart.java",
                    "src/main/java/com/acme/cart/Item.java",
                    "src/main/java/com/other/Cart.java",
                ],
                text,
            )
        };
        assert_eq!(user("import com.acme.cart.Cart;"), [1]);
        assert_eq!(user("import com.acme.cart.Cart.Line;"), [1]);
        assert_eq!(user("import static com.acme.cart.Cart.total;"), [1]);
        assert_eq!(user("import static com.acme.cart.Cart.*;"), [1]);
        assert_eq!(user("import com.acme.cart.*;"), [1, 2]);
        assert_eq!(user("import org.else.Cart;"), [0; 0]);
        assert_eq!(user("// import com.acme.cart.Cart;"), [0; 0]);
    }

    #[test]
    fn rust_imports_follow_the_modules_of_a_crate() {
        let paths = [
            "crates/shop/src/lib.rs",
            "crates/shop/src/cart.rs",
            "crates/shop/src/cart/line.rs",
            "crates/shop/src/tax/mod.rs",
            "crates/shop/src/tax/rate.rs",
            "crates/core/src/lib.rs",
            "crates/core/src/money.rs",
            "crates/shop/tests/buy.rs",
            "crates/shop/tests/common/mod.rs",
            "crates/shop/src/main.rs",
        ];
        let from = |path: &str, text: &str| {
            let files = TypedFiles::new(paths);
            let mut found = files.imported(Family::Rust, path, text);
            found.sort_unstable();
            found.dedup();
            found
        };
        let lib = |text| from(paths[0], text);
        assert_eq!(lib("mod cart;\npub(crate) mod tax;"), [1, 3]);
        assert_eq!(lib("mod tests {}\npub use cart::Cart;"), [1]);
        let cart = |text| from(paths[1], text);
        assert_eq!(cart("mod line;"), [2]);
        assert_eq!(cart("use crate::tax::rate::Rate;"), [4]);
        assert_eq!(
            cart("use crate::{\n    tax::{self, rate as r},\n    Till,\n};"),
            [0, 3, 4]
        );
        assert_eq!(cart("use self::line::*;"), [2]);
        let rate = |text| from(paths[4], text);
        assert_eq!(rate("use super::Table;"), [3]);
        assert_eq!(rate("use super::super::cart::Cart;"), [1]);
        assert_eq!(rate("use acme_core::money::Cents;"), [6]);
        assert_eq!(
            rate("use core::fmt;\nuse std::money;\nuse serde::de;"),
            [0; 0]
        );
        let program = |text| from(paths[9], text);
        assert_eq!(program("use shop::Till;"), [0]);
        let test = |text| from(paths[7], text);
        assert_eq!(test("mod common;\nuse shop::cart::Cart;"), [1, 8]);
        assert_eq!(test("use other_name::tax::rate;"), [4]);
    }

    #[test]
    fn odd_lists_of_names_end() {
        assert_eq!(used_paths("a::{b, c::{self, d as e}}, f").len(), 4);
        assert_eq!(used_paths("}}},,,{{{"), Vec::<Vec<&str>>::new());
        let deep = "a::{".repeat(900);
        assert!(used_paths(&deep).is_empty());
        assert!(used_paths(&"a, ".repeat(2_000)).is_empty());
    }
}

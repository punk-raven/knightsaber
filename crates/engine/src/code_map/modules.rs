//! Finds the file that an import means, from the paths alone.

use std::collections::HashMap;

use super::outline::Family;
use crate::knowledge::resolve;

/// Folders that a package leaves out of its name.
const LEFT_OUT: [&str; 4] = ["src", "lib", "dist", "source"];
/// Files that stand for their folder.
const FOLDER_FILES: [&str; 2] = ["index", "__init__"];
/// Names like `utils` say too little when more files than this have them.
const MAX_CANDIDATES: usize = 50;

/// The modules of a repository by their path.
#[derive(Default)]
pub(super) struct Modules {
    exact: HashMap<String, Vec<usize>>,
    /// The parts of each path that a package name can have, by the last one.
    by_end: HashMap<String, Vec<(Vec<String>, usize)>>,
}

impl Modules {
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut modules = Self::default();
        for (index, path) in paths.into_iter().enumerate() {
            // Those have packages of their own.
            if Family::of(path).is_some_and(Family::is_typed) {
                continue;
            }
            let module = module_path(path);
            modules
                .exact
                .entry(place(path).to_owned())
                .or_default()
                .push(index);
            let parts = named_parts(module.split('/'));
            if let Some(last) = parts.last() {
                let ends = modules.by_end.entry(last.clone()).or_default();
                ends.push((parts, index));
            }
        }
        modules
    }

    /// The files that `module` can mean in the file at `from`. Empty for code from elsewhere, and
    /// when too many could be meant.
    pub fn find(&self, from: &str, module: &str) -> Vec<usize> {
        let family = Family::of(from);
        let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
        let dots = module.len() - module.trim_start_matches('.').len();
        if family == Some(Family::Python) && dots > 0 {
            let rest = module[dots..].replace('.', "/");
            return self.beside(folder, &format!("{}{rest}", "../".repeat(dots - 1)));
        }
        if module.starts_with('.') {
            return self.beside(folder, module);
        }
        let parts = match family {
            Some(Family::Python) => named_parts(module.split('.')),
            _ => named_parts(without_ending(module).split('/')),
        };
        let Some(ends) = parts.last().and_then(|last| self.by_end.get(last)) else {
            return Vec::new();
        };
        // A package or an alias can stand for the first parts, so the longest end that fits counts.
        let fitting = (0..parts.len()).map(|from| {
            let end = &parts[from..];
            let ends = ends.iter().filter(|(path, _)| path.ends_with(end));
            ends.map(|(_, index)| *index).collect::<Vec<_>>()
        });
        let found = fitting.into_iter().find(|found| !found.is_empty());
        found
            .filter(|found| found.len() <= MAX_CANDIDATES)
            .unwrap_or_default()
    }

    fn beside(&self, folder: &str, relative: &str) -> Vec<usize> {
        let Some(path) = resolve(folder, relative) else {
            return Vec::new();
        };
        let exact = || self.exact.get(&path);
        // A name such as `cart.service` ends in something that is no ending of a file.
        let found = exact().or_else(|| self.exact.get(place(&path)));
        found.cloned().unwrap_or_default()
    }
}

/// The path without its ending, and without a file that stands for its folder.
pub(super) fn module_path(path: &str) -> &str {
    let path = without_ending(path);
    match path.rsplit_once('/') {
        Some((folder, file)) if FOLDER_FILES.contains(&file) => folder,
        _ => path,
    }
}

/// Like [`module_path`], and empty for a file that stands for the whole repository.
fn place(path: &str) -> &str {
    let path = module_path(path);
    if FOLDER_FILES.contains(&path) {
        ""
    } else {
        path
    }
}

fn without_ending(path: &str) -> &str {
    let is_code = Family::of(path).is_some();
    let ending = path.rsplit_once('.').filter(|_| is_code);
    ending.map_or(path, |(rest, _)| rest)
}

fn named_parts<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<String> {
    parts
        .filter(|part| !part.is_empty() && !LEFT_OUT.contains(part))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATHS: [&str; 8] = [
        "packages/core/src/agent/index.ts",
        "packages/core/src/agent/run.service.ts",
        "packages/ui/src/index.tsx",
        "web/app/agent.tsx",
        "src/shop/tax.py",
        "src/shop/__init__.py",
        "src/shop/cart/total.py",
        "scripts/build.js",
    ];

    fn find(from: &str, module: &str) -> Vec<&'static str> {
        let found = Modules::new(PATHS).find(from, module);
        found.into_iter().map(|index| PATHS[index]).collect()
    }

    #[test]
    fn a_relative_import_means_one_file() {
        let core = "packages/core/src/main.ts";
        assert_eq!(find(core, "./agent"), [PATHS[0]]);
        assert_eq!(find(core, "./agent/index.js"), [PATHS[0]]);
        assert_eq!(find(core, "./agent/run.service"), [PATHS[1]]);
        assert_eq!(find(core, "../../../scripts/build"), [PATHS[7]]);
        assert_eq!(find(core, "../../../../../x"), [""; 0]);
        let total = "src/shop/cart/total.py";
        assert_eq!(find(total, "..tax"), [PATHS[4]]);
        assert_eq!(find(total, ".."), [PATHS[5]]);
        assert_eq!(find(total, ".total"), [PATHS[6]]);
    }

    #[test]
    fn a_file_in_the_root_can_stand_for_the_repository() {
        let modules = Modules::new(["index.js", "test/a.js", "b.js"]);
        for (from, module) in [
            ("test/a.js", ".."),
            ("test/a.js", "../"),
            ("test/a.js", "../index"),
            ("b.js", "."),
            ("b.js", "./"),
        ] {
            assert_eq!(modules.find(from, module), [0], "{from} {module}");
        }
        assert_eq!(modules.find("test/a.js", "."), [0; 0]);
    }

    #[test]
    fn a_package_or_an_alias_can_stand_for_the_first_folders() {
        let other = "apps/site/page.tsx";
        assert_eq!(find(other, "@acme/core/agent"), [PATHS[0]]);
        assert_eq!(find(other, "@acme/ui"), [PATHS[2]]);
        assert_eq!(find(other, "@/app/agent"), [PATHS[3]]);
        assert_eq!(find("tests/a.py", "shop.cart.total"), [PATHS[6]]);
        assert_eq!(find("tests/a.py", "shop"), [PATHS[5]]);
        assert_eq!(find(other, "react"), [""; 0]);
    }
}

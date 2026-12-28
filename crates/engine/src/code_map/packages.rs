//! Finds the package or module that a file of a typed language is in, and the one that a path in the
//! code means. Only what the repository says itself counts, so that code from elsewhere with a
//! similar path is never taken for it.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use super::outline::Family;
use crate::related::SourceFile;

/// Folders with code from elsewhere, or code that a program wrote.
const FOREIGN: [&str; 7] = [
    "node_modules",
    "vendor",
    "third_party",
    "dist",
    "build",
    "generated",
    "testdata",
];
/// Lines at the start of a file that can say that a program wrote it.
const NOTICE_LINES: usize = 10;
/// Lines at the start of a Java file that can stand before its package, such as a license.
const LICENSE_LINES: usize = 200;
/// Folders in which each file or folder is a Rust crate of its own.
const CRATE_FOLDERS: [&str; 4] = ["src/bin/", "tests/", "examples/", "benches/"];

/// Whether this file is one that says what a Go module or a Rust crate is called.
pub(crate) fn is_manifest(path: &str) -> bool {
    matches!(path.rsplit('/').next(), Some("go.mod" | "Cargo.toml"))
}

/// Whether a file of a typed language belongs to the repository itself.
pub(crate) fn is_own(path: &str) -> bool {
    !path.split('/').any(|part| FOREIGN.contains(&part))
}

/// The packages of a repository. The name of each begins with its language.
#[derive(Default)]
pub(super) struct Packages {
    of: Vec<Option<Rc<str>>>,
    files: HashMap<Rc<str>, Vec<usize>>,
    /// The name and folder of each Go module, the longest name first.
    go_modules: Vec<(String, String)>,
    /// The name and folder of each Rust crate, the longest folder first.
    crates: Vec<(String, String)>,
}

impl Packages {
    pub fn new<'f>(
        files: &[&SourceFile],
        manifests: impl IntoIterator<Item = &'f SourceFile>,
    ) -> Self {
        let mut packages = Self::default();
        for manifest in manifests.into_iter().filter(|own| is_own(&own.path)) {
            let (folder, name) = manifest
                .path
                .rsplit_once('/')
                .unwrap_or(("", &manifest.path));
            let folder = folder.to_owned();
            if name == "go.mod" {
                let module = go_module(&manifest.content).map(|module| (module, folder));
                packages.go_modules.extend(module);
            } else {
                let found = crate_name(&manifest.content).map(|name| (name, folder));
                packages.crates.extend(found);
            }
        }
        packages
            .go_modules
            .sort_by_key(|(name, _)| Reverse(name.len()));
        packages
            .crates
            .sort_by_key(|(_, folder)| Reverse(folder.len()));
        for (index, file) in files.iter().enumerate() {
            let package: Option<Rc<str>> = packages.name(file).map(Into::into);
            if let Some(package) = &package {
                let own = packages.files.entry(Rc::clone(package)).or_default();
                own.push(index);
            }
            packages.of.push(package);
        }
        packages
    }

    pub fn of(&self, file: usize) -> Option<&Rc<str>> {
        self.of.get(file)?.as_ref()
    }

    pub fn files(&self, package: &str) -> &[usize] {
        self.files.get(package).map_or(&[], Vec::as_slice)
    }

    /// All files whose code can add methods to a type of this package.
    pub fn files_around(&self, package: &str) -> Vec<usize> {
        if !package.starts_with("rust:") {
            return self.files(package).to_vec();
        }
        let root = self.root(package);
        let is_inside = |own: &str| {
            let rest = root.and_then(|root| own.strip_prefix(root));
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let all = self.of.iter().enumerate();
        let all = all.filter(|(_, own)| own.as_deref().is_some_and(is_inside));
        all.map(|(index, _)| index).collect()
    }

    /// The package that a Go import or a Java package name means.
    pub fn find(&self, family: Family, name: &str) -> Option<Rc<str>> {
        let package = match family {
            Family::Go => {
                let fits = |module: &str| {
                    let rest = name.strip_prefix(module)?;
                    (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_matches('/'))
                };
                let mut modules = self.go_modules.iter();
                let (rest, folder) =
                    modules.find_map(|(module, folder)| Some((fits(module)?, folder)))?;
                let slash = if rest.is_empty() || folder.is_empty() {
                    ""
                } else {
                    "/"
                };
                format!("go:{folder}{slash}{rest}")
            }
            Family::Java => format!("java:{name}"),
            _ => return None,
        };
        self.known(&package)
    }

    /// The Rust module `name` directly inside of another one.
    pub fn child(&self, package: &str, name: &str) -> Option<Rc<str>> {
        let inside = self.known(&format!("{package}/{name}"));
        inside.or_else(|| {
            // The modules of a crate that is one file stand next to it.
            let (folder, _) = package.rsplit_once('/')?;
            let is_crate = self.root(package) == Some(package);
            let beside = is_crate && !package.ends_with("/src");
            beside.then(|| self.known(&format!("{folder}/{name}")))?
        })
    }

    pub fn parent(&self, package: &str) -> Option<Rc<str>> {
        let is_root = self.root(package)? == package;
        let (parent, _) = package.rsplit_once('/').filter(|_| !is_root)?;
        // A folder does not need a file of its own.
        Some(self.known(parent).unwrap_or_else(|| parent.into()))
    }

    /// The crate that a Rust module belongs to.
    pub fn root<'p>(&self, package: &'p str) -> Option<&'p str> {
        let path = package.strip_prefix("rust:")?;
        let (_, folder) = self.crates.iter().find(|(_, folder)| is_in(path, folder))?;
        let start = if folder.is_empty() {
            0
        } else {
            folder.len() + 1
        };
        let rest = path.get(start..)?;
        let long = CRATE_FOLDERS.iter().find(|own| rest.starts_with(**own));
        let end = match long {
            Some(long) => long.len() + rest[long.len()..].split('/').next()?.len(),
            None => rest.split('/').next()?.len(),
        };
        package.get(.."rust:".len() + start + end)
    }

    /// The crate of the repository with this name. `None` when there are several.
    pub fn crate_named(&self, name: &str) -> Option<Rc<str>> {
        let mut fitting = self.crates.iter().filter(|(own, _)| own == name);
        let (_, folder) = fitting.next()?;
        let slash = if folder.is_empty() { "" } else { "/" };
        let only = fitting.next().is_none();
        only.then(|| self.known(&format!("rust:{folder}{slash}src")))?
    }

    fn known(&self, package: &str) -> Option<Rc<str>> {
        let (package, _) = self.files.get_key_value(package)?;
        Some(Rc::clone(package))
    }

    fn name(&self, file: &SourceFile) -> Option<String> {
        let family = Family::of(&file.path).filter(|family| family.is_typed())?;
        if !is_own(&file.path) || is_generated(&file.content) {
            return None;
        }
        let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        match family {
            Family::Go => Some(format!("go:{folder}")),
            Family::Java => {
                let mut lines = file.content.lines().take(LICENSE_LINES);
                let package = lines.find_map(|line| line.trim_start().strip_prefix("package "));
                let package = package.and_then(|rest| rest.split(';').next());
                Some(format!("java:{}", package.unwrap_or_default().trim()))
            }
            _ => self.rust_module(&file.path),
        }
    }

    fn rust_module(&self, path: &str) -> Option<String> {
        let path = path.strip_suffix(".rs")?;
        let whole = format!("rust:{path}");
        let root = self.root(&whole)?;
        let short = whole.strip_suffix("/mod").or_else(|| {
            // Only the first file of a crate stands for its folder.
            let first = whole.strip_suffix("/lib");
            let first = first.or_else(|| whole.strip_suffix("/main"));
            first.filter(|own| *own == root)
        });
        Some(short.unwrap_or(&whole).to_owned())
    }
}

fn is_in(path: &str, folder: &str) -> bool {
    let rest = path.strip_prefix(folder);
    folder.is_empty() || rest.is_some_and(|rest| rest.starts_with('/'))
}

pub(super) fn is_generated(content: &str) -> bool {
    content.lines().take(NOTICE_LINES).any(|line| {
        line.contains("@generated")
            || line.contains("Code generated") && line.contains("DO NOT EDIT")
    })
}

fn go_module(manifest: &str) -> Option<String> {
    let mut lines = manifest.lines();
    let name = lines.find_map(|line| line.trim().strip_prefix("module "))?;
    let name = name.split("//").next()?.trim().trim_matches(['"', '`']);
    (!name.is_empty()).then(|| name.to_owned())
}

/// The name that code uses for the crate of a `Cargo.toml`. `None` for one without a crate.
fn crate_name(manifest: &str) -> Option<String> {
    let (mut section, mut package, mut library) = ("", None, None);
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line.split('#').next().unwrap_or_default().trim();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().strip_prefix('"');
        let value = value.and_then(|value| value.split('"').next());
        match (section, key.trim()) {
            ("[package]", "name") => package = value,
            ("[lib]", "name") => library = value,
            _ => {}
        }
    }
    let name = library.or(package).filter(|_| package.is_some())?;
    Some(name.replace('-', "_"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> SourceFile {
        SourceFile {
            path: path.into(),
            content: content.into(),
        }
    }

    fn packages(files: &[SourceFile]) -> Packages {
        let code: Vec<&SourceFile> = files.iter().collect();
        Packages::new(&code, files.iter().filter(|own| is_manifest(&own.path)))
    }

    #[test]
    fn a_go_import_means_a_folder_of_the_module_with_the_longest_name() {
        let all = packages(&[
            file("go.mod", "module github.com/acme/shop // ours\n\ngo 1.24\n"),
            file("tools/go.mod", "module \"github.com/acme/shop/tools\"\n"),
            file("shop.go", "package shop\n"),
            file("tax/rate.go", "package tax\n"),
            file("tools/tax/run.go", "package tax\n"),
        ]);
        let find = |name: &str| all.find(Family::Go, name);
        assert_eq!(find("github.com/acme/shop").as_deref(), Some("go:"));
        assert_eq!(find("github.com/acme/shop/tax").as_deref(), Some("go:tax"));
        let tools = find("github.com/acme/shop/tools/tax");
        assert_eq!(tools.as_deref(), Some("go:tools/tax"));
        assert_eq!(find("github.com/other/tax"), None);
        assert_eq!(find("github.com/acme/shopping/tax"), None);
    }

    #[test]
    fn rust_modules_follow_the_files_of_their_crate() {
        let all = packages(&[
            file("Cargo.toml", "[workspace]\nmembers = [\"core\"]\n"),
            file("core/Cargo.toml", "[package]\nname = \"acme-core\"\n"),
            file(
                "app/Cargo.toml",
                "[package]\nname = \"app\"\n[lib]\nname = \"shop\"\n",
            ),
            file("core/src/lib.rs", ""),
            file("core/src/tax/mod.rs", ""),
            file("core/src/tax/rate.rs", ""),
            file("app/src/main.rs", ""),
            file("app/tests/buy.rs", ""),
            file("app/tests/common/mod.rs", ""),
            file("loose.rs", ""),
        ]);
        let of = |index: usize| all.of(index).map(|own| &**own);
        assert_eq!(of(3), Some("rust:core/src"));
        assert_eq!(of(4), Some("rust:core/src/tax"));
        assert_eq!(of(9), None);
        let rate = all.child("rust:core/src/tax", "rate");
        assert_eq!(rate.as_deref(), Some("rust:core/src/tax/rate"));
        assert_eq!(all.root("rust:core/src/tax/rate"), Some("rust:core/src"));
        let parent = all.parent("rust:core/src/tax/rate");
        assert_eq!(parent.as_deref(), Some("rust:core/src/tax"));
        assert_eq!(all.parent("rust:core/src"), None);
        let common = all.child("rust:app/tests/buy", "common");
        assert_eq!(common.as_deref(), Some("rust:app/tests/common"));
        let named = |name: &str| all.crate_named(name);
        assert_eq!(named("acme_core").as_deref(), Some("rust:core/src"));
        assert_eq!(named("shop").as_deref(), Some("rust:app/src"));
        assert_eq!(named("app"), None);
    }

    #[test]
    fn java_packages_are_what_their_files_say() {
        let all = packages(&[
            file("a/src/Cart.java", "/* License */\npackage com.acme;\n"),
            file("b/Till.java", "package com.acme;\n"),
            file("vendor/Other.java", "package com.acme;\n"),
            file("Made.java", "// @generated\npackage com.acme;\n"),
        ]);
        let found = all.find(Family::Java, "com.acme").unwrap();
        assert_eq!(all.files(&found), [0, 1]);
        assert_eq!(all.find(Family::Java, "com.other"), None);
    }
}

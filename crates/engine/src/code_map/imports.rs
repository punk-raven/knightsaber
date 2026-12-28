//! Finds which of a few files import each other, without a parser and without a time limit, so that
//! the answer is always the same.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use knightsaber_core::diff::LineKind;
use regex::Regex;

use super::modules::{Modules, module_path};
use super::outline::Family;
use super::typed_imports::TypedFiles;
use crate::review::ChangedFile;

/// `from shop.cart import total` or `import shop.cart as cart, shop.tax`.
static PYTHON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]*(?:from[ \t]+([.\w]+)[ \t]+import[ \t]*(\([^)]*\)|[^\n]*)|import[ \t]+([^\n]+))",
    )
    .expect("the pattern for imports is valid")
});
/// What stands between the quotes of an import, an export or a `require`.
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:from|import|require)\s*\(?\s*["']([^"'\n]+)["']"#)
        .expect("the pattern for imports is valid")
});

/// Pairs of a file and one that it imports, by their positions.
pub(crate) fn imports_among(files: &[&ChangedFile]) -> Vec<(usize, usize)> {
    let paths = || files.iter().map(|file| file.diff.path.as_str());
    let modules = Modules::new(paths());
    let typed = TypedFiles::new(paths());
    let mut pairs = BTreeSet::new();
    for (index, file) in files.iter().enumerate() {
        let path = &file.diff.path;
        let Some(family) = Family::of(path) else {
            continue;
        };
        let changed;
        let text = match &file.content {
            Some(content) => content,
            None => {
                changed = new_text(file);
                &changed
            }
        };
        let is_same_family = |other: &usize| Family::of(&files[*other].diff.path) == Some(family);
        let mut found = match family {
            Family::Python => python_imports(text, path, &modules, files),
            Family::Go | Family::Rust | Family::Java => typed.imported(family, path, text),
            Family::Script => {
                let names = SCRIPT.captures_iter(text).filter_map(|found| found.get(1));
                names
                    .flat_map(|name| modules.find(path, name.as_str()))
                    .collect()
            }
        };
        found.retain(is_same_family);
        let found = found.into_iter().filter(|other| *other != index);
        pairs.extend(found.map(|other| (index, other)));
    }
    pairs.into_iter().collect()
}

fn python_imports(text: &str, path: &str, modules: &Modules, files: &[&ChangedFile]) -> Vec<usize> {
    let mut found = Vec::new();
    for import in PYTHON.captures_iter(text) {
        if let Some(names) = import.get(3) {
            let names = names.as_str().split(',');
            let names = names.filter_map(|name| name.split_whitespace().next());
            found.extend(names.flat_map(|name| modules.find(path, name)));
            continue;
        }
        let (Some(module), Some(names)) = (import.get(1), import.get(2)) else {
            continue;
        };
        let module = module.as_str();
        found.extend(modules.find(path, module));
        // A name can be a module of the package. Then its file lies in the folder of the package.
        let names = names.as_str().split(['(', ')', ',', '\n']);
        for name in names.filter_map(|name| name.split_whitespace().next()) {
            let dot = if module.ends_with('.') { "" } else { "." };
            let package = module.rsplit('.').next().unwrap_or_default();
            let end = format!("{package}/{name}");
            let inside = modules.find(path, &format!("{module}{dot}{name}"));
            found.extend(inside.into_iter().filter(|&index| {
                package.is_empty() || module_path(&files[index].diff.path).ends_with(&end)
            }));
        }
    }
    found
}

/// What the change shows of the new version.
fn new_text(file: &ChangedFile) -> String {
    let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let lines = lines.filter(|line| line.kind != LineKind::Removed);
    let lines: Vec<&str> = lines.map(|line| line.text.as_str()).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::{FileDiff, FileStatus};

    use super::*;

    fn pairs(files: &[(&str, &str)]) -> Vec<(usize, usize)> {
        let read = |has_content: bool| {
            let files = files.iter().map(|(path, content)| {
                let lines: String = content.lines().map(|line| format!("\n+{line}")).collect();
                let patch = format!("@@ -0,0 +1,{} @@{lines}", content.lines().count());
                let path = || (*path).to_owned();
                ChangedFile {
                    diff: FileDiff::from_hunks(path(), path(), FileStatus::Added, &patch).unwrap(),
                    content: has_content.then(|| (*content).to_owned()),
                    already_reviewed: false,
                }
            });
            let files: Vec<ChangedFile> = files.collect();
            imports_among(&Vec::from_iter(&files))
        };
        let found = read(true);
        assert_eq!(read(false), found);
        found
    }

    #[test]
    fn python_imports_are_found_in_all_their_forms() {
        let user = |text| {
            pairs(&[
                ("shop/pay.py", text),
                ("shop/cart/total.py", "x = 1"),
                ("shop/tax.py", "x = 1"),
                ("other/total.py", "x = 1"),
            ])
        };
        assert_eq!(user("from shop.cart.total import add"), [(0, 1)]);
        assert_eq!(user("from shop.cart import total as t"), [(0, 1)]);
        assert_eq!(user("import os, shop.tax as tax"), [(0, 2)]);
        assert_eq!(user("from . import tax"), [(0, 2)]);
        assert_eq!(
            user("from .cart import (\n    first,\n    total,\n)"),
            [(0, 1)]
        );
        assert_eq!(user("from elsewhere import total"), []);
        assert_eq!(user("x = 'import'"), []);
    }

    #[test]
    fn imports_of_typed_languages_are_found_too() {
        let go = "package a\n\nimport \"acme.test/shop/b\"";
        let rust = "use crate::b::B;";
        let java = "import com.b.B;";
        let files = [
            ("a/a.go", go),
            ("b/b.go", "package b"),
            ("b/b.rs", "x"),
            ("src/a.rs", rust),
            ("src/b.rs", "x"),
            ("com/a/A.java", java),
            ("com/b/B.java", "x"),
        ];
        assert_eq!(pairs(&files), [(0, 1), (3, 4), (5, 6)]);
    }

    #[test]
    fn script_imports_are_found_in_all_their_forms() {
        let user = |text| {
            pairs(&[
                ("web/page.tsx", text),
                ("web/cart.ts", "x"),
                ("web/ui/index.js", "x"),
                ("web/cart.py", "x"),
            ])
        };
        assert_eq!(user("import {\n  add,\n} from \"./cart\";"), [(0, 1)]);
        assert_eq!(user("export * from './cart.js'"), [(0, 1)]);
        assert_eq!(user("import './cart'"), [(0, 1)]);
        assert_eq!(user("const ui = require('./ui')"), [(0, 2)]);
        assert_eq!(user("const ui = await import(\"@/ui\")"), [(0, 2)]);
        assert_eq!(user("import React from \"react\""), []);
    }
}

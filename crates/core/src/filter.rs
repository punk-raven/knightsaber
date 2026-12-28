use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::diff::{FileDiff, FileStatus, PatchKind};

// The author of a pull request chooses the names of its files, so a new pattern must not match code
// that runs. Generated code belongs on the list of the owner.

const LOCK_FILES: &[&str] = &[
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "deno.lock",
    "uv.lock",
    "poetry.lock",
    "pdm.lock",
    "Pipfile.lock",
    "Cargo.lock",
    "go.sum",
    "go.work.sum",
    "composer.lock",
    "Gemfile.lock",
    "pubspec.lock",
    "Podfile.lock",
    "Package.resolved",
    "packages.lock.json",
    "gradle.lockfile",
    "flake.lock",
    ".terraform.lock.hcl",
];
/// Folders with code that a tool built or that comes from elsewhere.
const FOLDERS: &[&str] = &[
    "node_modules",
    "vendor",
    "dist",
    "build",
    ".next",
    "__snapshots__",
];
const DATA: &[&str] = &["min.css", "map", "snap", "ambr", "svg", "csv", "tsv"];
const MINIFIED: &str = "min.js";
/// What cannot run inside of [`FOLDERS`] either. Not JSON, because a `package.json` can name commands.
const DATA_IN_FOLDERS: &[&str] = &[
    "css", "md", "png", "jpg", "jpeg", "gif", "webp", "ico", "woff", "woff2", "ttf", "otf", "eot",
    "pdf",
];

/// Why the built-in list leaves out a file that can hold code that runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkippedCode<'a> {
    /// The outermost folder that the list names, with the path to it and a slash at the end.
    InFolder(&'a str),
    Minified,
}

impl<'a> SkippedCode<'a> {
    /// Returns `None` for data, and for a file that the list does not name.
    #[must_use]
    pub fn of(path: &'a str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let ends_with = |ending: &&str| {
            let stem = name.strip_suffix(ending);
            stem.is_some_and(|stem| stem.ends_with('.'))
        };
        if LOCK_FILES.contains(&name) || DATA.iter().any(ends_with) {
            return None;
        }
        let mut end = 0;
        for part in path[..path.len() - name.len()].split_terminator('/') {
            end += part.len() + 1;
            if FOLDERS.contains(&part) {
                let is_data = DATA_IN_FOLDERS.iter().any(ends_with);
                return (!is_data).then(|| Self::InFolder(&path[..end]));
            }
        }
        ends_with(&MINIFIED).then_some(Self::Minified)
    }
}

pub struct ReviewFilter {
    ignored: GlobSet,
}

impl ReviewFilter {
    pub fn new(extra_ignores: &[String]) -> Result<Self, globset::Error> {
        let mut builder = GlobSetBuilder::new();
        let built_in = [
            format!("**/{{{}}}", LOCK_FILES.join(",")),
            format!("**/{{{}}}/**", FOLDERS.join(",")),
            format!("**/*.{{{MINIFIED},{}}}", DATA.join(",")),
        ];
        for pattern in built_in.iter().chain(extra_ignores) {
            builder.add(Glob::new(pattern)?);
        }
        Ok(Self {
            ignored: builder.build()?,
        })
    }

    pub fn keeps(&self, file: &FileDiff) -> bool {
        let has_changes = match file.kind {
            PatchKind::Text => !file.hunks.is_empty(),
            PatchKind::TooLarge => true,
            PatchKind::Binary => false,
        };
        has_changes && file.status != FileStatus::Deleted && !self.ignores(&file.path)
    }

    /// Whether the path is that of a lock file, of generated code or of code from elsewhere.
    #[must_use]
    pub fn ignores(&self, path: &str) -> bool {
        self.ignored.is_match(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse;

    #[test]
    fn keeps_source_and_drops_noise() {
        let filter = ReviewFilter::new(&["docs/**".into()]).unwrap();
        let kept = |path: &str| {
            let text = format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+b\n"
            );
            filter.keeps(&parse(&text).unwrap()[0])
        };
        assert!(kept("apps/api/main.py"));
        assert!(kept("apps/web/builder.ts"));
        assert!(!kept("uv.lock"));
        assert!(!kept("apps/web/bun.lock"));
        assert!(!kept(".agents/vendor/tool/run.py"));
        assert!(!kept("docs/guide.md"));
    }

    #[test]
    fn lock_files_and_snapshots_are_ignored_and_code_that_runs_is_not() {
        let filter = ReviewFilter::new(&[]).unwrap();
        for path in [
            "composer.lock",
            "ios/Podfile.lock",
            "app/Package.resolved",
            "infra/.terraform.lock.hcl",
            "go.work.sum",
            "tests/snapshots/test_a.ambr",
        ] {
            assert!(filter.ignores(path), "{path}");
        }
        // Anyone can give their code such a name.
        for path in [
            "api/user.pb.go",
            "api/user_pb2.py",
            "web/__generated__/query.ts",
            "web/schema.generated.ts",
            "web/routeTree.gen.ts",
            "lib/user.g.dart",
            "src/generated/client.ts",
            // Mix runs its lock file as code.
            "mix.lock",
            "src/lock.py",
            "src/file.lock.ts",
        ] {
            assert!(!filter.ignores(path), "{path}");
        }
    }

    #[test]
    fn skipped_files_that_can_hold_code_are_told_from_data() {
        let filter = ReviewFilter::new(&[]).unwrap();
        let folder = |path| Some(SkippedCode::InFolder(path));
        for (path, expected) in [
            ("vendor/a.go", folder("vendor/")),
            ("web/dist/js/app.js", folder("web/dist/")),
            (
                "a/node_modules/b/node_modules/c.js",
                folder("a/node_modules/"),
            ),
            ("node_modules/a/package.json", folder("node_modules/")),
            ("build/run", folder("build/")),
            ("build/lib.wasm", folder("build/")),
            ("dist/app.min.js", folder("dist/")),
            ("src/__snapshots__/a.js", folder("src/__snapshots__/")),
            ("static/app.min.js", Some(SkippedCode::Minified)),
            ("vendor/logo.svg", None),
            ("vendor/README.md", None),
            ("vendor/a/Cargo.lock", None),
            ("dist/app.js.map", None),
            ("src/__snapshots__/a.snap", None),
            ("static/app.min.css", None),
            ("data.csv", None),
            ("uv.lock", None),
        ] {
            assert_eq!(SkippedCode::of(path), expected, "{path}");
            assert!(filter.ignores(path), "{path}");
        }
        for path in ["src/a.py", "distance/a.py", "src/vendor", "min.js", ""] {
            assert_eq!(SkippedCode::of(path), None, "{path}");
            assert!(!filter.ignores(path), "{path}");
        }
    }
}

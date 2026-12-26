use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::diff::{FileDiff, FileStatus, PatchKind};

const DEFAULT_IGNORES: &[&str] = &[
    "**/{package-lock.json,npm-shrinkwrap.json,yarn.lock,pnpm-lock.yaml,bun.lock,bun.lockb}",
    "**/{uv.lock,poetry.lock,Pipfile.lock,Cargo.lock,go.sum}",
    "**/{node_modules,vendor,dist,build,.next,__snapshots__}/**",
    "**/*.{min.js,min.css,map,snap,svg,csv,tsv}",
];

pub struct ReviewFilter {
    ignored: GlobSet,
}

impl ReviewFilter {
    pub fn new(extra_ignores: &[String]) -> Result<Self, globset::Error> {
        let mut builder = GlobSetBuilder::new();
        for pattern in DEFAULT_IGNORES
            .iter()
            .copied()
            .chain(extra_ignores.iter().map(String::as_str))
        {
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
}

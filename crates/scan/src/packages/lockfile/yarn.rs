//! `yarn.lock` of the classic Yarn and of its later versions, which look alike line by line.

use std::collections::HashSet;

use super::{Contents, Origin, Package, Unreadable, Usage, is_version, split_spec};
use crate::packages::registry::{npm_origin, npm_tarball};

#[derive(Default)]
struct Entry<'a> {
    /// The first of the requests that this entry answers, like "left-pad@^1.0.0".
    request: &'a str,
    version: &'a str,
    resolved: Option<&'a str>,
    resolution: Option<&'a str>,
    line: u32,
}

pub(super) fn read(text: &str) -> Result<Contents, Unreadable> {
    let is_modern = text.lines().any(|line| line == "__metadata:");
    if !is_modern && !text.contains("yarn lockfile v1") {
        return Err(Unreadable::Format);
    }
    let mut entries: Vec<Entry<'_>> = Vec::new();
    // What the projects of the repository ask for. Only modern files have entries for them.
    let mut direct: HashSet<&str> = HashSet::new();
    let mut is_in_dependencies = false;
    for (number, line) in (1..).zip(text.lines()) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let content = line.trim_start();
        let indent = line.len() - content.len();
        if indent == 0 {
            let request = content.trim_end_matches(':').split(", ").next();
            entries.push(Entry {
                request: unquote(request.unwrap_or_default()),
                line: number,
                ..Entry::default()
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            return Err(Unreadable::Format);
        };
        let (key, value) = content.split_once(' ').unwrap_or((content, ""));
        let (key, value) = (unquote(key.trim_end_matches(':')), unquote(value));
        if indent == 2 {
            is_in_dependencies = key == "dependencies";
            match key {
                "version" => {
                    entry.version = value;
                    entry.line = number;
                }
                "resolved" => entry.resolved = Some(value),
                "resolution" => entry.resolution = Some(value),
                _ => {}
            }
        } else if is_in_dependencies && entry.resolution.is_some_and(is_project) {
            direct.insert(key);
        }
    }

    let packages = entries
        .into_iter()
        .filter(|entry| entry.request != "__metadata")
        .map(|entry| {
            let own_name = split_spec(entry.request).map_or(entry.request, |(name, _)| name);
            let usage = Usage {
                is_direct: is_modern.then(|| direct.contains(own_name)),
                is_only_for_development: None,
            };
            Package {
                usage,
                ..entry.package()
            }
        });
    Ok(packages.collect::<Vec<_>>().into())
}

impl Entry<'_> {
    fn package(&self) -> Package {
        let (name, origin) = match self.resolution {
            Some(resolution) => modern(resolution),
            None => self.classic(),
        };
        let delivered = self
            .resolved
            .filter(|_| origin == Origin::Registry)
            .and_then(npm_tarball);
        let (name, version) =
            delivered.unwrap_or_else(|| (name.to_owned(), self.version.to_owned()));
        Package {
            name,
            version,
            origin,
            usage: Usage::default(),
            line: self.line,
        }
    }

    fn classic(&self) -> (&str, Origin) {
        let (name, range) = split_spec(self.request).unwrap_or((self.request, ""));
        let alias = range.strip_prefix("npm:").and_then(split_spec);
        let name = alias.map_or(name, |(name, _)| name);
        (name, self.resolved.map_or(Origin::Elsewhere, npm_origin))
    }
}

/// Reads "left-pad@npm:1.3.0". A patched package or one from another address has more to it.
fn modern(resolution: &str) -> (&str, Origin) {
    let Some((name, source)) = split_spec(resolution) else {
        return (resolution, Origin::Elsewhere);
    };
    let origin = match source.strip_prefix("npm:") {
        Some(version) if is_version(version) => Origin::Unstated,
        _ => Origin::Elsewhere,
    };
    (name, origin)
}

fn is_project(resolution: &str) -> bool {
    resolution.contains("@workspace:")
}

fn unquote(text: &str) -> &str {
    text.trim().trim_matches('"')
}

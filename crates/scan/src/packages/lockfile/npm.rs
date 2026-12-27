//! `package-lock.json` and `npm-shrinkwrap.json` in all three versions of their format.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::lines::VersionLines;
use super::{Contents, Origin, Package, Unreadable, Usage, is_version};
use crate::packages::registry::{npm_origin, npm_tarball};

#[derive(Deserialize)]
struct Lock {
    /// By folder, since version 2.
    #[serde(default)]
    packages: HashMap<String, Entry>,
    /// By name and nested, in version 1. Version 2 repeats it for old programs.
    #[serde(default)]
    dependencies: HashMap<String, OldEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    /// Only written when it differs from the folder.
    name: Option<String>,
    version: Option<String>,
    resolved: Option<String>,
    #[serde(default)]
    link: bool,
    #[serde(default)]
    dev: bool,
    #[serde(default)]
    dependencies: HashMap<String, IgnoredAny>,
    #[serde(default)]
    dev_dependencies: HashMap<String, IgnoredAny>,
    #[serde(default)]
    optional_dependencies: HashMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct OldEntry {
    version: Option<String>,
    resolved: Option<String>,
    #[serde(default)]
    dev: bool,
    #[serde(default)]
    dependencies: HashMap<String, OldEntry>,
}

const FOLDER: &str = "node_modules/";

pub(super) fn read(text: &str) -> Result<Contents, Unreadable> {
    let lock: Lock = serde_json::from_str(text).map_err(|_| Unreadable::Format)?;
    let lines = VersionLines::of(text);
    if lock.packages.is_empty() {
        let mut packages = Vec::new();
        add_old(&lock.dependencies, &lines, &mut packages);
        return Ok(packages.into());
    }

    let is_project = |folder: &str| !folder.contains(FOLDER);
    let direct: HashSet<&str> = lock
        .packages
        .iter()
        .filter(|(folder, _)| is_project(folder))
        .flat_map(|(_, project)| {
            let names = project.dependencies.keys();
            names
                .chain(project.dev_dependencies.keys())
                .chain(project.optional_dependencies.keys())
        })
        .map(String::as_str)
        .collect();
    let mut packages = Vec::new();
    for (folder, entry) in &lock.packages {
        // A link points to a folder of the project, which has an entry of its own.
        if folder.is_empty() || entry.link {
            continue;
        }
        let (parent, own_name) = folder.rsplit_once(FOLDER).unwrap_or(("", folder));
        let version = entry.version.as_deref().unwrap_or_default();
        let mut package = package(
            entry.name.as_deref().unwrap_or(own_name),
            version,
            entry.resolved.as_deref(),
            lines.get(folder, version),
        );
        if is_project(folder) {
            package.origin = Origin::Elsewhere;
        }
        package.usage = Usage {
            is_direct: Some(is_project(parent) && direct.contains(own_name)),
            is_only_for_development: Some(entry.dev),
        };
        packages.push(package);
    }
    Ok(packages.into())
}

/// The nesting is as deep as that of the JSON, which its reader limits.
fn add_old(
    entries: &HashMap<String, OldEntry>,
    lines: &VersionLines<'_>,
    packages: &mut Vec<Package>,
) {
    for (name, entry) in entries {
        let version = entry.version.as_deref().unwrap_or_default();
        // Another name is written as "npm:left-pad@1.3.0".
        let alias = version.strip_prefix("npm:").and_then(super::split_spec);
        let line = lines.get(name, version);
        let (name, version) = alias.unwrap_or((name, version));
        let mut package = package(name, version, entry.resolved.as_deref(), line);
        package.usage.is_only_for_development = Some(entry.dev);
        packages.push(package);
        add_old(&entry.dependencies, lines, packages);
    }
}

fn package(name: &str, version: &str, resolved: Option<&str>, line: u32) -> Package {
    let origin = match resolved {
        Some(address) => npm_origin(address),
        None if is_version(version) => Origin::Unstated,
        None => Origin::Elsewhere,
    };
    let delivered = resolved.filter(|_| origin == Origin::Registry);
    let (name, version) = delivered
        .and_then(npm_tarball)
        .unwrap_or_else(|| (name.to_owned(), version.to_owned()));
    Package {
        name,
        version,
        origin,
        usage: Usage::default(),
        line,
    }
}

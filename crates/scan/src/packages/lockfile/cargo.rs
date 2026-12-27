//! `Cargo.lock`.

use std::collections::HashSet;

use serde::Deserialize;
use toml::Spanned;

use super::python::LineIndex;
use super::{Contents, Origin, Package, Unreadable, Usage};

#[derive(Deserialize)]
struct Lock {
    #[serde(default)]
    package: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    version: Spanned<String>,
    /// Missing for the crates of the project itself.
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

const CRATES_IO: [&str; 2] = [
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
];

pub(super) fn read(text: &str) -> Result<Contents, Unreadable> {
    let lock: Lock = toml::from_str(text).map_err(|_| Unreadable::Format)?;
    let lines = LineIndex::of(text);
    // "name", or "name version" where the file has several versions. Old files add the source.
    let direct: HashSet<&str> = lock
        .package
        .iter()
        .filter(|entry| entry.source.is_none())
        .flat_map(|entry| &entry.dependencies)
        .map(|dependency| dependency.split(" (").next().unwrap_or(dependency))
        .collect();
    let packages = lock.package.iter().map(|entry| {
        let version = entry.version.get_ref();
        let is_direct = direct.contains(entry.name.as_str())
            || direct.contains(format!("{} {version}", entry.name).as_str());
        let is_public = entry
            .source
            .as_deref()
            .is_some_and(|source| CRATES_IO.contains(&source));
        Package {
            name: entry.name.clone(),
            version: version.clone(),
            origin: if is_public {
                Origin::Registry
            } else {
                Origin::Elsewhere
            },
            usage: Usage {
                is_direct: Some(is_direct),
                is_only_for_development: None,
            },
            line: lines.line(entry.version.span().start),
        }
    });
    Ok(packages.collect::<Vec<_>>().into())
}

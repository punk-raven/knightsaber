//! `uv.lock`, `poetry.lock`, `Pipfile.lock` and `requirements.txt`.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::IgnoredAny;
use toml::Spanned;

use super::graph::Graph;
use super::lines::VersionLines;
use super::{Contents, Origin, Package, Unreadable, Usage};
use crate::packages::one_spelling;
use crate::packages::registry::pypi_origin;

/// Turns places in a text into numbers of lines.
pub(super) struct LineIndex(Vec<usize>);

impl LineIndex {
    pub fn of(text: &str) -> Self {
        Self(text.match_indices('\n').map(|(at, _)| at).collect())
    }

    pub fn line(&self, at: usize) -> u32 {
        let before = self.0.partition_point(|end| *end < at);
        u32::try_from(before + 1).unwrap_or(u32::MAX)
    }
}

#[derive(Deserialize)]
struct UvLock {
    #[serde(default)]
    package: Vec<UvPackage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct UvPackage {
    name: String,
    version: Option<Spanned<String>>,
    #[serde(default)]
    source: UvSource,
    #[serde(default)]
    dependencies: Vec<Need>,
    #[serde(default)]
    optional_dependencies: HashMap<String, Vec<Need>>,
    #[serde(default)]
    dev_dependencies: HashMap<String, Vec<Need>>,
}

/// Exactly one of these is written.
#[derive(Default, Deserialize)]
struct UvSource {
    registry: Option<String>,
    editable: Option<IgnoredAny>,
    r#virtual: Option<IgnoredAny>,
    directory: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Need {
    name: String,
}

pub(super) fn read_uv(text: &str) -> Result<Contents, Unreadable> {
    let lock: UvLock = toml::from_str(text).map_err(|_| Unreadable::Format)?;
    let lines = LineIndex::of(text);
    let mut graph = Graph::default();
    let key = |need: &Need| one_spelling(&need.name);
    for package in &lock.package {
        let needs = package.dependencies.iter();
        let needs = needs.chain(package.optional_dependencies.values().flatten());
        let source = &package.source;
        let is_project =
            source.editable.is_some() || source.r#virtual.is_some() || source.directory.is_some();
        if is_project {
            for need in needs {
                graph.add_root(key(need), false);
            }
            for need in package.dev_dependencies.values().flatten() {
                graph.add_root(key(need), true);
            }
        } else {
            graph.add_needs(one_spelling(&package.name), needs.map(key));
        }
    }
    let usages = graph.usages();
    // The project itself can leave its version out.
    let versioned = lock.package.iter().filter_map(|package| {
        let version = package.version.as_ref()?;
        Some((package, version))
    });
    let packages =
        versioned.map(|(package, version)| (package, version, one_spelling(&package.name)));
    let packages = packages.map(|(package, version, name)| Package {
        version: version.get_ref().clone(),
        origin: match &package.source.registry {
            Some(address) => pypi_origin(address),
            None => Origin::Elsewhere,
        },
        usage: usages.of(&name),
        line: lines.line(version.span().start),
        name,
    });
    Ok(packages.collect::<Vec<_>>().into())
}

#[derive(Deserialize)]
struct PoetryLock {
    #[serde(default)]
    package: Vec<PoetryPackage>,
}

#[derive(Deserialize)]
struct PoetryPackage {
    name: String,
    version: Spanned<String>,
    /// "main" or "dev", until version 1.5 of Poetry.
    category: Option<String>,
    /// Since version 2 of Poetry.
    groups: Option<Vec<String>>,
    /// Missing for packages of PyPI.
    source: Option<PoetrySource>,
}

#[derive(Deserialize)]
struct PoetrySource {
    r#type: Option<String>,
    url: Option<String>,
}

pub(super) fn read_poetry(text: &str) -> Result<Contents, Unreadable> {
    let lock: PoetryLock = toml::from_str(text).map_err(|_| Unreadable::Format)?;
    let lines = LineIndex::of(text);
    let packages = lock.package.iter().map(|package| {
        let origin = match &package.source {
            None => Origin::Registry,
            // Its word for a registry.
            Some(source) if source.r#type.as_deref() == Some("legacy") => {
                pypi_origin(source.url.as_deref().unwrap_or_default())
            }
            Some(_) => Origin::Elsewhere,
        };
        let is_main = |group: &String| group == "main";
        let is_only_for_development = match (&package.groups, &package.category) {
            (Some(groups), _) => Some(!groups.iter().any(is_main)),
            (None, Some(category)) => Some(!is_main(category)),
            (None, None) => None,
        };
        Package {
            name: one_spelling(&package.name),
            version: package.version.get_ref().clone(),
            origin,
            usage: Usage {
                is_direct: None,
                is_only_for_development,
            },
            line: lines.line(package.version.span().start),
        }
    });
    Ok(packages.collect::<Vec<_>>().into())
}

#[derive(Deserialize)]
struct Pipfile {
    #[serde(rename = "_meta", default)]
    meta: PipfileMeta,
    #[serde(default)]
    default: HashMap<String, PipfileEntry>,
    #[serde(default)]
    develop: HashMap<String, PipfileEntry>,
}

#[derive(Default, Deserialize)]
struct PipfileMeta {
    #[serde(default)]
    sources: Vec<PipfileSource>,
}

#[derive(Deserialize)]
struct PipfileSource {
    name: String,
    url: String,
}

#[derive(Deserialize)]
struct PipfileEntry {
    version: Option<String>,
    index: Option<String>,
}

pub(super) fn read_pipfile(text: &str) -> Result<Contents, Unreadable> {
    let lock: Pipfile = serde_json::from_str(text).map_err(|_| Unreadable::Format)?;
    let lines = VersionLines::of(text);
    let sources = &lock.meta.sources;
    let is_public = |source: &PipfileSource| pypi_origin(&source.url) == Origin::Registry;
    let mut contents = Contents::default();
    let groups = [(&lock.default, false), (&lock.develop, true)];
    for (group, is_only_for_development) in groups {
        for (name, entry) in group {
            // Packages from Git or a folder have none.
            let written = entry.version.as_deref().unwrap_or_default();
            // Without the name of its source, it can come from any of them.
            let is_registry = !written.is_empty()
                && sources
                    .iter()
                    .filter(|source| {
                        entry
                            .index
                            .as_ref()
                            .is_none_or(|index| *index == source.name)
                    })
                    .all(is_public);
            contents.packages.push(Package {
                name: one_spelling(name),
                version: written.trim_start_matches('=').to_owned(),
                origin: if is_registry {
                    Origin::Registry
                } else {
                    Origin::Elsewhere
                },
                usage: Usage {
                    is_direct: None,
                    is_only_for_development: Some(is_only_for_development),
                },
                line: lines.get(name, written),
            });
        }
    }
    Ok(contents)
}

pub(super) fn read_requirements(text: &str) -> Contents {
    let mut contents = Contents::default();
    for (number, line) in (1..).zip(text.lines()) {
        let line = line.split(" #").next().unwrap_or(line).trim();
        let line = line.trim_end_matches('\\').trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('-') {
            let parts = if line.starts_with("--") {
                line.split_once(['=', ' '])
            } else {
                // The value can follow without a space.
                line.split_at_checked(2)
            };
            let (option, value) = parts.unwrap_or((line, ""));
            let value = value.trim_matches([' ', '=', '"', '\'']);
            match option {
                "-i" | "--index-url" | "--extra-index-url" | "-f" | "--find-links" => {
                    contents.has_other_source |= pypi_origin(value) != Origin::Registry;
                }
                "-r" | "--requirement" | "-c" | "--constraint" => {
                    contents.includes.push(value.to_owned());
                }
                "-e" | "--editable" => contents.packages.push(elsewhere(value, number)),
                // Other options and the checksums of the package above.
                _ => {}
            }
            continue;
        }
        let requirement = line.split(';').next().unwrap_or(line);
        let requirement = requirement.split(" --").next().unwrap_or(requirement);
        let name_end = requirement
            .find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
            .unwrap_or(requirement.len());
        let (name, rest) = requirement.split_at(name_end);
        let rest = rest.trim_start();
        // Extras, as in "uvicorn[standard]".
        let rest = match rest.strip_prefix('[') {
            Some(extras) => extras.split_once(']').map_or("", |(_, rest)| rest),
            None => rest,
        };
        let rest = rest.trim_start();
        if name.is_empty() || rest.starts_with(['@', ':', '/', '+']) {
            contents.packages.push(elsewhere(name, number));
            continue;
        }
        let version = rest
            .strip_prefix("==")
            .map(|version| version.trim_matches(['=', ' ']));
        match version {
            Some(version) if !version.is_empty() && !version.contains(['*', ',', ' ']) => {
                contents.packages.push(Package {
                    name: one_spelling(name),
                    version: version.to_owned(),
                    origin: Origin::Registry,
                    usage: Usage::default(),
                    line: number,
                });
            }
            _ => contents.not_pinned += 1,
        }
    }
    contents
}

fn elsewhere(name: &str, line: u32) -> Package {
    Package {
        name: name.to_owned(),
        version: String::new(),
        origin: Origin::Elsewhere,
        usage: Usage::default(),
        line,
    }
}

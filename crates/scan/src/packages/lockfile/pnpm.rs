//! `pnpm-lock.yaml` from version 5 of its format on. A program writes it in a fixed layout, so its
//! lines are read one by one, which needs no reader for all of YAML.

use std::collections::HashMap;

use super::graph::Graph;
use super::{Contents, Origin, Package, Unreadable, Usage, is_version, split_spec};
use crate::packages::registry::npm_origin;

/// A name and a version. What a package gets from its neighbors is left out of the key, because it
/// changes nothing about its own code.
type Key<'a> = (&'a str, &'a str);

struct Entry<'a> {
    key: Key<'a>,
    origin: Origin,
    /// Written until version 6.
    is_dev: Option<bool>,
    line: u32,
}

/// The deepest level that matters: importers, a project, its dependencies, a name, its version.
const LEVELS: usize = 5;

pub(super) fn read(text: &str) -> Result<Contents, Unreadable> {
    let format = text
        .lines()
        .find_map(|line| line.strip_prefix("lockfileVersion:"))
        .map(unquote)
        .and_then(|version| version.split('.').next()?.parse::<u32>().ok())
        .ok_or(Unreadable::Format)?;
    let mut graph = Graph::default();
    let mut entries: Vec<Entry<'_>> = Vec::new();
    // The keys above the current line, one for each level of two spaces.
    let mut path = [""; LEVELS];
    for (number, line) in (1..).zip(text.lines()) {
        let content = line.trim_start_matches(' ');
        let level = (line.len() - content.len()) / 2;
        if content.is_empty() || content.starts_with(['#', '-']) || level >= LEVELS {
            continue;
        }
        let Some((key, value)) = split_entry(content) else {
            continue;
        };
        path[level] = key;
        path[level + 1..].fill("");
        match (level, path) {
            (1, ["packages", id, ..]) => {
                let (key, origin) = identify(id, format);
                entries.push(Entry {
                    key,
                    origin,
                    is_dev: None,
                    line: number,
                });
            }
            (2.., ["packages", _, field, detail, _]) => {
                if let Some(entry) = entries.last_mut() {
                    entry.read(level, field, detail, value);
                }
            }
            (
                3,
                [
                    "snapshots",
                    id,
                    "dependencies" | "optionalDependencies",
                    name,
                    _,
                ],
            ) => {
                let (user, _) = identify(id, format);
                graph.add_needs(user, [dependency(name, value)]);
            }
            // One project, in old versions.
            (1, [group, name, ..]) => add_root(&mut graph, group, name, value),
            (2, [group, name, "version", ..]) => add_root(&mut graph, group, name, value),
            (3, ["importers", _, group, name, _]) => add_root(&mut graph, group, name, value),
            (4, ["importers", _, group, name, "version"]) => {
                add_root(&mut graph, group, name, value);
            }
            _ => {}
        }
    }

    let usages = graph.usages();
    let mut packages: HashMap<Key<'_>, Package> = HashMap::with_capacity(entries.len());
    for entry in entries {
        let known = usages.of(&entry.key);
        let usage = match entry.is_dev {
            Some(is_dev) => Usage {
                is_direct: Some(known.is_direct == Some(true)),
                is_only_for_development: Some(is_dev),
            },
            None => known,
        };
        packages
            .entry(entry.key)
            .and_modify(|package| package.usage = package.usage.and(usage))
            .or_insert_with(|| Package {
                name: entry.key.0.to_owned(),
                version: entry.key.1.to_owned(),
                origin: entry.origin,
                usage,
                line: entry.line,
            });
    }
    Ok(packages.into_values().collect::<Vec<_>>().into())
}

impl Entry<'_> {
    fn read(&mut self, level: usize, field: &str, detail: &str, value: &str) {
        match (level, field) {
            (2, "dev") => self.is_dev = Some(value == "true"),
            // Either all in braces on this line, or one detail on each of the next lines.
            (2, "resolution") => {
                let details = value.trim_matches(['{', '}']).split(", ");
                for (name, value) in details.filter_map(|detail| detail.split_once(": ")) {
                    self.locate(name, value);
                }
            }
            (3, "resolution") => self.locate(detail, value),
            _ => {}
        }
    }

    fn locate(&mut self, name: &str, value: &str) {
        match name {
            "tarball" => self.origin = npm_origin(unquote(value)),
            "repo" | "directory" | "type" | "path" => self.origin = Origin::Elsewhere,
            _ => {}
        }
    }
}

fn add_root<'a>(graph: &mut Graph<Key<'a>>, group: &str, name: &'a str, value: &'a str) {
    let is_development = match group {
        "dependencies" | "optionalDependencies" => false,
        "devDependencies" => true,
        _ => return,
    };
    if !value.is_empty() {
        graph.add_root(dependency(name, value), is_development);
    }
}

/// Reads "1.2.3(react@18.0.0)", or "left-pad@1.3.0" for a package under another name.
fn dependency<'a>(name: &'a str, value: &'a str) -> Key<'a> {
    let value = without_neighbors(value).trim_start_matches('/');
    if is_version(value) {
        return (name, value.split('_').next().unwrap_or(value));
    }
    split_spec(value).unwrap_or((name, value))
}

/// Reads "left-pad@1.3.0(react@18.0.0)", or "/left-pad/1.3.0_react@18.0.0" before version 6.
fn identify(id: &str, format: u32) -> (Key<'_>, Origin) {
    let id = without_neighbors(id);
    let has_host = format < 6 && !id.starts_with('/');
    let id = id.trim_start_matches('/');
    let split = if format < 6 {
        id.rsplit_once('/')
            .map(|(name, version)| (name, version.split('_').next().unwrap_or(version)))
    } else {
        split_spec(id)
    };
    match split {
        Some((name, version)) if is_version(version) && !has_host => {
            ((name, version), Origin::Unstated)
        }
        Some(key) => (key, Origin::Elsewhere),
        None => ((id, ""), Origin::Elsewhere),
    }
}

fn without_neighbors(text: &str) -> &str {
    text.split('(').next().unwrap_or(text)
}

/// Splits "key: value" or "key:", where the key can contain a colon of its own.
fn split_entry(line: &str) -> Option<(&str, &str)> {
    let (key, value) = match line.split_once(": ") {
        Some(pair) => pair,
        None => (line.trim_end().strip_suffix(':')?, ""),
    };
    Some((unquote(key), unquote(value)))
}

fn unquote(text: &str) -> &str {
    text.trim().trim_matches(['"', '\''])
}

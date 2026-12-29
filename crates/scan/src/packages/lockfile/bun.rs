//! `bun.lock`, which is JSON with commas after the last items.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use super::graph::Graph;
use super::{Contents, Origin, Package, Unreadable, is_version, split_spec};
use crate::packages::registry::npm_origin;

#[derive(Deserialize)]
struct Lock {
    #[serde(default)]
    workspaces: HashMap<String, Needs>,
    /// By name, or by the names of the packages it is installed in.
    #[serde(default)]
    packages: HashMap<String, Vec<Value>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Needs {
    #[serde(default)]
    dependencies: HashMap<String, IgnoredAny>,
    #[serde(default)]
    dev_dependencies: HashMap<String, IgnoredAny>,
    #[serde(default)]
    optional_dependencies: HashMap<String, IgnoredAny>,
}

pub(super) fn read(text: &str) -> Result<Contents, Unreadable> {
    let strict = without_last_commas(text);
    let lock: Lock = serde_json::from_slice(&strict).map_err(|_| Unreadable)?;
    let mut graph = Graph::default();
    for project in lock.workspaces.values() {
        for name in project
            .dependencies
            .keys()
            .chain(project.optional_dependencies.keys())
        {
            graph.add_root(name.as_str(), false);
        }
        for name in project.dev_dependencies.keys() {
            graph.add_root(name.as_str(), true);
        }
    }
    for (key, parts) in &lock.packages {
        let info = parts.iter().find(|part| part.is_object());
        let needs = info.and_then(|info| Needs::deserialize(info).ok());
        let needs = needs.unwrap_or_default();
        let names = needs
            .dependencies
            .keys()
            .chain(needs.optional_dependencies.keys());
        graph.add_needs(
            key.as_str(),
            names.filter_map(|name| lock.resolve(key, name)),
        );
    }

    let usages = graph.usages();
    let lines = lines(text);
    let packages = lock.packages.iter().map(|(key, parts)| {
        let part = |index: usize| parts.get(index).and_then(Value::as_str);
        let spec = part(0).unwrap_or_default();
        let (name, version) = split_spec(spec).unwrap_or((spec, ""));
        let origin = match part(1) {
            // Bun leaves the address of the public registry out, and only that one.
            Some("") if is_version(version) => Origin::Registry,
            Some(address) if is_version(version) => npm_origin(address),
            _ => Origin::Elsewhere,
        };
        Package {
            name: name.to_owned(),
            version: version.to_owned(),
            origin,
            usage: usages.of(&key.as_str()),
            line: lines.get(key.as_str()).copied().unwrap_or(1),
        }
    });
    Ok(packages.collect::<Vec<_>>().into())
}

impl Lock {
    /// Which package `name` means inside the one with this key: the closest one, as for Node.
    fn resolve(&self, key: &str, name: &str) -> Option<&str> {
        /// Real keys are far shorter. One that fills the file must not be copied for every name.
        const MAX_KEY_BYTES: usize = 1_000;
        let key = (key.len() <= MAX_KEY_BYTES).then_some(key);
        let mut folders = std::iter::successors(key, |key| folder_above(key));
        let nested =
            folders.find_map(|folder| self.packages.get_key_value(&format!("{folder}/{name}")));
        nested
            .or_else(|| self.packages.get_key_value(name))
            .map(|(key, _)| key.as_str())
    }
}

/// Every package has a line of its own, which begins with its key.
fn lines(text: &str) -> HashMap<&str, u32> {
    let starts = (1..).zip(text.lines()).filter_map(|(number, line)| {
        let (key, _) = line.trim_start().strip_prefix('"')?.split_once("\": [\"")?;
        Some((key, number))
    });
    starts.collect()
}

/// Turns the commas that JSON does not allow into spaces.
fn without_last_commas(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    let mut is_in_text = false;
    let mut is_escaped = false;
    let mut comma = None;
    for index in 0..bytes.len() {
        let byte = bytes[index];
        if is_in_text {
            match byte {
                _ if is_escaped => is_escaped = false,
                b'\\' => is_escaped = true,
                b'"' => is_in_text = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b',' => comma = Some(index),
            b'}' | b']' => {
                if let Some(comma) = comma.take() {
                    bytes[comma] = b' ';
                }
            }
            byte if byte.is_ascii_whitespace() => {}
            byte => {
                comma = None;
                is_in_text = byte == b'"';
            }
        }
    }
    bytes
}

/// The scope of a name belongs to it and is no folder.
fn folder_above(key: &str) -> Option<&str> {
    let (above, _) = key.rsplit_once('/')?;
    let (folders, name) = above.rsplit_once('/').unwrap_or(("", above));
    let folder = if name.starts_with('@') {
        folders
    } else {
        above
    };
    (!folder.is_empty()).then_some(folder)
}

//! `go.mod` and `go.sum`.

use std::collections::HashMap;

use super::{Contents, Origin, Package, Unreadable, Usage};
use crate::packages::Ecosystem;
use crate::packages::version::Version;

/// Neither file says where a module comes from, so private ones have to be named by the caller.
pub(super) fn read_mod(text: &str) -> Result<Contents, Unreadable> {
    let mut packages: Vec<Package> = Vec::new();
    // A module, perhaps only one version of it, and what is used instead.
    let mut replaced: Vec<([&str; 2], [&str; 2])> = Vec::new();
    let mut block = "";
    let mut has_module = false;
    for (number, line) in (1..).zip(text.lines()) {
        let (code, comment) = line.split_once("//").unwrap_or((line, ""));
        let mut words = code.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if first == ")" {
            block = "";
            continue;
        }
        let directive = if block.is_empty() { first } else { block };
        let mut words = if block.is_empty() {
            words
        } else {
            code.split_whitespace()
        };
        let mut next = || words.next().map(unquote).unwrap_or_default();
        has_module |= directive == "module";
        let name = next();
        if name == "(" {
            block = directive;
            continue;
        }
        match directive {
            "require" => packages.push(Package {
                name: name.to_owned(),
                version: next().to_owned(),
                origin: Origin::Registry,
                usage: Usage {
                    is_direct: Some(!is_indirect(comment)),
                    is_only_for_development: None,
                },
                line: number,
            }),
            "replace" => {
                let version = match next() {
                    "=>" => "",
                    version => {
                        next();
                        version
                    }
                };
                replaced.push(([name, version], [next(), next()]));
            }
            _ => {}
        }
    }
    if !has_module {
        return Err(Unreadable);
    }
    let replaced: HashMap<_, _> = replaced.into_iter().collect();
    for package in &mut packages {
        let of = |version| replaced.get(&[package.name.as_str(), version]);
        let instead = of(&package.version).or_else(|| of("")).copied();
        let Some([name, version]) = instead else {
            continue;
        };
        // A folder has no version.
        if version.is_empty() {
            package.origin = Origin::Elsewhere;
        } else {
            package.name = name.to_owned();
            package.version = version.to_owned();
        }
    }
    Ok(packages.into())
}

/// Go writes a semicolon before any other comment on the same line.
fn is_indirect(comment: &str) -> bool {
    let comment = comment.trim();
    comment == "indirect" || comment.starts_with("indirect;")
}

/// Whether `go.mod` names the modules of modules too, as it does since Go 1.17. `go.sum` adds nothing
/// then, and also lists versions that are not used.
pub(in crate::packages) fn lists_every_module(go_mod: &str) -> bool {
    let version = go_mod
        .lines()
        .find_map(|line| line.trim().strip_prefix("go "));
    let mut numbers = version.unwrap_or_default().trim().split('.');
    let mut next = || {
        // A comment or the name of a pre-release can follow, as in "1.23rc1".
        let number = numbers.next()?;
        let end = number.find(|c: char| !c.is_ascii_digit());
        number[..end.unwrap_or(number.len())].parse::<u32>().ok()
    };
    (next(), next()) >= (Some(1), Some(17))
}

/// Takes the highest version of each module whose code was loaded, because Go uses that one.
pub(super) fn read_sum(text: &str) -> Contents {
    let mut highest: HashMap<&str, (Version, Package)> = HashMap::new();
    for (number, line) in (1..).zip(text.lines()) {
        let mut words = line.split_whitespace();
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        // Only the list of requirements was loaded for these.
        if version.ends_with("/go.mod") {
            continue;
        }
        let Some(parsed) = Version::parse(Ecosystem::Go, version) else {
            continue;
        };
        if highest.get(name).is_some_and(|(known, _)| *known >= parsed) {
            continue;
        }
        let package = Package {
            name: name.to_owned(),
            version: version.to_owned(),
            origin: Origin::Registry,
            usage: Usage::default(),
            line: number,
        };
        highest.insert(name, (parsed, package));
    }
    let packages: Vec<_> = highest.into_values().map(|(_, package)| package).collect();
    packages.into()
}

fn unquote(text: &str) -> &str {
    text.trim_matches(['"', '`'])
}

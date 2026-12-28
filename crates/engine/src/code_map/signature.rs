//! Finds what callers of a function can mix up after its signature has changed.

use super::numbers::{Function, Parameter};

/// Types that say nothing about what a value means.
const PLAIN: [&str; 9] = [
    "str", "int", "float", "bytes", "bool", "string", "number", "bigint", "boolean",
];
/// First words of functions that check something.
const CHECKS: [&str; 5] = ["validate", "check", "verify", "ensure", "assert"];

/// What the new version allows and the old one did not, one sentence each.
pub(super) fn new_risks(old: &Function<'_>, new: &Function<'_>) -> Vec<String> {
    let mut risks = Vec::new();
    let known = pairs(&old.parameters);
    let mut paired: Vec<&str> = Vec::new();
    for run in runs(&new.parameters) {
        if pairs(run).iter().all(|pair| known.contains(pair)) {
            continue;
        }
        let names: Vec<&str> = run.iter().map(|own| own.name).collect();
        let kind = plain(&run[0]).unwrap_or_default();
        risks.push(format!(
            "{} stand next to each other and are all {kind}, so a call can swap them",
            names.join(", ")
        ));
        paired.extend(names);
    }
    let known: Vec<&str> = switches(old).collect();
    for name in switches(new).filter(|name| !known.contains(name) && !paired.contains(name)) {
        risks.push(format!(
            "{name} is only true or false, so a call does not show what it means"
        ));
    }
    let known: Vec<&str> = unproven(old).collect();
    let unproven: Vec<&str> = unproven(new).filter(|name| !known.contains(name)).collect();
    if !unproven.is_empty() {
        risks.push(format!(
            "it checks {} but does not return a checked value, so a caller can ignore the result \
             or go on with something unchecked",
            unproven.join(", ")
        ));
    }
    risks
}

/// Neighbors that a call gives by their position and that have the same plain type.
fn runs<'p, 'a>(parameters: &'p [Parameter<'a>]) -> impl Iterator<Item = &'p [Parameter<'a>]> {
    let is_same = |one: &Parameter<'_>, other: &Parameter<'_>| {
        plain(one).is_some() && plain(one) == plain(other)
    };
    parameters.chunk_by(is_same).filter(|run| run.len() > 1)
}

fn pairs<'a>(parameters: &[Parameter<'a>]) -> Vec<(&'a str, &'a str)> {
    let runs = runs(parameters);
    runs.flat_map(|run| run.windows(2).map(|pair| (pair[0].name, pair[1].name)))
        .collect()
}

fn switches<'a>(function: &Function<'a>) -> impl Iterator<Item = &'a str> {
    let own = function.parameters.iter();
    own.filter(|own| plain(own) == Some("bool"))
        .map(|own| own.name)
}

/// What a function checks while its answer is only yes or no, or nothing at all.
fn unproven<'a>(function: &Function<'a>) -> impl Iterator<Item = &'a str> {
    let name = function.name.trim_start_matches(['_', '#']);
    let is_word = |rest: &str| !rest.starts_with(|c: char| c.is_lowercase());
    let mut words = CHECKS.iter().filter_map(|word| name.strip_prefix(word));
    let is_check = words.any(is_word) || matches!(name, "is_valid" | "isValid");
    let is_check = is_check || name.starts_with("is_valid_") || name.starts_with("isValid");
    let result = function.result.trim_start_matches(':').trim();
    let later = result.strip_prefix("Promise<");
    let result = later.map_or(result, |inner| inner.trim_end_matches('>').trim());
    let is_lost = matches!(result, "bool" | "boolean" | "None" | "void");
    let own = function
        .parameters
        .iter()
        .filter(move |_| is_check && is_lost);
    own.filter(|own| plain(own).is_some_and(|kind| kind != "bool"))
        .map(|own| own.name)
}

/// The plain type of a parameter that a call gives by its position.
fn plain(parameter: &Parameter<'_>) -> Option<&'static str> {
    if !parameter.is_positional {
        return None;
    }
    let kind = parameter.kind.trim_start_matches(':').trim();
    let kind = match kind.strip_prefix("Optional[") {
        Some(inner) => inner.trim_end_matches(']').trim(),
        None => kind,
    };
    let is_real = |part: &&str| !matches!(*part, "None" | "null" | "undefined" | "");
    let mut parts = kind.split('|').map(str::trim).filter(is_real);
    let kind = match (parts.next(), parts.next()) {
        (Some(kind), None) => kind,
        (Some(_), Some(_)) => return None,
        (None, _) if matches!(parameter.default, "True" | "False" | "true" | "false") => "bool",
        (None, _) => return None,
    };
    let kind = PLAIN.iter().copied().find(|own| *own == kind)?;
    Some(if kind == "boolean" { "bool" } else { kind })
}

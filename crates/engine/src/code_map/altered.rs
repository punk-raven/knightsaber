//! Finds what a change does to code that other places can name.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use knightsaber_core::diff::{FileDiff, LineKind, PatchKind};

use super::outline::{Definition, Family, Kind, Outline, read};

/// What happened to a definition, with the most dangerous for its users first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum How {
    Gone,
    /// What stands before the body, such as the parameters.
    Head,
    Body,
}

/// Something that existed before the change and is no longer the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Altered {
    pub path: String,
    pub name: String,
    pub owner: Option<String>,
    pub how: How,
    pub is_class: bool,
    /// Words in the changed lines of the definition.
    pub words: HashSet<String>,
}

/// The file as it was before the change. `None` when the change does not fit the content.
pub(super) fn before(diff: &FileDiff, content: &str) -> Option<String> {
    let lines: Vec<&str> = content.lines().collect();
    let mut old: Vec<&str> = Vec::with_capacity(lines.len());
    let mut next = 0;
    for hunk in &diff.hunks {
        let first = hunk.lines.iter().find_map(|line| line.new_line);
        // Without a line of its own, a hunk only removes, and nothing says where from.
        let start = match first {
            Some(first) => usize::try_from(first).ok()?.checked_sub(1)?,
            None if lines.is_empty() => 0,
            None => return None,
        };
        old.extend(lines.get(next..start)?);
        next = start;
        for line in &hunk.lines {
            if line.kind != LineKind::Removed {
                if lines.get(next) != Some(&line.text.trim_end_matches('\r')) {
                    return None;
                }
                next += 1;
            }
            if line.kind != LineKind::Added {
                old.push(&line.text);
            }
        }
    }
    old.extend(lines.get(next..)?);
    Some(old.join("\n"))
}

/// The text of a file that the change deletes.
pub(super) fn deleted_text(diff: &FileDiff) -> Option<String> {
    let lines = diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let lines: Vec<&str> = lines.map(|line| line.text.as_str()).collect();
    (diff.kind == PatchKind::Text && !lines.is_empty()).then(|| lines.join("\n"))
}

/// Compares the definitions of both versions of a file.
pub(super) fn altered(
    diff: &FileDiff,
    old: &str,
    new: &str,
    deadline: Instant,
) -> Option<Vec<Altered>> {
    let (old_outline, _) = read(&diff.old_path, old, deadline)?;
    let (new_outline, _) = read(&diff.path, new, deadline)?;
    let changed = changed_words(diff);
    let mut found: Vec<Altered> = Vec::new();
    let mut add = |own: &Definition<'_>, name: &str, owner: Option<&str>, how: How| {
        let is_same = |other: &&mut Altered| other.name == name && other.owner.as_deref() == owner;
        if let Some(known) = found.iter_mut().find(is_same) {
            known.how = known.how.min(how);
            return;
        }
        let words = changed.iter().filter(|(line, _)| own.lines.contains(line));
        found.push(Altered {
            path: diff.path.clone(),
            name: name.to_owned(),
            owner: owner.map(str::to_owned),
            how,
            is_class: own.kind == Kind::Class || is_special(own.name),
            words: words.map(|(_, word)| word.clone()).collect(),
        });
    };
    let (before, after) = (by_name(&old_outline), by_name(&new_outline));
    for own in &new_outline.definitions {
        let key = (own.owner, own.name);
        let how = match before.get(&key) {
            // Nobody names a special method, but a class passes a new one on.
            None if is_special(own.name) => How::Body,
            None => continue,
            Some(earlier) => match how_altered(earlier, &after[&key]) {
                Some(how) => how,
                None => continue,
            },
        };
        match own.owner {
            Some(class) if is_special(own.name) => {
                // A new class is no change of an old one.
                if before.contains_key(&(None, class)) {
                    add(own, class, None, how);
                }
            }
            owner => add(own, own.name, owner, how),
        }
    }
    let is_apart = matches!(Family::of(&diff.path), Some(Family::Go | Family::Rust));
    for own in &old_outline.definitions {
        let is_gone = !after.contains_key(&(own.owner, own.name)) && !is_special(own.name);
        // The methods of a class go with it. In Go and Rust it can stand in another file.
        let has_owner = own.owner.is_none_or(|class| {
            let class = (None, class);
            after.contains_key(&class) || (is_apart && !before.contains_key(&class))
        });
        if is_gone && has_owner {
            add(own, own.name, own.owner, How::Gone);
        }
    }
    Some(found)
}

type Prints = Vec<(u64, u64)>;

/// Overloads and pairs of getter and setter have one name.
fn by_name<'a>(outline: &Outline<'a>) -> HashMap<(Option<&'a str>, &'a str), Prints> {
    let mut all: HashMap<_, Prints> = HashMap::new();
    for own in &outline.definitions {
        let prints = all.entry((own.owner, own.name)).or_default();
        prints.push((own.head, own.body));
    }
    all
}

fn how_altered(before: &Prints, after: &Prints) -> Option<How> {
    if before == after {
        return None;
    }
    let heads = |prints: &Prints| prints.iter().map(|(head, _)| *head).collect::<Vec<_>>();
    if heads(before) == heads(after) {
        Some(How::Body)
    } else {
        Some(How::Head)
    }
}

/// Methods that the language calls, not the code.
fn is_special(name: &str) -> bool {
    name == "constructor" || (name.starts_with("__") && name.ends_with("__") && name.len() > 4)
}

/// The words of each changed line, with the line of the new version it stands at or behind.
fn changed_words(diff: &FileDiff) -> Vec<(usize, String)> {
    let mut words = Vec::new();
    for hunk in &diff.hunks {
        let first = hunk.lines.iter().find_map(|line| line.new_line);
        let mut next = first.map_or(0, |line| line.saturating_sub(1) as usize);
        for line in &hunk.lines {
            if line.kind != LineKind::Context {
                let own = words_of(&line.text);
                words.extend(own.map(|word| (next, word.to_owned())));
            }
            next += usize::from(line.kind != LineKind::Removed);
        }
    }
    words
}

pub(super) fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| word.len() > 2 && !word.starts_with(|c: char| c.is_ascii_digit()))
}

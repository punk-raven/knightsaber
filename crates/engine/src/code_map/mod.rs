//! Finds who uses the code that a pull request changes. Imports are followed, so that something else
//! with the same name is left out. Nothing of a repository is ever run.

mod altered;
mod claims;
mod copies;
mod imports;
mod modules;
mod nodes;
mod numbers;
mod outline;
mod packages;
mod places;
mod promises;
mod readability;
mod search;
mod signature;
mod switched_off;
mod typed;
mod typed_imports;
mod unused;
mod used;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use std::time::{Duration, Instant};

use knightsaber_core::finding::Finding;
use tokio::task::spawn_blocking;

use self::altered::{Altered, How, altered, deleted_text};
use self::modules::module_path;
use self::outline::{Kind, read};
use self::search::{Certainty, Relation, Search, Use, Words};
use crate::batch::Batch;
use crate::docs::before;
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::{SourceFile, is_test};
use crate::review::{ChangedFile, PullRequest, SkippedFile};

pub(crate) use self::claims::NewComments;
pub use self::copies::{OneMoreCopy, Place};
pub(crate) use self::imports::imports_among;
pub(crate) use self::outline::Family;
pub(crate) use self::packages::{is_manifest, is_own};
pub(crate) use self::places::Places;
pub use self::readability::{Clarity, Crossing, HarderFunction, Measure};
pub(crate) use self::readability::{Compared, unused_aside};
pub use self::switched_off::SwitchedOff;
pub(crate) use self::typed::Typed;
pub use self::unused::{Unused, find_unused};
pub use self::used::UsedNames;

/// More names than this come only from changes that move or generate code.
const MAX_ALTERED: usize = 40;
/// Reading takes well below a second for most repositories. A review goes on without the rest.
const MAX_TIME: Duration = Duration::from_secs(10);
/// The same for a single file.
const MAX_LOOK: Duration = Duration::from_millis(500);
/// Places in one file, and in all tests, that show how one thing is used.
const MAX_IN_FILE: usize = 2;
const MAX_IN_TESTS: usize = 2;
/// Lines shown before and after a use.
const MARGIN: usize = 3;

/// What a change does to names that code elsewhere can use.
#[derive(Debug, Default)]
pub struct ChangedNames {
    altered: Vec<Altered>,
    /// The changed file whose part shows the uses of each altered thing.
    homes: Vec<String>,
    /// Files that are no longer at their path.
    gone: Vec<SourceFile>,
}

impl ChangedNames {
    #[must_use]
    pub fn of(files: &[ChangedFile], skipped: &[SkippedFile]) -> Self {
        let deadline = Instant::now() + MAX_TIME;
        let mut gone: Vec<SourceFile> = Vec::new();
        let mut all: Vec<(Altered, String)> = Vec::new();
        for file in files.iter().filter(|file| !file.already_reviewed) {
            let diff = &file.diff;
            let is_code = Family::of(&diff.path).is_some() && !is_test(&diff.path);
            let content = file.content.as_deref().filter(|_| is_code);
            let Some((content, old)) =
                content.and_then(|content| Some((content, before(diff, content)?)))
            else {
                continue;
            };
            let found = altered(diff, &old, content, deadline).unwrap_or_default();
            all.extend(found.into_iter().map(|own| (own, diff.path.clone())));
            if diff.old_path != diff.path && Family::of(&diff.old_path).is_some() {
                all.extend(
                    taken_away(&diff.old_path, &old, deadline).map(|own| (own, diff.path.clone())),
                );
                gone.push(SourceFile {
                    path: diff.old_path.clone(),
                    content: old,
                });
            }
        }
        for old in skipped.iter().filter_map(|file| file.old.as_ref()) {
            if is_test(&old.path) {
                continue;
            }
            // What takes its place is most likely near it.
            let near = files.iter().map(|file| &file.diff.path);
            let Some(home) = near.max_by_key(|path| shared_folders(path, &old.path)) else {
                continue;
            };
            let found = taken_away(&old.path, &old.content, deadline);
            all.extend(found.map(|own| (own, home.clone())));
            gone.push(old.clone());
        }
        all.sort_by_key(|(own, _)| own.how);
        all.truncate(MAX_ALTERED);
        let (altered, homes) = all.into_iter().unzip();
        Self {
            altered,
            homes,
            gone,
        }
    }

    /// Whether a file can matter for finding the uses. A host can leave out the others.
    pub fn filter(&self) -> impl Fn(&str, &str) -> bool + Send + 'static + use<> {
        let own = self.altered.iter();
        let names: HashSet<String> = own
            .flat_map(|own| [Some(&own.name), own.owner.as_ref()])
            .flatten()
            .cloned()
            .collect();
        let paths: Vec<_> = self
            .altered
            .iter()
            .map(|own| module_path(&own.path))
            .collect();
        // These files of Rust stand for their folder.
        let of_folder = |path: &&str| !matches!(*path, "mod" | "lib" | "main");
        let modules = paths
            .iter()
            .filter_map(|path| path.rsplit('/').find(of_folder));
        let words = Words::new(names.iter().map(String::as_str).chain(modules));
        move |path, content| {
            // An import can give everything of a module, or its default, another name.
            let imports: &[&str] = match Family::of(path) {
                Some(Family::Rust) => &["use ", "mod "],
                _ => &["from", "import", "require"],
            };
            let is_import = |at: usize| {
                let line = content[..at].rsplit('\n').next().unwrap_or_default();
                imports.iter().any(|word| line.contains(word))
            };
            // Without these, nobody knows what an import means.
            if is_manifest(path) {
                return true;
            }
            Family::of(path).is_some()
                && words.as_ref().is_some_and(|words| {
                    let mut found = words.find(content);
                    found.any(|(at, word)| names.contains(word) || is_import(at))
                })
        }
    }
}

/// The function or class around these lines, counted from 0, with what stands directly above it, such
/// as decorators. `None` where there is none, or where the language is not known here.
pub(crate) fn definition_around(
    path: &str,
    content: &str,
    lines: &RangeInclusive<usize>,
) -> Option<Range<usize>> {
    // Decisions about code in other languages end with any change of the file, as they always did.
    Family::of(path).filter(|family| !family.is_typed())?;
    let (outline, _) = read(path, content, Instant::now() + MAX_LOOK)?;
    let around = outline.around(*lines.start(), |own| {
        own.kind != Kind::Value && own.lines.contains(lines.end())
    })?;
    let above: Vec<&str> = content.lines().take(around.lines.start).collect();
    let above = above.iter().rev();
    let attached = above.take_while(|line| !line.trim().is_empty()).count();
    Some(around.lines.start - attached..around.lines.end)
}

fn taken_away(path: &str, content: &str, deadline: Instant) -> impl Iterator<Item = Altered> {
    let outline = read(path, content, deadline).map(|(outline, _)| outline);
    let all = outline.into_iter().flat_map(|own| own.definitions);
    all.filter(|own| own.owner.is_none())
        .map(move |own| Altered {
            path: path.to_owned(),
            name: own.name.to_owned(),
            owner: None,
            how: How::Gone,
            is_class: false,
            words: HashSet::new(),
        })
}

fn shared_folders(one: &str, other: &str) -> usize {
    let pairs = one.split('/').zip(other.split('/'));
    pairs.take_while(|(one, other)| one == other).count()
}

/// The text of a file before the change took it away.
pub(crate) fn old_file(diff: &knightsaber_core::diff::FileDiff) -> Option<SourceFile> {
    Family::of(&diff.old_path)?;
    Some(SourceFile {
        path: diff.old_path.clone(),
        content: deleted_text(diff)?,
    })
}

/// What is shown first. The places that matter most have the smallest rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    is_test: bool,
    is_changed: bool,
    certainty: Certainty,
    is_type: bool,
    is_no_relative: bool,
    /// The position among the uses in the same file.
    count: usize,
    shared: Reverse<usize>,
}

/// A place outside of the shown code that uses what the change alters.
#[derive(Debug, Clone)]
struct Caller {
    /// The changed file whose part shows it.
    home: String,
    /// What it uses, such as `Cart.total`.
    name: String,
    how: How,
    own: Use,
    rank: Rank,
    file: Arc<SourceFile>,
    /// The position among the uses of the same thing.
    nth: usize,
}

/// Everything that was found, for all parts of a change.
#[derive(Debug, Clone, Default)]
pub(crate) struct Callers(Vec<Caller>);

impl Callers {
    /// Like [`Callers::find`], but does not hold up other work. A review goes on without callers
    /// when they cannot be found.
    pub async fn look_up(pull_request: &PullRequest) -> Self {
        let (files, skipped) = (pull_request.files.clone(), pull_request.skipped.clone());
        let (sources, manifests) = (sources(pull_request), manifests(pull_request));
        let found =
            spawn_blocking(move || Self::among(&sources, &manifests, &files, &skipped)).await;
        found.unwrap_or_else(|_| {
            tracing::warn!("could not find who uses the changed code");
            Self::default()
        })
    }

    pub fn find(pull_request: &PullRequest) -> Self {
        let (sources, manifests) = (sources(pull_request), manifests(pull_request));
        let PullRequest { files, skipped, .. } = pull_request;
        Self::among(&sources, &manifests, files, skipped)
    }

    fn among(
        sources: &[Arc<SourceFile>],
        manifests: &[Arc<SourceFile>],
        files: &[ChangedFile],
        skipped: &[SkippedFile],
    ) -> Self {
        let changed = ChangedNames::of(files, skipped);
        if changed.altered.is_empty() {
            return Self::default();
        }
        let paths: HashSet<&str> = files.iter().map(|file| file.diff.path.as_str()).collect();
        let gone = changed.gone.iter();
        let files: Vec<&SourceFile> = sources.iter().map(|file| &**file).chain(gone).collect();
        let is_changed = |path: &str| paths.contains(path);
        let deadline = Instant::now() + MAX_TIME;
        let search = Search::new(&files, sources.len(), deadline);
        let mut uses = search.uses(&changed.altered);
        let is_typed = |own: &Altered| Family::of(&own.path).is_some_and(Family::is_typed);
        if changed.altered.iter().any(is_typed) {
            let (files, manifests) = (files.clone(), manifests.iter().map(|file| &**file));
            let left = search.bytes_left();
            let typed = Typed::new(files, sources.len(), manifests, left, deadline);
            uses.extend(typed.uses(&changed.altered));
        }
        // One use of each file comes before the second of any.
        let mut in_file: HashMap<(usize, usize), usize> = HashMap::new();
        uses.sort_by_key(|own| {
            let shared = Reverse(own.shared);
            (own.target, own.file, own.is_type, shared, own.line)
        });
        let mut ranked = Vec::new();
        for own in uses {
            let count = in_file.entry((own.target, own.file)).or_default();
            *count += 1;
            if *count <= MAX_IN_FILE {
                let path = &files[own.file].path;
                // A subclass takes over all of its class, and an override replaces part of it.
                let is_relative = own.relation != Relation::Uses;
                let rank = Rank {
                    is_test: is_test(path),
                    // The author has looked at the files of the change.
                    is_changed: is_changed(path),
                    certainty: own.certainty,
                    is_type: own.is_type,
                    is_no_relative: !is_relative,
                    count: *count,
                    shared: Reverse(own.shared),
                };
                ranked.push((rank, own));
            }
        }
        ranked.sort_by_key(|(rank, own)| (own.target, *rank, own.file, own.line));
        let mut in_tests: HashMap<usize, usize> = HashMap::new();
        ranked.retain(|(rank, own)| {
            let count = in_tests.entry(own.target).or_default();
            *count += usize::from(rank.is_test);
            !rank.is_test || *count <= MAX_IN_TESTS
        });
        let mut nth: HashMap<usize, usize> = HashMap::new();
        let callers = ranked.into_iter().map(|(rank, own)| {
            let altered = &changed.altered[own.target];
            let nth = nth.entry(own.target).or_default();
            *nth += 1;
            Caller {
                home: changed.homes[own.target].clone(),
                name: match &altered.owner {
                    Some(owner) => format!("{owner}.{}", altered.name),
                    None => altered.name.clone(),
                },
                how: altered.how,
                file: Arc::clone(&sources[own.file]),
                nth: *nth,
                rank,
                own,
            }
        });
        let mut callers: Vec<Caller> = callers.collect();
        // Everything altered gets its first use shown before any gets its second.
        callers.sort_by_key(|own| {
            let Rank {
                is_test,
                is_changed,
                certainty,
                ..
            } = own.rank;
            (
                is_test,
                is_changed,
                certainty,
                own.nth,
                own.how,
                own.own.target,
            )
        });
        Self(callers)
    }

    /// Shows the uses of what the batch changes, except for lines it shows already.
    pub fn list_for(&self, batch: &Batch<'_>, max_chars: usize) -> String {
        let own = self.0.iter();
        let own = own.filter(|own| batch.paths().any(|path| path == own.home));
        show(own, batch, max_chars)
    }

    /// Shows those of the uses that findings are about.
    pub fn list_about(&self, findings: &[Finding], batch: &Batch<'_>, max_chars: usize) -> String {
        let text: Vec<String> = findings
            .iter()
            .map(|own| format!("{} {} {}", own.title, own.explanation, own.example))
            .collect();
        let text = text.join("\n");
        let is_meant = |own: &&Caller| {
            let file = own.file.path.rsplit('/').next();
            let is_named = |name: &str| text.contains(name);
            let inside = own.own.inside.as_deref();
            let inside = inside.and_then(|name| name.rsplit('.').next());
            file.is_some_and(is_named) || inside.is_some_and(is_named)
        };
        let own = self.0.iter();
        let own = own.filter(|own| batch.paths().any(|path| path == own.home));
        show(own.filter(is_meant), batch, max_chars)
    }
}

fn sources(pull_request: &PullRequest) -> Vec<Arc<SourceFile>> {
    let all = pull_request.codebase.all();
    let code = all.filter(|file| Family::of(&file.path).is_some());
    code.map(Arc::clone).collect()
}

fn manifests(pull_request: &PullRequest) -> Vec<Arc<SourceFile>> {
    let all = pull_request.codebase.all();
    all.filter(|file| is_manifest(&file.path))
        .map(Arc::clone)
        .collect()
}

fn show<'a>(
    callers: impl Iterator<Item = &'a Caller>,
    batch: &Batch<'_>,
    max_chars: usize,
) -> String {
    let mut text = String::new();
    let mut covered: HashSet<(&str, usize)> = HashSet::new();
    for caller in callers {
        let path = &caller.file.path;
        let lines: Vec<&str> = caller.file.content.lines().collect();
        let line = caller.own.line;
        let Some(own) = lines.get(line) else { continue };
        let is_shown = batch.paths().any(|own| own == path)
            && batch.text.contains(&format!("{:>6} | {own}\n", line + 1));
        if is_shown || covered.contains(&(path.as_str(), line)) {
            continue;
        }
        let range = line.saturating_sub(MARGIN)..(line + MARGIN + 1).min(lines.len());
        let verb = match (caller.own.relation, caller.own.certainty) {
            (Relation::Extends, _) => "extends",
            (Relation::Overrides, _) => "overrides",
            (Relation::Uses, Certainty::Sure) => "uses",
            (Relation::Uses, _) => "may use",
        };
        let mut excerpt = format!("=== {} ({verb} {}", show_line(path), caller.name);
        if let Some(inside) = &caller.own.inside {
            let _ = write!(excerpt, " in {inside}");
        }
        excerpt.push_str(") ===\n");
        let shown = show_lines(lines[range.clone()].iter().copied(), Syntax::of(path));
        for (number, line) in (range.start + 1..).zip(shown) {
            let _ = writeln!(excerpt, " {number:>6} | {line}");
        }
        if text.len() + excerpt.len() <= max_chars {
            text.push_str(&excerpt);
            covered.extend(range.map(|line| (path.as_str(), line)));
        }
    }
    text
}

#[cfg(test)]
mod notes_tests;
#[cfg(test)]
mod places_tests;
#[cfg(test)]
mod readability_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod typed_tests;

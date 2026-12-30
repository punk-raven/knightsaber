//! Finds packages with known security holes among those that a pull request adds or moves.

mod advisory;
mod cache;
mod lockfile;
mod names;
mod osv;
mod registry;
mod report;
mod version;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures_util::{StreamExt, stream};
use globset::{Glob, GlobSet, GlobSetBuilder};
use knightsaber_core::diff::{FileDiff, FileStatus};
use thiserror::Error;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::texts::{FileTexts, NoText, Side};
use lockfile::{Contents, LockfileKind, Origin, Package, Usage, lists_every_module};
use registry::NpmRegistries;
use version::Version;

pub use names::{Registries, check_names};
pub use osv::{Osv, OsvError};
pub use report::{NotChecked, PackageReport, Unchecked, WhyNotChecked};

/// Also covers the time for reading the files, whose number is limited as well.
const TIME_LIMIT: Duration = Duration::from_secs(90);
const PARALLEL_FILES: usize = 4;
/// Lock files beyond this are named as not checked.
const MAX_LOCKFILES: usize = 50;
/// Ten batches of OSV. A new project has a few thousand packages.
const MAX_PACKAGES: usize = 10_000;
/// Files for pip in the whole repository. Each takes a request.
const MAX_PIP_FILES: usize = 60;

/// Where packages come from, in the way that OSV groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Ecosystem {
    Npm,
    PyPi,
    Cargo,
    Go,
}

/// Everything about a package that leaves the server.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PackageId {
    ecosystem: Ecosystem,
    name: String,
    version: String,
}

/// Names of packages that must never leave the server, even when their lock file does not show that
/// they are private.
///
/// Files of Go never show it, and npm serves private packages from its public address. Name the
/// scopes and paths of the owner, like `@acme/*` and `github.com/acme/*`.
#[derive(Debug, Clone, Default)]
pub struct PrivateNames(GlobSet);

#[derive(Debug, Error)]
#[error("this is not a valid pattern for names of packages")]
pub struct BadPattern(#[from] globset::Error);

impl PrivateNames {
    /// `*` stands for any text, also with slashes in it. A name also covers what is below it, so
    /// `github.com/acme` stands for `github.com/acme/*` too. Capital letters make no difference, and
    /// neither do `-`, `_` and `.`, because PyPI and crates.io take them for the same.
    ///
    /// # Errors
    ///
    /// Returns an error when one of the patterns cannot be read.
    pub fn new<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<Self, BadPattern> {
        let mut names = GlobSetBuilder::new();
        for pattern in patterns {
            let pattern = one_spelling(pattern);
            if pattern.is_empty() {
                continue;
            }
            names.add(Glob::new(&pattern)?);
            names.add(Glob::new(&format!("{pattern}/*"))?);
        }
        Ok(Self(names.build()?))
    }

    fn has(&self, name: &str) -> bool {
        self.0.is_match(one_spelling(name))
    }
}

/// One spelling for all that can mean the same package, as in PEP 503.
fn one_spelling(name: &str) -> String {
    let mut normal = String::with_capacity(name.len());
    for c in name.trim().chars() {
        if !matches!(c, '-' | '_' | '.') {
            normal.push(c.to_ascii_lowercase());
        } else if !normal.ends_with('-') {
            normal.push('-');
        }
    }
    normal
}

/// A lock file of the pull request with what it adds to the old version.
struct Change {
    path: String,
    kind: LockfileKind,
    /// Packages that the old version does not have, or not in this version.
    new: Vec<Package>,
    /// The versions that the old one had of the packages in `new`.
    before: HashMap<String, Vec<String>>,
    not_pinned: usize,
}

/// A place where a pull request adds a package.
struct Place {
    path: String,
    line: u32,
    usage: Usage,
    before: Vec<String>,
}

/// Asks OSV about the packages that the lock files of a pull request add or move to another version.
///
/// This sends names of packages to a server outside, so call it only when the owner has switched it
/// on. It never fails: what could not be checked is in the report, and no answer never reads like a
/// good one.
///
/// `files` are all changed files of the pull request. Those that are no lock files are skipped.
pub async fn check_packages(
    files: &[FileDiff],
    texts: &impl FileTexts,
    private: &PrivateNames,
    osv: &Osv,
) -> PackageReport {
    let deadline = Instant::now() + TIME_LIMIT;
    let mut report = PackageReport::default();
    let changes = read_changes(files, texts, deadline, &mut report).await;
    let added = collect(changes, private, &mut report);
    if added.is_empty() {
        return report;
    }
    report.checked = added.len();
    let answers = ask(&added, osv, deadline).await;
    report.add_findings(added, &answers);
    report
}

/// The answers of OSV about the packages of one review.
struct Answers {
    holes: HashMap<PackageId, std::sync::Arc<[osv::Mention]>>,
    advisories: HashMap<osv::AdvisoryId, std::sync::Arc<advisory::Advisory>>,
}

async fn ask(added: &HashMap<PackageId, Vec<Place>>, osv: &Osv, deadline: Instant) -> Answers {
    let mut holes = osv.holes(added.keys().cloned(), deadline).await;
    // What the old version had too is not the fault of this pull request. Only packages with holes
    // need the comparison.
    let before: HashSet<PackageId> = added
        .iter()
        .filter(|(package, _)| holes.get(*package).is_some_and(|holes| !holes.is_empty()))
        .flat_map(|(package, places)| {
            let versions = places.iter().flat_map(|place| &place.before);
            versions.map(|version| PackageId {
                version: version.clone(),
                ..package.clone()
            })
        })
        .collect();
    holes.extend(osv.holes(before, deadline).await);
    let mentions: HashSet<osv::Mention> = holes
        .values()
        .flat_map(|holes| holes.iter().cloned())
        .collect();
    let advisories = osv
        .advisories(mentions.into_iter().collect(), deadline)
        .await;
    Answers { holes, advisories }
}

/// A lock file with both of its versions.
struct Versions {
    file: usize,
    kind: LockfileKind,
    old: Contents,
    new: Contents,
}

async fn read_changes(
    files: &[FileDiff],
    texts: &impl FileTexts,
    deadline: Instant,
    report: &mut PackageReport,
) -> Vec<Change> {
    let mut lockfiles: Vec<(usize, LockfileKind)> = files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| Some((index, LockfileKind::of(&file.path)?)))
        .collect();
    for (index, _) in lockfiles.drain(MAX_LOCKFILES.min(lockfiles.len())..) {
        report.skip_file(&files[index].path, WhyNotChecked::TooManyFiles);
    }
    let pip_files = &OnceCell::new();
    let read = stream::iter(lockfiles).map(|(index, kind)| async move {
        let versions = read_both(files, index, kind, texts, pip_files);
        let versions = tokio::time::timeout_at(deadline, versions);
        (
            index,
            versions.await.unwrap_or(Err(NoText::LimitReached.into())),
        )
    });
    let read: Vec<_> = read.buffered(PARALLEL_FILES).collect().await;

    let mut versions = Vec::new();
    for (index, read) in read {
        match read {
            Ok(Some(read)) => versions.push(read),
            Ok(None) => {}
            Err(why) => report.skip_file(&files[index].path, why),
        }
    }
    // A project that moves to another package manager deletes one lock file and adds another.
    let mut deleted: HashMap<Ecosystem, Vec<Package>> = HashMap::new();
    let (gone, kept): (Vec<_>, Vec<_>) = versions
        .into_iter()
        .partition(|versions| files[versions.file].status == FileStatus::Deleted);
    for versions in gone {
        let packages = deleted.entry(versions.kind.ecosystem()).or_default();
        packages.extend(versions.old.packages);
    }
    let changes = kept.into_iter().map(|versions| {
        let gone = deleted.get(&versions.kind.ecosystem());
        let old = versions
            .old
            .packages
            .iter()
            .chain(gone.into_iter().flatten());
        compare(&files[versions.file], versions.kind, old, versions.new)
    });
    changes.collect()
}

/// Returns `None` for a file that says nothing about the packages in use.
async fn read_both(
    files: &[FileDiff],
    index: usize,
    kind: LockfileKind,
    texts: &impl FileTexts,
    pip_files: &OnceCell<Option<PipFiles>>,
) -> Result<Option<Versions>, WhyNotChecked> {
    let file = &files[index];
    let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let beside = |name: &str| {
        if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        }
    };
    if kind == LockfileKind::GoSum {
        let go_mod = texts.text(&beside("go.mod"), Side::New).await;
        if go_mod.is_ok_and(|text| text.is_some_and(|text| lists_every_module(&text))) {
            return Ok(None);
        }
    }
    let load = async |path: &str, side, is_there: bool| {
        if !is_there {
            return Ok(Contents::default());
        }
        let text = texts.text(path, side).await;
        let Some(text) = text? else {
            return Ok(Contents::default());
        };
        // Large files keep a thread busy for a while.
        let contents = tokio::task::spawn_blocking(move || kind.read(&text)).await;
        match contents {
            Ok(Ok(contents)) => Ok(contents),
            _ => Err(WhyNotChecked::Unreadable),
        }
    };
    let new = load(&file.path, Side::New, file.status != FileStatus::Deleted).await?;
    let old = load(&file.old_path, Side::Old, file.status != FileStatus::Added).await?;
    let mut versions = Versions {
        file: index,
        kind,
        old,
        new,
    };
    let is_unstated = |package: &Package| package.origin == Origin::Unstated;
    if versions.new.packages.iter().any(is_unstated) {
        let mut registries = NpmRegistries::default();
        for name in kind.registry_settings() {
            match texts.text(&beside(name), Side::New).await {
                Ok(Some(text)) => registries.read(&text),
                Ok(None) => {}
                Err(_) => {
                    registries = NpmRegistries::unknown();
                    break;
                }
            }
        }
        for package in &mut versions.new.packages {
            if is_unstated(package) {
                package.origin = registries.origin(&package.name);
            }
        }
    }
    let is_pip = kind == LockfileKind::Requirements && !versions.new.packages.is_empty();
    if is_pip
        && pip_files
            .get_or_init(|| PipFiles::read(texts))
            .await
            .as_ref()
            .is_none_or(|all| all.has_other_source(&file.path))
    {
        // Every package can come from any of the sources.
        for package in &mut versions.new.packages {
            package.origin = Origin::Elsewhere;
        }
    }
    Ok(Some(versions))
}

/// All files for pip in the repository, with those that they include. Any of them can name the source
/// for the others, wherever it is.
struct PipFiles {
    /// `None` for a file that is missing or cannot be read.
    files: HashMap<String, Option<Contents>>,
}

impl PipFiles {
    /// Returns `None` when the files cannot be listed or are too many. Any of them could then name
    /// another source.
    async fn read(texts: &impl FileTexts) -> Option<Self> {
        let mut waiting = texts.files().await.ok()?;
        waiting.retain(|path| LockfileKind::of(path) == Some(LockfileKind::Requirements));
        let mut files = HashMap::new();
        while !waiting.is_empty() {
            if files.len() + waiting.len() > MAX_PIP_FILES {
                return None;
            }
            let read = stream::iter(waiting).map(|path| async move {
                let text = texts.text(&path, Side::New).await.ok().flatten();
                let contents = text.and_then(|text| LockfileKind::Requirements.read(&text).ok());
                (path, contents)
            });
            files.extend(
                read.buffer_unordered(PARALLEL_FILES)
                    .collect::<Vec<_>>()
                    .await,
            );
            let included: HashSet<String> = files
                .iter()
                .filter_map(|(path, contents)| Some(included(path, contents.as_ref()?)))
                .flatten()
                .flatten()
                .filter(|path| !files.contains_key(path))
                .collect();
            waiting = included.into_iter().collect();
        }
        Some(Self { files })
    }

    /// Whether any file names another source than PyPI, or could and cannot be read.
    fn name_any_source(&self) -> bool {
        let mut files = self.files.values();
        files.any(|file| file.as_ref().is_none_or(|own| own.has_other_source))
    }

    /// Whether the packages of a file can come from a source other than PyPI. The file itself, one
    /// that it includes or one that includes it can name one. That is also assumed when any of them
    /// cannot be read.
    fn has_other_source(&self, path: &str) -> bool {
        let names_one = |start: &String| {
            let all = self.read_together(start);
            all.is_unclear || (all.has_other_source && all.files.contains(path))
        };
        !self.files.contains_key(path) || self.files.keys().any(names_one)
    }

    fn read_together(&self, path: &str) -> Together {
        let mut all = Together::default();
        let mut waiting = vec![Some(path.to_owned())];
        while let Some(path) = waiting.pop() {
            let contents = path
                .as_ref()
                .and_then(|path| self.files.get(path)?.as_ref());
            let (Some(path), Some(contents)) = (path, contents) else {
                all.is_unclear = true;
                break;
            };
            if all.files.contains(&path) {
                continue;
            }
            all.has_other_source |= contents.has_other_source;
            waiting.extend(included(&path, contents));
            all.files.insert(path);
        }
        all
    }
}

/// What pip reads when it is given one file.
#[derive(Default)]
struct Together {
    files: HashSet<String>,
    has_other_source: bool,
    /// A file is outside of the repository or cannot be read.
    is_unclear: bool,
}

/// Where the files are that this one includes, with `None` for each outside of the repository.
fn included(path: &str, contents: &Contents) -> Vec<Option<String>> {
    let includes = contents.includes.iter();
    includes.map(|include| path_beside(path, include)).collect()
}

fn path_beside(path: &str, include: &str) -> Option<String> {
    if include.is_empty() || include.starts_with('/') || include.contains([':', '$', '\\']) {
        return None;
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    for part in include.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}

fn compare<'a>(
    file: &FileDiff,
    kind: LockfileKind,
    old: impl Iterator<Item = &'a Package>,
    new: Contents,
) -> Change {
    let mut known: HashMap<&str, HashSet<&str>> = HashMap::new();
    for package in old {
        known
            .entry(&package.name)
            .or_default()
            .insert(&package.version);
    }
    let versions_of = |package: &Package| known.get(package.name.as_str());
    let is_new = |package: &Package| {
        versions_of(package).is_none_or(|known| !known.contains(package.version.as_str()))
    };
    let new_packages: Vec<Package> = new.packages.into_iter().filter(is_new).collect();
    let before = new_packages.iter().filter_map(|package| {
        let mut versions: Vec<String> = versions_of(package)?
            .iter()
            .copied()
            .map(str::to_owned)
            .collect();
        versions.sort_unstable();
        Some((package.name.clone(), versions))
    });
    Change {
        path: file.path.clone(),
        kind,
        before: before.collect(),
        new: new_packages,
        not_pinned: new.not_pinned,
    }
}

/// Lists each new package once with all its places, without those whose names must stay here.
fn collect(
    changes: Vec<Change>,
    private: &PrivateNames,
    report: &mut PackageReport,
) -> HashMap<PackageId, Vec<Place>> {
    let mut added: HashMap<PackageId, Vec<Place>> = HashMap::new();
    let mut left_out: HashSet<(Ecosystem, String, String)> = HashSet::new();
    let mut over_limit = HashSet::new();
    for change in changes {
        let ecosystem = change.kind.ecosystem();
        report.not_pinned += change.not_pinned;
        for package in change.new {
            let is_public = package.origin == Origin::Registry
                && is_name(&package.name)
                && !private.has(&package.name);
            if !is_public {
                left_out.insert((ecosystem, package.name, package.version));
                continue;
            }
            if Version::parse(ecosystem, &package.version).is_none() {
                report.no_version += 1;
                continue;
            }
            let id = PackageId {
                ecosystem,
                name: package.name,
                version: package.version,
            };
            if added.len() >= MAX_PACKAGES && !added.contains_key(&id) {
                over_limit.insert(id);
                continue;
            }
            let before = change.before.get(&id.name).cloned().unwrap_or_default();
            let places = added.entry(id).or_default();
            match places.last_mut() {
                // npm can install the same version in several folders.
                Some(place) if place.path == change.path => {
                    place.usage = place.usage.and(package.usage);
                    place.line = place.line.min(package.line);
                }
                _ => places.push(Place {
                    path: change.path.clone(),
                    line: package.line,
                    usage: package.usage,
                    before,
                }),
            }
        }
    }
    report.left_out = left_out.len();
    report.skip_packages(over_limit.len(), WhyNotChecked::TooManyPackages);
    added
}

/// Whether this can be a name in one of the registries. That also makes it safe to show.
fn is_name(name: &str) -> bool {
    const MAX_BYTES: usize = 256;
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.~/@".contains(c);
    (1..=MAX_BYTES).contains(&name.len()) && name.chars().all(is_plain) && !name.contains("//")
}

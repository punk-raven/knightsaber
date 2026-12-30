//! Finds packages that a change asks for although nobody has published them, or not in this version.
//! Models invent such names, and a stranger can then publish something harmful under them.
//!
//! It reads the files in which people write what they need, because a lock file is made by a program
//! that has already found every package.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{StreamExt, stream};
use knightsaber_core::diff::{FileDiff, FileStatus};
use knightsaber_core::finding::Severity;
use reqwest::StatusCode;
use semver::{Version, VersionReq};
use serde_json::Value;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use super::lockfile::LockfileKind;
use super::registry::NpmRegistries;
use super::{Ecosystem, Origin, OsvError, PipFiles, PrivateNames, is_name, one_spelling};
use crate::finding::{FindingKind, ScanFinding};
use crate::programs::{ProgramReport, Unseen};
use crate::texts::{FileTexts, Side};

const TIME_LIMIT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const PARALLEL_REQUESTS: usize = 8;
const MAX_FILES: usize = 50;
/// A new project has fewer. The others are named as not checked.
const MAX_NAMES: usize = 200;
/// Files that can say which packages the repository makes itself.
const MAX_OWN_FILES: usize = 60;
/// The longest list of versions on crates.io has a few megabytes.
const MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;

type PipCell = OnceCell<Option<PipFiles>>;

/// The public registries. Making one sends nothing.
#[derive(Clone)]
pub struct Registries {
    http: reqwest::Client,
    npm: Arc<str>,
    pypi: Arc<str>,
    crates: Arc<str>,
}

impl Registries {
    /// # Errors
    ///
    /// Returns an error when the system offers no way to make encrypted connections.
    pub fn new() -> Result<Self, OsvError> {
        Self::at(
            "https://registry.npmjs.org",
            "https://pypi.org",
            "https://index.crates.io",
        )
    }

    /// Uses other servers with the same answers, like those of a test.
    ///
    /// # Errors
    ///
    /// Returns an error when the system offers no way to make encrypted connections.
    pub fn at(npm: &str, pypi: &str, crates: &str) -> Result<Self, OsvError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("knightsaber")
            // The names of packages go to these servers only.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(OsvError::Setup)?;
        Ok(Self {
            http,
            npm: npm.into(),
            pypi: pypi.into(),
            crates: crates.into(),
        })
    }

    /// `None` when there is no clear answer.
    async fn look_up(&self, wanted: &Wanted) -> Option<Answer> {
        let name = &wanted.name;
        match wanted.ecosystem {
            Ecosystem::Npm => {
                let package = format!("{}/{}", self.npm, name.replace('/', "%2f"));
                let version = wanted.exact().map(|version| format!("{package}/{version}"));
                self.ask(&package, version.as_deref()).await
            }
            Ecosystem::PyPi => {
                let name = one_spelling(name);
                let version = wanted.exact();
                let version =
                    version.map(|version| format!("{}/pypi/{name}/{version}/json", self.pypi));
                let package = format!("{}/simple/{name}/", self.pypi);
                self.ask(&package, version.as_deref()).await
            }
            Ecosystem::Cargo => self.ask_index(wanted).await,
            Ecosystem::Go => None,
        }
    }

    /// Asks about the version first. Most exist, and then the name does too.
    async fn ask(&self, package: &str, version: Option<&str>) -> Option<Answer> {
        if let Some(version) = version
            && self.is_there(version).await?
        {
            return Some(Answer::Exists);
        }
        Some(match (self.is_there(package).await?, version) {
            (true, None) => Answer::Exists,
            (true, Some(_)) => Answer::NoSuchVersion,
            (false, _) => Answer::NoSuchPackage,
        })
    }

    async fn is_there(&self, address: &str) -> Option<bool> {
        let answer = self.http.head(address).send().await.ok()?;
        match answer.status() {
            StatusCode::OK => Some(true),
            StatusCode::NOT_FOUND => Some(false),
            _ => None,
        }
    }

    /// The index of crates.io has a file for each package, with a line for each version.
    async fn ask_index(&self, wanted: &Wanted) -> Option<Answer> {
        let name = wanted.name.to_ascii_lowercase();
        let folder = match name.len() {
            0 => return None,
            1 | 2 => name.len().to_string(),
            3 => format!("3/{}", &name[..1]),
            _ => format!("{}/{}", &name[..2], &name[2..4]),
        };
        let address = format!("{}/{folder}/{name}", self.crates);
        let mut answer = self.http.get(address).send().await.ok()?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND | StatusCode::GONE => return Some(Answer::NoSuchPackage),
            _ => return None,
        }
        let Some(range) = wanted.range() else {
            return Some(Answer::Exists);
        };
        let mut body = Vec::new();
        while let Some(chunk) = answer.chunk().await.ok()? {
            if body.len() + chunk.len() > MAX_ANSWER_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        let body = String::from_utf8(body).ok()?;
        let mut versions = body.lines().filter_map(|line| {
            let line: Value = serde_json::from_str(line).ok()?;
            Version::parse(line["vers"].as_str()?).ok()
        });
        Some(if versions.any(|version| range.matches(&version)) {
            Answer::Exists
        } else {
            Answer::NoSuchVersion
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Exists,
    NoSuchVersion,
    NoSuchPackage,
}

/// A package that a file asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    ecosystem: Ecosystem,
    name: String,
    /// As it is written.
    version: String,
}

impl Wanted {
    /// The only version that fits, if the file names one.
    fn exact(&self) -> Option<&str> {
        let version = match self.ecosystem {
            Ecosystem::PyPi => self.version.strip_prefix("==")?.trim(),
            _ => self.version.trim(),
        };
        let is_plain = |c: char| c.is_ascii_alphanumeric() || ".-+".contains(c);
        let is_full = match self.ecosystem {
            Ecosystem::PyPi => version.starts_with(|c: char| c.is_ascii_digit()),
            _ => Version::parse(version).is_ok(),
        };
        (is_full && version.chars().all(is_plain)).then_some(version)
    }

    fn range(&self) -> Option<VersionReq> {
        VersionReq::parse(&self.version).ok()
    }
}

/// A file in which people write what they need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manifest {
    Npm,
    Cargo,
    PyProject,
    Requirements,
}

impl Manifest {
    fn of(path: &str) -> Option<Self> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        if folder.split('/').any(|part| part == "node_modules") {
            return None;
        }
        match name {
            "package.json" => Some(Self::Npm),
            "Cargo.toml" => Some(Self::Cargo),
            "pyproject.toml" => Some(Self::PyProject),
            _ => {
                let kind = LockfileKind::of(path);
                (kind == Some(LockfileKind::Requirements)).then_some(Self::Requirements)
            }
        }
    }

    /// What a file asks for by name alone. `None` when it cannot be read.
    fn read(self, text: &str) -> Option<BTreeMap<String, Wanted>> {
        let found = match self {
            Self::Npm => read_npm(text)?,
            Self::Cargo => read_cargo(text)?,
            Self::PyProject => read_pyproject(text)?,
            Self::Requirements => read_requirements(text),
        };
        let found = found.into_iter().filter(|own| is_name(&own.name));
        Some(found.map(|own| (one_spelling(&own.name), own)).collect())
    }
}

fn read_npm(text: &str) -> Option<Vec<Wanted>> {
    let file: Value = serde_json::from_str(text).ok()?;
    let kinds = [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ];
    let all = kinds.iter().filter_map(|kind| file[kind].as_object());
    let found = all.flatten().filter_map(|(name, version)| {
        let version = version.as_str()?;
        // An address, a folder, another name or a place in the same repository.
        let is_elsewhere = version.contains([':', '/']);
        (!is_elsewhere).then(|| Wanted {
            ecosystem: Ecosystem::Npm,
            name: name.clone(),
            version: version.to_owned(),
        })
    });
    Some(found.collect())
}

fn read_cargo(text: &str) -> Option<Vec<Wanted>> {
    let file: toml::Table = text.parse().ok()?;
    let mut tables = vec![&file];
    let table =
        |of: &'_ toml::Table, name: &str| of.get(name).and_then(|own| own.as_table()).cloned();
    let workspace = table(&file, "workspace");
    tables.extend(&workspace);
    let targets = table(&file, "target").unwrap_or_default();
    tables.extend(targets.values().filter_map(|own| own.as_table()));
    let mut found = Vec::new();
    for own in tables {
        for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
            for (name, need) in table(own, kind).unwrap_or_default() {
                let text = |key: &str| need.get(key).and_then(|own| own.as_str());
                let is_elsewhere = ["path", "git", "registry", "registry-index", "workspace"]
                    .iter()
                    .any(|key| need.get(key).is_some());
                if !is_elsewhere {
                    let version = need.as_str().or_else(|| text("version"));
                    found.push(Wanted {
                        ecosystem: Ecosystem::Cargo,
                        name: text("package").unwrap_or(&name).to_owned(),
                        version: version.unwrap_or_default().to_owned(),
                    });
                }
            }
        }
    }
    Some(found)
}

fn read_pyproject(text: &str) -> Option<Vec<Wanted>> {
    let file: toml::Value = toml::from_str(text).ok()?;
    let at = |path: &[&str]| path.iter().try_fold(&file, |own, key| own.get(key));
    let mut lines: Vec<&toml::Value> = Vec::new();
    let list = |own: Option<&'_ toml::Value>| own.and_then(|own| own.as_array()).cloned();
    let direct = list(at(&["project", "dependencies"])).unwrap_or_default();
    lines.extend(&direct);
    for groups in [
        &["project", "optional-dependencies"][..],
        &["dependency-groups"],
    ] {
        let groups = at(groups).and_then(|own| own.as_table());
        let groups = groups.into_iter().flat_map(|own| own.values());
        lines.extend(groups.filter_map(|own| own.as_array()).flatten());
    }
    let mut found: Vec<Wanted> = lines
        .iter()
        .filter_map(|line| python_need(line.as_str()?))
        .collect();
    let mut tables = vec![at(&["tool", "poetry", "dependencies"])];
    tables.push(at(&["tool", "poetry", "dev-dependencies"]));
    let groups = at(&["tool", "poetry", "group"]).and_then(|own| own.as_table());
    let groups = groups.into_iter().flat_map(|own| own.values());
    tables.extend(groups.map(|own| own.get("dependencies")));
    for (name, need) in tables
        .into_iter()
        .flatten()
        .filter_map(|own| own.as_table())
        .flatten()
    {
        let version = need.as_str();
        let version = version.or_else(|| need.get("version").and_then(|own| own.as_str()));
        // Without a version it is a folder, an address or a list of cases.
        if let Some(version) = version.filter(|_| name != "python") {
            // A plain number stands for a range there, as in Cargo.
            found.push(Wanted {
                ecosystem: Ecosystem::PyPi,
                name: name.clone(),
                version: version.to_owned(),
            });
        }
    }
    let sources = at(&["tool", "uv", "sources"]).and_then(|own| own.as_table());
    let elsewhere: HashSet<String> = sources
        .into_iter()
        .flat_map(|own| own.keys())
        .map(|name| one_spelling(name))
        .collect();
    found.retain(|own| !elsewhere.contains(&one_spelling(&own.name)));
    Some(found)
}

fn read_requirements(text: &str) -> Vec<Wanted> {
    let lines = text.lines().filter_map(|line| {
        let line = line.split(" #").next().unwrap_or_default().trim();
        // Other sources and files that it includes are looked at for the whole repository.
        let is_need = !line.starts_with(['#', '-']);
        is_need.then(|| python_need(line)).flatten()
    });
    lines.collect()
}

/// Reads `name[extra]==1.0; python_version > "3.9"`.
fn python_need(line: &str) -> Option<Wanted> {
    let line = line.split([';', '\\']).next()?.split(" --").next()?.trim();
    if line.contains(['@', '/', '$', '{']) {
        return None;
    }
    let is_part = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let end = line.find(|c| !is_part(c)).unwrap_or(line.len());
    let (name, rest) = line.split_at(end);
    let rest = match rest.trim_start().strip_prefix('[') {
        Some(extras) => extras.split_once(']')?.1,
        None => rest,
    };
    (!name.is_empty()).then(|| Wanted {
        ecosystem: Ecosystem::PyPi,
        name: name.to_owned(),
        version: rest.trim().to_owned(),
    })
}

/// A package that is new in a file.
struct New {
    path: String,
    line: u32,
    wanted: Wanted,
}

/// Asks the public registries whether the packages exist that a change adds.
///
/// This sends names of packages to servers outside, so call it only when the owner has switched it
/// on. It never fails: a file whose packages got no answer is in the report.
pub async fn check_names(
    files: &[FileDiff],
    texts: &impl FileTexts,
    private: &PrivateNames,
    registries: &Registries,
) -> ProgramReport {
    let deadline = Instant::now() + TIME_LIMIT;
    let mut report = ProgramReport::default();
    let manifests = files
        .iter()
        .filter(|file| file.status != FileStatus::Deleted)
        .filter_map(|file| Some((file, Manifest::of(&file.path)?)));
    let pip_files = PipCell::new();
    let mut new = Vec::new();
    for (index, (file, manifest)) in manifests.enumerate() {
        let read = read_new(file, manifest, texts, &pip_files);
        let read = match index {
            0..MAX_FILES => tokio::time::timeout_at(deadline, read).await.ok().flatten(),
            _ => None,
        };
        match read {
            Some(read) => new.extend(read),
            None => skip(&mut report, &file.path),
        }
    }
    new.retain(|own| !private.has(&own.wanted.name));
    for own in new.drain(MAX_NAMES.min(new.len())..) {
        skip(&mut report, &own.path);
    }
    let answers = stream::iter(new).map(|own| async move {
        let answer = tokio::time::timeout_at(deadline, registries.look_up(&own.wanted));
        let answer = answer.await.ok().flatten();
        (own, answer)
    });
    let answers: Vec<_> = answers.buffered(PARALLEL_REQUESTS).collect().await;
    let is_missing = |answer: &Option<Answer>| answer.is_some_and(|own| own != Answer::Exists);
    // Only now, because it is rarely needed and reads many files.
    let own_names = if answers.iter().any(|(_, answer)| is_missing(answer)) {
        let names = tokio::time::timeout_at(deadline, own_names(texts));
        names.await.ok().flatten()
    } else {
        Some(HashSet::new())
    };
    for (own, answer) in answers {
        match (answer, &own_names) {
            (Some(Answer::Exists), _) => {}
            (Some(answer), Some(names)) => {
                if !names.contains(&one_spelling(&own.wanted.name)) {
                    report.findings.push(finding(&own, answer));
                }
            }
            _ => skip(&mut report, &own.path),
        }
    }
    report
}

fn skip(report: &mut ProgramReport, path: &str) {
    let unseen = Unseen::File(path.to_owned());
    if !report.not_checked.contains(&unseen) {
        report.not_checked.push(unseen);
    }
}

/// `None` when a version of the file cannot be read. A file whose packages can come from elsewhere
/// has none that may be sent, and is no gap: nobody could tell from the public registry.
async fn read_new(
    file: &FileDiff,
    manifest: Manifest,
    texts: &impl FileTexts,
    pip_files: &PipCell,
) -> Option<Vec<New>> {
    let text = texts.text(&file.path, Side::New).await.ok()??;
    let old = match file.status {
        FileStatus::Added => None,
        _ => texts.text(&file.old_path, Side::Old).await.ok()?,
    };
    let Some(mut wanted) = manifest.read(&text) else {
        return Some(Vec::new());
    };
    let old = old.and_then(|old| manifest.read(&old)).unwrap_or_default();
    wanted.retain(|name, own| old.get(name) != Some(own));
    if wanted.is_empty() {
        return Some(Vec::new());
    }
    match manifest {
        Manifest::Npm => {
            let registries = npm_registries(&file.path, texts).await;
            wanted.retain(|_, own| registries.origin(&own.name) == Origin::Registry);
        }
        Manifest::PyProject => {
            if has_other_index(&file.path, texts, pip_files).await {
                wanted.clear();
            }
        }
        Manifest::Requirements => {
            let files = pip_files.get_or_init(|| PipFiles::read(texts)).await;
            if files
                .as_ref()
                .is_none_or(|all| all.has_other_source(&file.path))
            {
                wanted.clear();
            }
        }
        // A crate from elsewhere has to say so in its own line.
        Manifest::Cargo => {}
    }
    let new = wanted.into_values().map(|wanted| New {
        path: file.path.clone(),
        line: line_of(&text, &wanted.name),
        wanted,
    });
    Some(new.collect())
}

/// The folder of a file and all around it, each with the slash at its end.
fn folders(path: &str) -> impl Iterator<Item = &str> {
    let ends = path.match_indices('/').map(|(at, _)| at + 1);
    std::iter::once(0).chain(ends).map(|end| &path[..end])
}

async fn npm_registries(path: &str, texts: &impl FileTexts) -> NpmRegistries {
    let mut registries = NpmRegistries::default();
    for folder in folders(path) {
        for name in [".npmrc", ".yarnrc.yml", "pnpm-workspace.yaml"] {
            match texts.text(&format!("{folder}{name}"), Side::New).await {
                Ok(Some(text)) => registries.read(&text),
                Ok(None) => {}
                Err(_) => return NpmRegistries::unknown(),
            }
        }
    }
    registries
}

/// Whether packages of a `pyproject.toml` can come from elsewhere. A project around it can name the
/// source, and so can the settings of uv or any file for pip.
async fn has_other_index(path: &str, texts: &impl FileTexts, pip_files: &PipCell) -> bool {
    for folder in folders(path) {
        for name in ["pyproject.toml", "uv.toml"] {
            let is_public = match texts.text(&format!("{folder}{name}"), Side::New).await {
                Ok(None) => true,
                Ok(Some(text)) => toml::from_str(&text).is_ok_and(|own| !names_index(&own)),
                Err(_) => false,
            };
            if !is_public {
                return true;
            }
        }
    }
    let files = pip_files.get_or_init(|| PipFiles::read(texts)).await;
    files.as_ref().is_none_or(PipFiles::name_any_source)
}

/// Whether the settings of uv, Poetry or PDM name a source.
fn names_index(file: &toml::Value) -> bool {
    const PATHS: [&[&str]; 8] = [
        &["tool", "uv", "index"],
        &["tool", "uv", "index-url"],
        &["tool", "uv", "extra-index-url"],
        &["tool", "poetry", "source"],
        &["tool", "pdm", "source"],
        // At the top in `uv.toml`.
        &["index"],
        &["index-url"],
        &["extra-index-url"],
    ];
    let at = |path: &&[&str]| path.iter().try_fold(file, |own, key| own.get(key));
    PATHS.iter().any(|path| at(path).is_some())
}

/// The packages that the repository makes itself. They can be asked for without being published.
async fn own_names(texts: &impl FileTexts) -> Option<HashSet<String>> {
    let mut files = texts.files().await.ok()?;
    files.retain(|path| Manifest::of(path).is_some_and(|own| own != Manifest::Requirements));
    if files.len() > MAX_OWN_FILES {
        return None;
    }
    let mut names = HashSet::new();
    for path in files {
        let text = texts.text(&path, Side::New).await.ok()??;
        let name = if path.ends_with(".json") {
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|own| own["name"].as_str().map(one_spelling))
        } else {
            text.parse::<toml::Table>().ok().and_then(|own| {
                let own = ["package", "project"]
                    .iter()
                    .find_map(|key| own.get(*key))?;
                own.get("name")?.as_str().map(one_spelling)
            })
        };
        names.extend(name);
    }
    Some(names)
}

fn line_of(text: &str, name: &str) -> u32 {
    let is_part = |c: char| c.is_ascii_alphanumeric() || "-_./@".contains(c);
    let has_name = |line: &str| {
        line.match_indices(name).any(|(at, _)| {
            !line[..at].ends_with(is_part) && !line[at + name.len()..].starts_with(is_part)
        })
    };
    let at = text.lines().position(has_name).unwrap_or_default();
    u32::try_from(at + 1).unwrap_or(u32::MAX)
}

fn finding(own: &New, answer: Answer) -> ScanFinding {
    let Wanted {
        ecosystem,
        name,
        version,
    } = &own.wanted;
    let registry = match ecosystem {
        Ecosystem::Npm => "npm",
        Ecosystem::PyPi => "PyPI",
        Ecosystem::Cargo => "crates.io",
        Ecosystem::Go => "the Go proxy",
    };
    // npm says the same about a private package as about none.
    let can_be_private = *ecosystem == Ecosystem::Npm && name.starts_with('@');
    let (title, text) = match answer {
        Answer::NoSuchVersion => (
            format!("`{name}` has no such version"),
            format!(
                "{registry} has the package, but no version that fits what is written here. An install fails, or a build stops. Look up the newest version and name that one."
            ),
        ),
        _ if can_be_private => (
            format!("`{name}` is not on {registry}, or it is private"),
            format!(
                "{registry} does not show a package with this name. If it is yours and private, add it to the private packages in Settings. Otherwise the name is wrong."
            ),
        ),
        _ => (
            format!("The package `{name}` does not exist"),
            format!(
                "{registry} has no package with this name. AI tools sometimes invent one that sounds right. A stranger can publish something harmful under the name, and every install would then run it. Look up the real name, or remove the line."
            ),
        ),
    };
    ScanFinding {
        kind: FindingKind::MissingPackage,
        path: own.path.clone(),
        line: Some(own.line),
        severity: Severity::ShouldFix,
        uncertain: can_be_private && answer == Answer::NoSuchPackage,
        title,
        explanation: text,
        advisories: Vec::new(),
        identity: format!("missing {name} {}", crate::words::plain(version, 40)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(manifest: Manifest, text: &str) -> Vec<String> {
        let found = manifest.read(text).unwrap().into_values();
        found
            .map(|own| format!("{} {}", own.name, own.version))
            .collect()
    }

    #[test]
    fn only_what_comes_from_the_public_registry_is_read() {
        let npm = r#"{"dependencies": {"react": "^18.0.0", "ui": "workspace:*", "a": "file:../a",
            "b": "github:x/b", "c": "npm:real@1"}, "devDependencies": {"@types/node": "20.1.0"}}"#;
        assert_eq!(
            names(Manifest::Npm, npm),
            ["@types/node 20.1.0", "react ^18.0.0"]
        );

        let cargo = "[dependencies]\nserde = \"1\"\nown = { path = \"../own\" }\nx = { package = \"real-x\", version = \"2\" }\n\
                     a = { workspace = true }\n[target.'cfg(unix)'.dependencies]\nrustix = \"1\"\n\
                     [workspace.dependencies]\ntokio = { version = \"1\" }";
        assert_eq!(
            names(Manifest::Cargo, cargo),
            ["real-x 2", "rustix 1", "serde 1", "tokio 1"]
        );

        let python = "[project]\ndependencies = [\"requests[socks]==2.31.0; python_version > '3.9'\", \"x @ https://a.b/x\"]\n\
                      [dependency-groups]\ndev = [\"pytest>=8\", {include-group = \"a\"}]\n\
                      [tool.poetry.dependencies]\npython = \"^3.12\"\nflask = \"^3\"\nown = {path = \"../own\"}\n\
                      [tool.uv.sources]\npytest = {git = \"https://a.b/c\"}";
        assert_eq!(
            names(Manifest::PyProject, python),
            ["flask ^3", "requests ==2.31.0"]
        );

        let pip = "# tools\nDjango==5.0 --hash=sha256:1\nurllib3>=2 # new\n-e .\n./local\n";
        assert_eq!(
            names(Manifest::Requirements, pip),
            ["Django ==5.0", "urllib3 >=2"]
        );
    }

    #[test]
    fn the_line_is_that_of_the_whole_name() {
        assert_eq!(line_of("\"react-dom\": 1\n\"react\": 1", "react"), 2);
    }
}

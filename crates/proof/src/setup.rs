//! What a repository needs before its first proof, and what is out of date in one that has it.

use knightsaber_github::{BranchFile, Draft, GitHubError, Proposed, RepoClient};
use serde_json::{Map, Value};

use crate::guide::AppSettings;

/// The branch of the pull request that brings the files.
const SETUP_BRANCH: &str = "knightsaber/proofs";

const GUIDE: &str = ".knightsaber/PROOF.md";
const GUIDE_TEXT: &str = include_str!("../../../proof-runner/.knightsaber/PROOF.md");
/// These are the same in every repository.
const RUNNER: [(&str, &str); 4] = [
    (
        ".github/workflows/knightsaber-proof.yml",
        include_str!("../../../proof-runner/.github/workflows/knightsaber-proof.yml"),
    ),
    (
        ".knightsaber/runner/package.json",
        include_str!("../../../proof-runner/.knightsaber/runner/package.json"),
    ),
    (
        ".knightsaber/runner/package-lock.json",
        include_str!("../../../proof-runner/.knightsaber/runner/package-lock.json"),
    ),
    (
        ".knightsaber/runner/proof.mjs",
        include_str!("../../../proof-runner/.knightsaber/runner/proof.mjs"),
    ),
];
const PACKAGE: &str = "package.json";
/// The lock file of each package manager, how it installs, and what stands before a script.
const MANAGERS: [(&str, &str, &str); 5] = [
    (
        "pnpm-lock.yaml",
        "corepack pnpm install --frozen-lockfile",
        "corepack pnpm run",
    ),
    (
        "yarn.lock",
        "corepack yarn install --frozen-lockfile",
        "corepack yarn run",
    ),
    (
        "bun.lock",
        "npx --yes bun install --frozen-lockfile",
        "npx --yes bun run",
    ),
    (
        "bun.lockb",
        "npx --yes bun install --frozen-lockfile",
        "npx --yes bun run",
    ),
    ("package-lock.json", "npm ci", "npm run"),
];

/// Opens a pull request with the files that a repository lacks for proofs, or that are out of date
/// there.
pub async fn open_setup(repo: &RepoClient) -> Result<Proposed, GitHubError> {
    let draft = |found: &[BranchFile]| {
        let texts = found.iter().map(|file| match file {
            BranchFile::Missing => None,
            BranchFile::Text(text) => Some(text.clone()),
            BranchFile::Unusable => Some(String::new()),
        });
        prepare(&texts.collect::<Vec<_>>())
    };
    repo.propose(SETUP_BRANCH, &setup_paths(), draft).await
}

/// The files to look at, in the order that [`prepare`] expects.
fn setup_paths() -> Vec<&'static str> {
    let runner = RUNNER.iter().map(|(path, _)| *path);
    let managers = MANAGERS.iter().map(|(path, ..)| *path);
    [GUIDE, PACKAGE]
        .into_iter()
        .chain(runner)
        .chain(managers)
        .collect()
}

/// Compares a repository with what proofs need. `found` has a text for each of [`setup_paths`] that
/// is there, and an empty one for a file that cannot be read. Returns nothing when all is well.
///
/// `PROOF.md` belongs to the people of the repository, so one that is there stays as it is.
fn prepare(found: &[Option<String>]) -> Option<Draft> {
    let paths = setup_paths();
    let text = |path: &str| {
        let at = paths.iter().position(|known| *known == path)?;
        found.get(at)?.as_deref()
    };
    let is_same = |old: &str, new: &str| old.replace("\r\n", "\n") == new;
    let outdated = RUNNER
        .iter()
        .filter(|(path, new)| !text(path).is_some_and(|old| is_same(old, new)));
    let replaced: Vec<&str> = outdated
        .clone()
        .map(|(path, _)| *path)
        .filter(|path| text(path).is_some())
        .collect();
    let mut files: Vec<_> = outdated
        .map(|(path, new)| ((*path).to_owned(), (*new).to_owned()))
        .collect();
    let mut body = String::new();
    let is_new = text(GUIDE).is_none();
    if is_new {
        let app = text(PACKAGE).and_then(|package| guess(package, |path| text(path).is_some()));
        body += "This adds what knightsaber needs to try pull requests in the real app.\n\n";
        body += match &app {
            Some(_) => {
                "**Before you merge, check `.knightsaber/PROOF.md`.** The commands and the address in \
                 it are a guess from `package.json`. Say there what the app does and what the test \
                 data contains. Use test data only, because everyone who can read this repository \
                 can read the file.\n"
            }
            None => {
                "**Before you merge, fill in `.knightsaber/PROOF.md`.** It was not clear how this \
                 app starts, so `start` is empty, and no proof can run until it has a command. \
                 Check `address` too. Use test data only, because everyone who can read this \
                 repository can read the file.\n"
            }
        };
        files.insert(0, (GUIDE.to_owned(), guide(app)));
    } else if !files.is_empty() {
        body += "This brings the files that run the proofs up to date. `.knightsaber/PROOF.md` stays \
                 as it is.\n";
    }
    if files.is_empty() {
        return None;
    }
    if !replaced.is_empty() {
        body += "\nThese files are replaced. If you have changed one yourself, look at the \
                 difference first:\n";
        for path in replaced {
            body += &format!("- `{path}`\n");
        }
    }
    body += "\nMerging starts nothing by itself unless proofs are set to Automatic. After that, \
             comment `/prove` on a pull request. The GitHub App of knightsaber needs the permission \
             \"Actions: Read and write\" for it.\n";
    let title = if is_new {
        "Set up proofs"
    } else {
        "Update the files for proofs"
    };
    Some(Draft {
        title: title.to_owned(),
        body,
        files,
    })
}

/// The template with other settings.
fn guide(app: Option<AppSettings>) -> String {
    let app = app.unwrap_or_else(|| settings("", String::new(), 3000));
    let app = serde_json::to_string_pretty(&app).unwrap_or_default();
    let (before, rest) = GUIDE_TEXT.split_once("```json\n").unwrap_or_default();
    let (_, after) = rest.split_once("\n```").unwrap_or_default();
    format!("{before}```json\n{app}\n```{after}")
}

fn settings(install: &str, start: String, port: u16) -> AppSettings {
    AppSettings {
        install: install.to_owned(),
        start,
        stop: String::new(),
        address: format!("http://localhost:{port}"),
        ready: "/".to_owned(),
        ready_seconds: 120,
        env: std::collections::BTreeMap::new(),
        sign_in: Vec::new(),
        needs_docker: false,
    }
}

/// Reads from `package.json` how the app probably starts.
fn guess(package: &str, is_there: impl Fn(&str) -> bool) -> Option<AppSettings> {
    let package: Value = serde_json::from_str(package).ok()?;
    let scripts: &Map<String, Value> = package.get("scripts")?.as_object()?;
    let script = |name: &str| scripts.get(name)?.as_str();
    let can_build = script("build").is_some();
    let name = ["start", "preview", "dev"]
        .into_iter()
        .find(|name| script(name).is_some() && (*name != "preview" || can_build))?;
    let (install, run) = MANAGERS
        .iter()
        .find(|(lock, ..)| is_there(lock))
        .map_or(("npm install", "npm run"), |(_, install, run)| {
            (*install, *run)
        });
    let install = if can_build && name != "dev" {
        format!("{install} && {run} build")
    } else {
        install.to_owned()
    };
    let port = port(script(name)?);
    Some(settings(&install, format!("{run} {name}"), port))
}

/// The port that a script names, or the one its program takes by itself.
fn port(script: &str) -> u16 {
    let words: Vec<&str> = script.split([' ', '=']).collect();
    let named = words.windows(2).find_map(|pair| {
        let is_port = ["--port", "-p", "PORT"].contains(&pair[0]);
        pair[1].parse().ok().filter(|port| is_port && *port > 0)
    });
    let usual = || {
        let known = [
            ("vite preview", 4173),
            ("vite", 5173),
            ("astro", 4321),
            ("ng serve", 4200),
        ];
        let known = known.into_iter().find(|(name, _)| script.contains(name));
        known.map_or(3000, |(_, port)| port)
    };
    named.unwrap_or_else(usual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::{Guide, GuideError};

    fn found(files: &[(&str, &str)]) -> Vec<Option<String>> {
        let text = |path: &str| files.iter().find(|(known, _)| *known == path);
        let paths = setup_paths().into_iter();
        paths
            .map(|path| text(path).map(|(_, text)| (*text).to_owned()))
            .collect()
    }

    fn written(files: &[(&str, &str)]) -> String {
        prepare(&found(files)).unwrap().files[0].1.clone()
    }

    #[test]
    fn an_empty_repository_gets_everything_and_has_to_say_how_it_starts() {
        let setup = prepare(&found(&[])).unwrap();
        let paths: Vec<_> = setup.files.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!((paths.len(), paths[0]), (5, GUIDE));
        assert!(setup.body.contains("fill in `.knightsaber/PROOF.md`"));
        assert!(!setup.body.contains("are replaced"));
        let guide = Guide::parse(&setup.files[0].1);
        assert_eq!(guide, Err(GuideError::Unusable("\"start\" is empty")));
    }

    #[test]
    fn a_repository_that_is_up_to_date_needs_nothing() {
        let mut files = RUNNER.to_vec();
        files.push((GUIDE, "our own words"));
        assert_eq!(prepare(&found(&files)), None);
        let windows = RUNNER.map(|(path, text)| (path, text.replace('\n', "\r\n")));
        let mut windows: Vec<_> = windows
            .iter()
            .map(|(path, text)| (*path, text.as_str()))
            .collect();
        windows.push((GUIDE, ""));
        assert_eq!(prepare(&found(&windows)), None);
    }

    #[test]
    fn an_old_runner_is_replaced_and_the_guide_stays() {
        let mut files = RUNNER.to_vec();
        files[3].1 = "old";
        files.push((GUIDE, "our own words"));
        let setup = prepare(&found(&files)).unwrap();
        assert_eq!(setup.title, "Update the files for proofs");
        let paths: Vec<_> = setup.files.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, [RUNNER[3].0]);
        assert!(setup.body.contains("- `.knightsaber/runner/proof.mjs`"));
    }

    #[test]
    fn the_guide_begins_with_a_guess_from_the_package() {
        let package = |scripts: &str| format!("{{\"scripts\": {{{scripts}}}}}");
        for (lock, scripts, install, start, address) in [
            (
                "package-lock.json",
                r#""start": "node server.js""#,
                "npm ci",
                "npm run start",
                3000,
            ),
            (
                "pnpm-lock.yaml",
                r#""start": "next start -p 4000", "build": "next build", "dev": "next""#,
                "corepack pnpm install --frozen-lockfile && corepack pnpm run build",
                "corepack pnpm run start",
                4000,
            ),
            (
                "yarn.lock",
                r#""preview": "vite preview", "build": "vite build", "dev": "vite""#,
                "corepack yarn install --frozen-lockfile && corepack yarn run build",
                "corepack yarn run preview",
                4173,
            ),
            (
                "none",
                r#""dev": "PORT=8080 vite", "build": "vite build""#,
                "npm install",
                "npm run dev",
                8080,
            ),
        ] {
            let text = written(&[(PACKAGE, &package(scripts)), (lock, "")]);
            let guide = Guide::parse(&text).unwrap();
            assert!(guide.text.starts_with("# How to try this app"));
            assert_eq!(
                (guide.app.install.as_str(), guide.app.start.as_str()),
                (install, start)
            );
            assert_eq!(guide.app.address, format!("http://localhost:{address}"));
        }
        for unclear in ["", "{", "{}", r#"{"scripts": {"test": "x"}}"#] {
            assert!(Guide::parse(&written(&[(PACKAGE, unclear)])).is_err());
        }
    }
}

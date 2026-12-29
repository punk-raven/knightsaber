//! Reads which packages a lock file pins. The files come from a pull request, so every reader takes
//! any text without a panic, in time and memory that grow with its size.

mod bun;
mod cargo;
mod go;
mod graph;
mod lines;
mod npm;
mod pnpm;
mod python;
mod yarn;

use thiserror::Error;

use super::Ecosystem;

/// Where a package comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// The public registry of its ecosystem.
    Registry,
    /// The lock file leaves it to the settings of the package manager.
    Unstated,
    /// Git, a folder, a workspace, another registry or an address elsewhere.
    Elsewhere,
}

/// How a project uses a package. `None` where the lock file does not tell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub is_direct: Option<bool>,
    pub is_only_for_development: Option<bool>,
}

impl Usage {
    /// The usage of a package that is in the file twice.
    pub fn and(self, other: Self) -> Self {
        Self {
            is_direct: join(self.is_direct, other.is_direct, |a, b| a || b),
            is_only_for_development: join(
                self.is_only_for_development,
                other.is_only_for_development,
                |a, b| a && b,
            ),
        }
    }
}

fn join(a: Option<bool>, b: Option<bool>, both: impl Fn(bool, bool) -> bool) -> Option<bool> {
    match (a, b) {
        (Some(a), Some(b)) => Some(both(a, b)),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Package {
    pub name: String,
    pub version: String,
    pub origin: Origin,
    pub usage: Usage,
    /// Where the file names the version, counted from 1.
    pub line: u32,
}

/// What a lock file pins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Contents {
    pub packages: Vec<Package>,
    /// Entries that name no exact version.
    pub not_pinned: usize,
    /// Other files that are read together with it, as they are written there. Only those of pip.
    pub includes: Vec<String>,
    /// Whether it names a source other than PyPI, which then counts for every package. Only for pip.
    pub has_other_source: bool,
}

/// Why a lock file cannot be used. It never quotes the file, which can contain a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(super) enum Unreadable {
    #[error("its format is broken or unknown")]
    Format,
    #[error("it names too many packages")]
    TooManyPackages,
}

/// Far more than any project has.
const MAX_PACKAGES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockfileKind {
    Npm,
    Yarn,
    Pnpm,
    Bun,
    /// The old format of Bun, which is not text.
    BunBinary,
    Uv,
    Poetry,
    Pipfile,
    Requirements,
    Cargo,
    GoMod,
    GoSum,
}

impl LockfileKind {
    pub fn of(path: &str) -> Option<Self> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        if folder.split('/').any(|part| part == "node_modules") {
            return None;
        }
        Some(match name {
            "package-lock.json" | "npm-shrinkwrap.json" => Self::Npm,
            "yarn.lock" => Self::Yarn,
            "pnpm-lock.yaml" => Self::Pnpm,
            "bun.lock" => Self::Bun,
            "bun.lockb" => Self::BunBinary,
            "uv.lock" => Self::Uv,
            "poetry.lock" => Self::Poetry,
            "Pipfile.lock" => Self::Pipfile,
            "Cargo.lock" => Self::Cargo,
            "go.mod" => Self::GoMod,
            "go.sum" => Self::GoSum,
            _ => {
                let stem = name.strip_suffix(".txt")?;
                let is_requirements = stem.contains("requirements")
                    || stem == "constraints"
                    || folder.rsplit('/').next() == Some("requirements");
                is_requirements.then_some(Self::Requirements)?
            }
        })
    }

    pub fn ecosystem(self) -> Ecosystem {
        match self {
            Self::Npm | Self::Yarn | Self::Pnpm | Self::Bun | Self::BunBinary => Ecosystem::Npm,
            Self::Uv | Self::Poetry | Self::Pipfile | Self::Requirements => Ecosystem::PyPi,
            Self::Cargo => Ecosystem::Cargo,
            Self::GoMod | Self::GoSum => Ecosystem::Go,
        }
    }

    /// The files next to it that can name another registry.
    pub fn registry_settings(self) -> &'static [&'static str] {
        match self {
            Self::Npm => &[".npmrc"],
            Self::Pnpm => &[".npmrc", "pnpm-workspace.yaml"],
            Self::Yarn => &[".yarnrc.yml"],
            _ => &[],
        }
    }

    pub fn read(self, text: &str) -> Result<Contents, Unreadable> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let contents = match self {
            Self::Npm => npm::read(text),
            Self::Yarn => yarn::read(text),
            Self::Pnpm => pnpm::read(text),
            Self::Bun => bun::read(text),
            Self::BunBinary => Err(Unreadable::Format),
            Self::Uv => python::read_uv(text),
            Self::Poetry => python::read_poetry(text),
            Self::Pipfile => python::read_pipfile(text),
            Self::Requirements => Ok(python::read_requirements(text)),
            Self::Cargo => cargo::read(text),
            Self::GoMod => go::read_mod(text),
            Self::GoSum => Ok(go::read_sum(text)),
        }?;
        if contents.packages.len() > MAX_PACKAGES {
            return Err(Unreadable::TooManyPackages);
        }
        Ok(contents)
    }
}

pub(super) use go::lists_every_module;

impl From<Vec<Package>> for Contents {
    fn from(packages: Vec<Package>) -> Self {
        Self {
            packages,
            ..Self::default()
        }
    }
}

/// Splits "@acme/ui@npm:1.2.3" at the "@" after the name.
fn split_spec(spec: &str) -> Option<(&str, &str)> {
    let at = spec.get(1..)?.find('@')? + 1;
    Some((&spec[..at], &spec[at + 1..]))
}

/// Whether this is a version and not an address, a folder or a branch.
fn is_version(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit()) && !text.contains(['/', ':'])
}

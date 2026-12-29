//! Tells packages of the public registries from all others, whose names must not leave the server.

use super::Origin;

const NPM: [&str; 4] = [
    "registry.npmjs.org",
    "registry.npmjs.com",
    "registry.yarnpkg.com",
    "registry.npmmirror.com",
];
const PYPI: [&str; 4] = [
    "pypi.org",
    "pypi.python.org",
    "files.pythonhosted.org",
    // Serves builds of the same packages for graphics cards.
    "download.pytorch.org",
];

pub(super) fn npm_origin(url: &str) -> Origin {
    origin(url, &NPM)
}

pub(super) fn pypi_origin(url: &str) -> Origin {
    origin(url, &PYPI)
}

fn origin(url: &str, public: &[&str]) -> Origin {
    match host(url) {
        Some(host) if public.contains(&host) => Origin::Registry,
        _ => Origin::Elsewhere,
    }
}

/// The host of a web address, which has to be spelled plainly to count as public.
fn host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    Some(host.strip_suffix(":443").unwrap_or(host))
}

/// The package that an address on the registry of npm really delivers. A lock file can name one
/// package and load another.
pub(super) fn npm_tarball(url: &str) -> Option<(String, String)> {
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let path = path.split(['?', '#']).next()?;
    let (name, file) = path.split_once("/-/")?;
    let name = name.replace("%2f", "/").replace("%2F", "/");
    let base = name.rsplit('/').next()?;
    let version = file
        .strip_suffix(".tgz")?
        .strip_prefix(base)?
        .strip_prefix('-')?;
    Some((name.clone(), version.to_owned()))
}

/// Which registry the packages of npm come from where the lock file does not say it, as set in
/// `.npmrc`, `.yarnrc.yml` or `pnpm-workspace.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct NpmRegistries {
    is_private_by_default: bool,
    /// Scopes with a registry of their own, like "@acme", and whether it is public.
    scopes: Vec<(String, bool)>,
}

impl NpmRegistries {
    /// For settings that could not be read. No name leaves the server then.
    pub fn unknown() -> Self {
        Self {
            is_private_by_default: true,
            scopes: Vec::new(),
        }
    }

    pub fn origin(&self, name: &str) -> Origin {
        let scope = name.split_once('/').map(|(scope, _)| scope);
        let of_scope =
            scope.and_then(|scope| self.scopes.iter().rev().find(|(own, _)| own == scope));
        let is_public = of_scope.map_or(!self.is_private_by_default, |(_, is_public)| *is_public);
        if is_public {
            Origin::Registry
        } else {
            Origin::Elsewhere
        }
    }

    /// Reads all three formats, because their relevant lines differ enough.
    pub fn read(&mut self, text: &str) {
        let is_public = |url: &str| npm_origin(unquote(url)) == Origin::Registry;
        // The scope that the lines below it are about, in `.yarnrc.yml`.
        let mut scope = None;
        for line in text.lines() {
            let line = without_comment(line);
            if line.trim().is_empty() {
                continue;
            }
            if !line.starts_with([' ', '\t']) {
                scope = None;
            }
            let line = line.trim();
            if let Some((name, url)) = line.split_once('=') {
                let (name, url) = (name.trim(), url.trim());
                if name == "registry" {
                    self.is_private_by_default = !is_public(url);
                } else if let Some(scope) = name.strip_suffix(":registry") {
                    self.scopes.push((scope.to_owned(), is_public(url)));
                }
                continue;
            }
            let Some((name, value)) = line.split_once(": ") else {
                scope = line.strip_suffix(':').map(unquote);
                continue;
            };
            let (name, value) = (unquote(name.trim()), value.trim());
            match (name, scope) {
                ("npmRegistryServer", Some(scope)) if scope != "npmScopes" => {
                    let scope = format!("@{}", scope.trim_start_matches('@'));
                    self.scopes.push((scope, is_public(value)));
                }
                ("npmRegistryServer", _) => self.is_private_by_default = !is_public(value),
                ("default", Some("registries")) => self.is_private_by_default = !is_public(value),
                (name, Some("registries")) if name.starts_with('@') => {
                    self.scopes.push((name.to_owned(), is_public(value)));
                }
                _ => {}
            }
        }
    }
}

/// A comment begins at the start or after a space. Anywhere else the sign is part of a value.
fn without_comment(line: &str) -> &str {
    let mut signs = line.match_indices('#').map(|(at, _)| at);
    let begins = signs.find(|at| *at == 0 || line[..*at].ends_with([' ', '\t']));
    begins.map_or(line, |at| &line[..at])
}

fn unquote(text: &str) -> &str {
    text.trim_matches(['"', '\''])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plainly_spelled_public_hosts_count() {
        for public in [
            "https://registry.npmjs.org/a/-/a-1.0.0.tgz",
            "https://user:pw@registry.npmjs.org/a",
            "http://registry.yarnpkg.com:443/a",
        ] {
            assert_eq!(npm_origin(public), Origin::Registry, "{public}");
        }
        for private in [
            "https://npm.acme.test/a",
            "https://registry.npmjs.org.evil.test/a",
            "https://registry.npmjs.org\\@evil.test/a",
            "https://evil.test/registry.npmjs.org",
            "git+ssh://git@github.com/acme/a.git",
            "file:../a",
            "",
        ] {
            assert_eq!(npm_origin(private), Origin::Elsewhere, "{private}");
        }
    }

    #[test]
    fn an_address_names_the_package_it_delivers() {
        let read = |url: &str| npm_tarball(url).map(|(name, version)| format!("{name} {version}"));
        let base = "https://registry.npmjs.org";
        assert_eq!(
            read(&format!("{base}/@acme/ui/-/ui-1.0.0-rc.1.tgz#abc")),
            Some("@acme/ui 1.0.0-rc.1".into())
        );
        assert_eq!(
            read(&format!("{base}/@acme%2fui/-/ui-2.0.0.tgz")),
            Some("@acme/ui 2.0.0".into())
        );
        assert_eq!(read(&format!("{base}/odd")), None);
    }

    #[test]
    fn settings_of_all_package_managers_name_private_registries() {
        let read = |text: &str| {
            let mut registries = NpmRegistries::default();
            registries.read(text);
            ["left-pad", "@acme/ui"].map(|name| registries.origin(name) == Origin::Registry)
        };
        assert_eq!(read(""), [true, true]);
        assert_eq!(read("registry=https://npm.acme.test/\n"), [false, false]);
        assert_eq!(
            read("@acme:registry = https://npm.acme.test/\n//npm.acme.test/:_authToken=${T}"),
            [true, false]
        );
        assert_eq!(
            read("nodeLinker: node-modules\nnpmRegistryServer: \"https://npm.acme.test\"\n"),
            [false, false]
        );
        let scoped = "npmScopes:\n  acme:\n    npmRegistryServer: \"https://npm.acme.test\"\n";
        assert_eq!(read(scoped), [true, false]);
        let pnpm = "packages:\n  - apps/*\nregistries:\n  '@acme': https://npm.acme.test/\n";
        assert_eq!(read(pnpm), [true, false]);
        let unknown = NpmRegistries::unknown();
        assert_eq!(unknown.origin("left-pad"), Origin::Elsewhere);
    }
}

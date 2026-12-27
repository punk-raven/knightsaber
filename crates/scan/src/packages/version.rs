//! The order of versions, which decides what the smallest repaired one is.

use std::cmp::Ordering;

use semver::{BuildMetadata, Version as Semver};

use super::Ecosystem;

/// A version of a package. Only letters, digits and a few marks can be in one, so its text is safe to
/// show. Versions of different ecosystems have no order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Version {
    Semver(Semver),
    Python(PythonVersion),
}

impl Version {
    pub fn parse(ecosystem: Ecosystem, text: &str) -> Option<Self> {
        const MAX_BYTES: usize = 128;
        let is_plain = |c: char| c.is_ascii_alphanumeric() || ".-_+!".contains(c);
        if text.len() > MAX_BYTES || !text.chars().all(is_plain) {
            return None;
        }
        match ecosystem {
            Ecosystem::PyPi => PythonVersion::parse(text).map(Self::Python),
            Ecosystem::Npm | Ecosystem::Cargo | Ecosystem::Go => semver(text).map(Self::Semver),
        }
    }
}

/// Also reads "13.0" and "0", which advisories use as limits, and the "v" of Go.
fn semver(text: &str) -> Option<Semver> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut version = Semver::parse(text).ok().or_else(|| {
        let mut numbers = text.split('.').map(|number| number.parse().ok());
        let mut next = || numbers.next().unwrap_or(Some(0));
        let version = Semver::new(next()?, next()?, next()?);
        numbers.next().is_none().then_some(version)
    })?;
    // It has no meaning for the order, but `semver` compares it.
    version.build = BuildMetadata::EMPTY;
    Some(version)
}

/// Follows PEP 440, without the local part, which does not matter for advisories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PythonVersion {
    epoch: u64,
    /// Without zeros at the end, because 1.0 and 1.0.0 are the same.
    release: Vec<u64>,
    /// The kind of an early version and its number. A final version comes after all of them.
    pre: (u8, u64),
    /// 0 stands for none, and the first is 1.
    post: u64,
    dev: u64,
}

const PRE_ONLY_DEV: (u8, u64) = (0, 0);
const PRE_NONE: (u8, u64) = (4, 0);
const NO_DEV: u64 = u64::MAX;

impl PythonVersion {
    fn parse(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        let text = text.strip_prefix('v').unwrap_or(&text);
        let public = text.split('+').next()?;
        let (epoch, rest) = match public.split_once('!') {
            Some((epoch, rest)) => (epoch.parse().ok()?, rest),
            None => (0, public),
        };
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let (numbers, mut suffix) = rest.split_at(end);
        let mut release: Vec<u64> = numbers
            .trim_end_matches('.')
            .split('.')
            .map(|number| number.parse().ok())
            .collect::<Option<_>>()?;
        while release.len() > 1 && release.last() == Some(&0) {
            release.pop();
        }

        let mut version = Self {
            epoch,
            release,
            pre: PRE_NONE,
            post: 0,
            dev: NO_DEV,
        };
        let mut has_pre = false;
        while !suffix.is_empty() {
            let (label, number, rest) = segment(suffix)?;
            match label {
                "a" | "alpha" => version.pre = (1, number),
                "b" | "beta" => version.pre = (2, number),
                "rc" | "c" | "pre" | "preview" => version.pre = (3, number),
                "post" | "rev" | "r" | "" => version.post = number.checked_add(1)?,
                "dev" => version.dev = number,
                _ => return None,
            }
            has_pre |= version.pre != PRE_NONE;
            suffix = rest;
        }
        if version.dev != NO_DEV && !has_pre && version.post == 0 {
            version.pre = PRE_ONLY_DEV;
        }
        Some(version)
    }
}

/// Splits "rc1.post2" into "rc", 1 and ".post2". A dash before a number means "post".
fn segment(text: &str) -> Option<(&str, u64, &str)> {
    const SEPARATORS: [char; 3] = ['.', '-', '_'];
    let text = text.trim_start_matches(SEPARATORS);
    let label = text
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (label, rest) = text.split_at(label);
    let rest = if label.is_empty() {
        rest
    } else {
        rest.trim_start_matches(SEPARATORS)
    };
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let (number, rest) = rest.split_at(digits);
    if label.is_empty() && number.is_empty() {
        return None;
    }
    let number = if number.is_empty() {
        0
    } else {
        number.parse().ok()?
    };
    Some((label, number, rest))
}

impl Ord for PythonVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.epoch.cmp(&other.epoch))
            .then_with(|| self.release.cmp(&other.release))
            .then_with(|| self.pre.cmp(&other.pre))
            .then_with(|| self.post.cmp(&other.post))
            .then_with(|| self.dev.cmp(&other.dev))
    }
}

impl PartialOrd for PythonVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rising(ecosystem: Ecosystem, versions: &[&str]) {
        let parsed: Vec<_> = versions
            .iter()
            .map(|text| Version::parse(ecosystem, text).expect(text))
            .collect();
        for (index, pair) in parsed.windows(2).enumerate() {
            assert!(pair[0] < pair[1], "{:?}", &versions[index..index + 2]);
        }
    }

    #[test]
    fn python_versions_follow_pep_440() {
        assert_rising(
            Ecosystem::PyPi,
            &[
                "1.0.dev456",
                "1.0a1",
                "1.0a2.dev456",
                "1.0a12",
                "1.0b1.dev456",
                "1.0b2",
                "1.0b2.post345",
                "1.0rc1",
                "1.0",
                "1.0.post456",
                "1.0.15",
                "1.1.dev1",
                "1.10",
                "1!0.5",
            ],
        );
        let python = |text| Version::parse(Ecosystem::PyPi, text);
        assert_eq!(python("1.0"), python("v1.0.0+cu121"));
        assert_eq!(python("1.0-1"), python("1.0.post1"));
        assert_eq!(python("1.0-RC.1"), python("1.0rc1"));
        for broken in [
            "",
            "x",
            "1..2",
            "1.0 or 2",
            "99999999999999999999999",
            "1.0zz1",
            "1.0+<b>",
        ] {
            assert_eq!(python(broken), None, "{broken}");
        }
    }

    #[test]
    fn semantic_versions_also_come_short_and_with_a_v() {
        let versions = [
            "0",
            "0.1.0-alpha",
            "0.1",
            "1.2.3",
            "13.0",
            "v13.0.1+incompatible",
        ];
        assert_rising(Ecosystem::Go, &versions);
        for broken in ["", "x", "1.2.3.4", "file:../a", "latest"] {
            assert_eq!(Version::parse(Ecosystem::Npm, broken), None, "{broken}");
        }
    }
}

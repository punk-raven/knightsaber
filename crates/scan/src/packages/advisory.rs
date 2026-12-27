//! What OSV reports about a package, reduced to what a finding needs.

use cvss::{Cvss, Severity};
use serde::Deserialize;
use serde_json::Value;

use super::version::Version;
use super::{Ecosystem, PackageId};

/// How bad a hole is, in the words of GitHub's database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Danger {
    Unknown,
    Low,
    Moderate,
    High,
    Critical,
}

impl Danger {
    pub fn word(self) -> &'static str {
        match self {
            Self::Unknown => "severity unknown",
            Self::Low => "low",
            Self::Moderate => "moderate",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        Some(match word.to_ascii_uppercase().as_str() {
            "LOW" => Self::Low,
            "MODERATE" | "MEDIUM" => Self::Moderate,
            "HIGH" => Self::High,
            "CRITICAL" => Self::Critical,
            _ => return None,
        })
    }

    /// Reads a vector of version 3 or 4 of the Common Vulnerability Scoring System.
    fn from_vector(vector: &str) -> Option<Self> {
        /// The `cvss` crate checks this only for version 4, and gives an incomplete vector a low
        /// score.
        const NEEDED_IN_VERSION_3: [&str; 8] = ["AV", "AC", "PR", "UI", "S", "C", "I", "A"];
        let vector: Cvss = vector.parse().ok()?;
        let has = |name: &&str| vector.metrics().any(|(metric, _)| metric.name() == *name);
        let is_version_4 = matches!(vector, Cvss::CvssV40(_));
        if !is_version_4 && !NEEDED_IN_VERSION_3.iter().all(has) {
            return None;
        }
        Some(match vector.severity() {
            Severity::Critical => Self::Critical,
            Severity::High => Self::High,
            Severity::Medium => Self::Moderate,
            Severity::Low | Severity::None => Self::Low,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct Advisory {
    pub id: String,
    /// The same hole in other databases.
    aliases: Vec<String>,
    pub summary: String,
    pub danger: Danger,
    /// The package was made to do harm, or this version of it was.
    pub is_malware: bool,
    is_withdrawn: bool,
    affected: Vec<Affected>,
}

#[derive(Debug, Clone)]
struct Affected {
    ecosystem: String,
    name: String,
    /// In the order of the versions: from `introduced` up to `fixed`, over and over.
    ranges: Vec<Vec<Event>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Introduced(String),
    Fixed(String),
}

/// The answer of `GET /v1/vulns/{id}`. Only the fields that are used are read, because some records
/// list thousands of versions.
#[derive(Deserialize)]
pub(super) struct Record {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    summary: String,
    withdrawn: Option<Value>,
    #[serde(default)]
    severity: Vec<RecordSeverity>,
    #[serde(default)]
    affected: Vec<RecordAffected>,
    #[serde(default)]
    database_specific: Value,
}

#[derive(Deserialize)]
struct RecordSeverity {
    score: String,
}

#[derive(Deserialize)]
struct RecordAffected {
    package: Option<RecordPackage>,
    #[serde(default)]
    ranges: Vec<RecordRange>,
    /// Some databases name the severity here and not for the whole record.
    #[serde(default)]
    severity: Vec<RecordSeverity>,
}

#[derive(Deserialize)]
struct RecordPackage {
    ecosystem: String,
    name: String,
}

#[derive(Deserialize)]
struct RecordRange {
    r#type: String,
    #[serde(default)]
    events: Vec<RecordEvent>,
}

#[derive(Deserialize)]
struct RecordEvent {
    introduced: Option<String>,
    fixed: Option<String>,
}

impl From<Record> for Advisory {
    fn from(record: Record) -> Self {
        /// Keeps the cache small. Real records have a handful.
        const MAX_EVENTS: usize = 200;
        const MAX_AFFECTED: usize = 50;
        const MAX_ALIASES: usize = 50;
        const SUMMARY_CHARS: usize = 300;

        let word = record.database_specific["severity"].as_str();
        let vectors = record
            .affected
            .iter()
            .flat_map(|affected| &affected.severity)
            .chain(&record.severity);
        let dangers = vectors.filter_map(|severity| Danger::from_vector(&severity.score));
        let danger = word
            .and_then(Danger::from_word)
            .or_else(|| dangers.max())
            .unwrap_or(Danger::Unknown);
        // CWE-506 is "embedded malicious code".
        let kinds = record.database_specific["cwe_ids"].as_array();
        let is_malicious_code =
            kinds.is_some_and(|kinds| kinds.iter().any(|kind| kind == "CWE-506"));

        let affected = record.affected.into_iter().take(MAX_AFFECTED);
        let affected = affected.filter_map(|affected| {
            let package = affected.package?;
            let ranges = affected.ranges.into_iter();
            // The third type is about commits.
            let ranges =
                ranges.filter(|range| ["SEMVER", "ECOSYSTEM"].contains(&range.r#type.as_str()));
            let ranges = ranges.map(|range| {
                let events = range.events.into_iter().take(MAX_EVENTS);
                let events = events.filter_map(|event| {
                    let introduced = event.introduced.map(Event::Introduced);
                    introduced.or_else(|| event.fixed.map(Event::Fixed))
                });
                events.collect()
            });
            Some(Affected {
                ranges: ranges.collect(),
                ecosystem: package.ecosystem,
                name: package.name,
            })
        });
        Self {
            is_malware: record.id.starts_with("MAL-") || is_malicious_code,
            danger,
            is_withdrawn: record.withdrawn.is_some_and(|date| !date.is_null()),
            summary: record.summary.chars().take(SUMMARY_CHARS).collect(),
            aliases: record.aliases.into_iter().take(MAX_ALIASES).collect(),
            affected: affected.collect(),
            id: record.id,
        }
    }
}

impl Advisory {
    /// OSV leaves these out of its answers, but one can be withdrawn while the answer is cached.
    pub fn is_withdrawn(&self) -> bool {
        self.is_withdrawn
    }

    pub fn is_same_as(&self, other: &Self) -> bool {
        let names = |a: &Self, b: &Self| {
            a.aliases
                .iter()
                .any(|alias| *alias == b.id || b.aliases.contains(alias))
        };
        self.id == other.id || names(self, other) || names(other, self)
    }

    /// The end of the range that `version` is in: the smallest version in which this hole is closed.
    /// `None` when there is no such version, or when none is known.
    fn repaired_in(&self, package: &PackageId, version: &Version) -> Option<(Version, String)> {
        let parse = |text: &str| Version::parse(package.ecosystem, text);
        let own = self.affected.iter().filter(|affected| {
            affected.ecosystem == package.ecosystem.osv_name()
                && affected.name.eq_ignore_ascii_case(&package.name)
        });
        let mut ends = Vec::new();
        for events in own.flat_map(|affected| &affected.ranges) {
            let mut is_inside = false;
            for event in events {
                match event {
                    Event::Introduced(start) => {
                        is_inside = parse(start).is_some_and(|start| start <= *version);
                    }
                    Event::Fixed(end) => {
                        if let Some(parsed) = parse(end)
                            && is_inside
                            && parsed > *version
                        {
                            ends.push((parsed, end.clone()));
                        }
                        is_inside = false;
                    }
                }
            }
        }
        ends.into_iter().max()
    }
}

/// The smallest version that closes all these holes.
///
/// The versions of advisories are texts from outside, but only those that parse are used.
pub(super) fn repaired_version<'a>(
    advisories: impl Iterator<Item = &'a Advisory> + Clone,
    package: &PackageId,
) -> Option<String> {
    /// Each round leaves the range of one hole.
    const MAX_ROUNDS: usize = 20;
    let mut current = Version::parse(package.ecosystem, &package.version)?;
    let ends = advisories
        .clone()
        .map(|advisory| advisory.repaired_in(package, &current));
    let (mut best, mut name) = ends.collect::<Option<Vec<_>>>()?.into_iter().max()?;
    // The end of one range can lie inside another range of the same or another hole.
    for _ in 0..MAX_ROUNDS {
        current = best.clone();
        let ends = advisories
            .clone()
            .filter_map(|advisory| advisory.repaired_in(package, &current));
        match ends.max() {
            Some(next) => (best, name) = next,
            None => return Some(name),
        }
    }
    None
}

impl Ecosystem {
    /// As in the API of OSV, which cares about capital letters.
    pub(super) fn osv_name(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::PyPi => "PyPI",
            Self::Cargo => "crates.io",
            Self::Go => "Go",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn advisory(id: &str, aliases: &[&str], ranges: &Value) -> Advisory {
        let record = json!({
            "id": id,
            "aliases": aliases,
            "affected": [{"package": {"ecosystem": "npm", "name": "next"}, "ranges": ranges}],
        });
        serde_json::from_value::<Record>(record).unwrap().into()
    }

    fn range(events: &[(&str, &str)]) -> Value {
        let events: Vec<_> = events.iter().map(|(kind, at)| json!({*kind: at})).collect();
        json!({"type": "SEMVER", "events": events})
    }

    fn next(version: &str) -> PackageId {
        PackageId {
            ecosystem: Ecosystem::Npm,
            name: "next".into(),
            version: version.into(),
        }
    }

    #[test]
    fn the_repaired_version_stays_in_the_same_line_and_leaves_every_hole() {
        let two_lines = advisory(
            "GHSA-a",
            &[],
            &json!([
                range(&[("introduced", "15.0.0"), ("fixed", "15.2.2")]),
                range(&[("introduced", "13.0"), ("fixed", "14.2.30")]),
            ]),
        );
        let later = advisory(
            "GHSA-b",
            &[],
            &json!([range(&[("introduced", "15.2.0"), ("fixed", "15.2.4")])]),
        );
        let open = advisory("GHSA-c", &[], &json!([range(&[("introduced", "0")])]));
        let fix = |advisories: &[&Advisory], version| {
            repaired_version(advisories.iter().copied(), &next(version))
        };
        assert_eq!(fix(&[&two_lines], "15.0.0").as_deref(), Some("15.2.2"));
        assert_eq!(fix(&[&two_lines], "14.0.0").as_deref(), Some("14.2.30"));
        // 15.2.2 closes the first hole and has the second one.
        assert_eq!(
            fix(&[&two_lines, &later], "15.2.1").as_deref(),
            Some("15.2.4")
        );
        assert_eq!(fix(&[&two_lines, &open], "15.0.0"), None);
        assert_eq!(fix(&[&two_lines], "nonsense"), None);
    }

    #[test]
    fn aliases_name_the_same_hole() {
        let github = advisory("GHSA-a", &["CVE-1"], &json!([]));
        let python = advisory("PYSEC-1", &["CVE-1"], &json!([]));
        let rust = advisory("RUSTSEC-1", &["GHSA-a"], &json!([]));
        let other = advisory("GHSA-b", &["CVE-2"], &json!([]));
        assert!(github.is_same_as(&python) && github.is_same_as(&rust));
        assert!(!github.is_same_as(&other));
    }

    #[test]
    fn danger_comes_from_the_database_or_from_the_score() {
        let danger = |record: Value| {
            let record: Record = serde_json::from_value(record).unwrap();
            Advisory::from(record).danger
        };
        let score = json!([
            {"type": "CVSS_V4", "score": "CVSS:4.0/AV:N"},
            {"type": "CVSS_V3", "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"},
        ]);
        let word = json!({"severity": "LOW"});
        let both = json!({"id": "A", "severity": score, "database_specific": word});
        assert_eq!(danger(both), Danger::Low);
        assert_eq!(
            danger(json!({"id": "A", "severity": score})),
            Danger::Critical
        );
        assert_eq!(danger(json!({"id": "A"})), Danger::Unknown);
        let score = json!([
            {"type": "CVSS_V4", "score": "CVSS:4.0/AV:L/AC:L/AT:N/PR:N/UI:N/VC:N/VI:N/VA:H/SC:N/SI:N/SA:N"},
        ]);
        let only_version_4 = danger(json!({"id": "A", "severity": score}));
        assert_eq!(only_version_4, Danger::Moderate);
    }

    /// Those of version 4 are from the file `base-threat-scores` of FIRST, which publishes the
    /// standard. Those of version 3 are from its examples and the national database.
    #[test]
    fn official_vectors_have_their_official_scores() {
        for (vector, score, danger) in [
            (
                "CVSS:3.1/AV:N/AC:L/PR:H/UI:N/S:U/C:H/I:H/A:H",
                7.2,
                Danger::High,
            ),
            (
                "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H",
                9.8,
                Danger::Critical,
            ),
            (
                "CVSS:3.0/AV:N/AC:L/PR:N/UI:R/S:C/C:L/I:L/A:N",
                6.1,
                Danger::Moderate,
            ),
            (
                "CVSS:3.1/AV:L/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:H",
                6.2,
                Danger::Moderate,
            ),
            (
                "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:N",
                0.0,
                Danger::Low,
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:H/VI:H/VA:H/SC:H/SI:H/SA:H/E:X",
                10.0,
                Danger::Critical,
            ),
            (
                "CVSS:4.0/AV:N/AC:H/AT:N/PR:N/UI:N/VC:H/VI:H/VA:L/SC:H/SI:N/SA:N/E:A",
                9.4,
                Danger::Critical,
            ),
            (
                "CVSS:4.0/AV:L/AC:L/AT:N/PR:H/UI:N/VC:H/VI:H/VA:N/SC:N/SI:N/SA:H/E:A",
                9.1,
                Danger::Critical,
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:H/VI:H/VA:H/SC:H/SI:N/SA:N/E:U",
                8.9,
                Danger::High,
            ),
            (
                "CVSS:4.0/AV:A/AC:L/AT:N/PR:L/UI:N/VC:L/VI:N/VA:H/SC:H/SI:N/SA:N/E:A",
                8.3,
                Danger::High,
            ),
            (
                "CVSS:4.0/AV:P/AC:H/AT:P/PR:H/UI:A/VC:H/VI:H/VA:N/SC:L/SI:H/SA:H/E:A",
                7.1,
                Danger::High,
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:H/VI:L/VA:H/SC:L/SI:L/SA:L/E:U",
                6.9,
                Danger::Moderate,
            ),
            (
                "CVSS:4.0/AV:L/AC:L/AT:N/PR:N/UI:P/VC:L/VI:L/VA:L/SC:N/SI:H/SA:N/E:P",
                4.6,
                Danger::Moderate,
            ),
            (
                "CVSS:4.0/AV:P/AC:H/AT:P/PR:H/UI:A/VC:N/VI:N/VA:H/SC:N/SI:N/SA:N/E:A",
                4.1,
                Danger::Moderate,
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:L/VI:L/VA:L/SC:L/SI:L/SA:L/E:U",
                2.7,
                Danger::Low,
            ),
            (
                "CVSS:4.0/AV:L/AC:L/AT:P/PR:H/UI:P/VC:N/VI:N/VA:N/SC:H/SI:N/SA:N/E:U",
                0.2,
                Danger::Low,
            ),
            (
                "CVSS:4.0/AV:P/AC:H/AT:P/PR:H/UI:A/VC:N/VI:N/VA:N/SC:N/SI:N/SA:L/E:U",
                0.1,
                Danger::Low,
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:N/VI:N/VA:N/SC:N/SI:N/SA:N/E:X",
                0.0,
                Danger::Low,
            ),
        ] {
            assert_eq!(vector.parse::<Cvss>().unwrap().score(), score, "{vector}");
            assert_eq!(Danger::from_vector(vector), Some(danger), "{vector}");
        }
        for broken in [
            "",
            "CVSS:4.0/AV:N",
            "CVSS:3.1/AV:N",
            "CVSS:3.1/AV:X/AC:L",
            "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:H/VI:25/VA:L/SC:L/SI:L/SA:H",
            "AV:N/AC:L/Au:N/C:P/I:P/A:P",
        ] {
            assert_eq!(Danger::from_vector(broken), None, "{broken}");
        }
    }
}

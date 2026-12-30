use knightsaber_core::finding::{Category, Finding, Severity};
use serde::{Deserialize, Serialize};

/// Something that a scanner found. All texts are plain words that need no escaping: they never hold
/// a secret, and names from outside cannot form Markdown, links or mentions in them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanFinding {
    pub kind: FindingKind,
    pub path: String,
    /// Numbered as in the new version of the file. `None` when the newest commit no longer has it.
    pub line: Option<u32>,
    pub severity: Severity,
    /// The scanner cannot prove it, so it must not read like a fact.
    pub uncertain: bool,
    pub title: String,
    pub explanation: String,
    /// The public reports behind a finding about a package, the worst first.
    pub advisories: Vec<AdvisoryLink>,
    /// Tells this finding from others in the same file, and stays the same after later pushes.
    pub identity: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    LeakedSecret,
    VulnerablePackage,
    /// The package itself is malware.
    MaliciousPackage,
    /// Nobody has published the package, or not in this version.
    MissingPackage,
    /// Code that is known to be insecure.
    CodePattern,
    /// An insecure setting in a file that says how something is built or deployed.
    InsecureSetup,
    /// A check that was made to pass without solving the problem, or unfinished code.
    Shortcut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvisoryLink {
    pub id: String,
    pub url: String,
}

impl From<ScanFinding> for Finding {
    /// Line 0 stands for a finding without a line, which places it in the summary.
    ///
    /// `evidence` holds the identity and not the code, because the code can be a secret. It makes
    /// the fingerprint of the finding.
    fn from(found: ScanFinding) -> Self {
        let line = found.line.unwrap_or_default();
        Self {
            path: found.path,
            start_line: line,
            end_line: line,
            severity: found.severity,
            category: match found.kind {
                FindingKind::Shortcut => shortcut_category(&found.identity),
                _ => Category::Security,
            },
            title: found.title,
            explanation: found.explanation,
            example: String::new(),
            evidence: found.identity,
            replacement: None,
            rule: None,
        }
    }
}

fn shortcut_category(identity: &str) -> Category {
    match identity {
        "ci-all-rights" | "ci-foreign-code" | "hidden-characters" => Category::Security,
        "unfinished" | "code-left-out" | "test-run-detected" => Category::FunctionalCorrectness,
        _ => Category::Tests,
    }
}

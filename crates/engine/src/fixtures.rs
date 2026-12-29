//! What the unit tests of this crate build their cases from.

use knightsaber_core::finding::{Category, Finding, Severity};

use crate::related::SourceFile;

pub(crate) fn source(path: &str, content: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        content: content.into(),
    }
}

pub(crate) fn finding(path: &str, line: u32, evidence: &str) -> Finding {
    Finding {
        path: path.into(),
        start_line: line,
        end_line: line,
        severity: Severity::MustFix,
        category: Category::FunctionalCorrectness,
        title: String::new(),
        explanation: String::new(),
        example: String::new(),
        evidence: evidence.into(),
        replacement: None,
        rule: None,
    }
}

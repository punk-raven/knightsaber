//! Turns changed rules that the code disagrees with into findings.

use knightsaber_core::diff::LineKind;
use knightsaber_core::finding::{Category, Finding, Severity};
use knightsaber_llm::CallStep;

use super::before::{after, before};
use super::{Drop, Found, TOO_MANY};
use crate::crew::Crew;
use crate::knowledge::{
    BrokenRule, EarlierFile, Place, Repository, RuleFiles, blocking, is_document, is_rule_file,
};
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::Codebase;
use crate::review::ChangedFile;
use crate::vet::FindingCalls;

const SHOWN_PLACES: usize = 2;

/// Makes no call when no rule was added or changed.
pub(super) async fn check(crew: &Crew, files: &[&ChangedFile], codebase: &Codebase) -> Found {
    let mut found = Found::default();
    let changed = files.iter().copied().filter(|file| {
        let path = &file.diff.path;
        is_rule_file(path) || is_document(path)
    });
    let changed: Vec<&ChangedFile> = changed.collect();
    if changed.is_empty() {
        return found;
    }
    let all = codebase.all().cloned().collect::<Vec<_>>();
    let paths: Vec<String> = changed.iter().map(|file| file.diff.path.clone()).collect();
    let repository = blocking(move || {
        let rules = RuleFiles::find(&all);
        let is_named = |path: &String| {
            let mut files = rules.files.iter().map(|file| &file.path);
            let mut left_out = rules.left_out.iter().map(|file| &file.path);
            files.any(|own| own == path) || left_out.any(|own| own == path)
        };
        paths.iter().any(is_named).then(|| Repository::of(all))
    })
    .await;

    let mut earlier = Vec::new();
    for file in changed {
        let path = file.diff.path.as_str();
        let rules = repository.as_ref().map(Repository::rule_files);
        let is_read = rules.is_some_and(|rules| rules.files.iter().any(|own| own.path == path));
        if !is_read {
            let mut left_out = rules.iter().flat_map(|rules| &rules.left_out);
            let left_out = left_out.find(|own| own.path == path);
            // The other file with the same text is looked at instead of this one.
            let is_copy = left_out.is_some_and(|own| own.reason.contains("says the same"));
            let is_empty = after(file).is_some_and(|text| text.trim().is_empty());
            if (left_out.is_some() || is_rule_file(path)) && !is_copy && !is_empty {
                found.leave_out(path, "its rules could not be read");
            }
            continue;
        }
        let Some(text) = after(file).and_then(|now| before(&file.diff, &now)) else {
            found.leave_out(path, "its earlier text could not be worked out");
            continue;
        };
        let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
        let removed = lines.filter(|line| line.kind == LineKind::Removed);
        earlier.push(EarlierFile {
            path,
            old_path: &file.diff.old_path,
            text,
            removed: removed.map(|line| line.text.as_str()).collect(),
        });
    }
    let Some(repository) = repository.filter(|_| !earlier.is_empty()) else {
        return found;
    };
    let result = match repository.check_changes(crew, &earlier).await {
        Ok(result) => result,
        Err(error) => {
            let asked = [
                CallStep::ExtractRules,
                CallStep::SearchRules,
                CallStep::JudgeRules,
                CallStep::DoubtBreaks,
                CallStep::WeighRules,
            ];
            let paths = earlier.iter().map(|file| file.path);
            found.fail(paths, &error, crew, &asked);
            return found;
        }
    };
    found.usage += result.usage;
    found.gateways.extend(result.gateways);
    for path in &result.too_long {
        found.leave_out(path, TOO_MANY);
    }
    found.stop(result.unfinished.iter().map(String::as_str));
    for (rule, reason) in result.rejected {
        if let Some((finding, calls)) = finding(rule, files) {
            found.drop(finding, calls, Drop::Rejected(reason));
        }
    }
    let findings = result.broken.into_iter();
    found
        .findings
        .extend(findings.filter_map(|rule| finding(rule, files)));
    found
}

fn finding(rule: BrokenRule, files: &[&ChangedFile]) -> Option<(Finding, FindingCalls)> {
    let BrokenRule {
        claim,
        evidence,
        repeats,
        example,
        is_harmful,
        found_by,
        weighed_by,
    } = rule;
    let file = files.iter().find(|file| file.diff.path == claim.path)?;
    let (start_line, end_line) = changed_lines(file, claim.lines);
    let text = after(file)?;
    let written: Vec<String> = show_lines(text.lines(), Syntax::of(&claim.path));
    let (first, last) = (claim.lines.0 as usize, claim.lines.1 as usize);
    let places = evidence.against.iter().take(SHOWN_PLACES);
    let places = places.map(|Place { path, line }| format!("{}:{line}", show_line(path)));
    let places = places.collect::<Vec<_>>().join(" and ");
    let mut explanation = format!(
        "The rule says: {} The code disagrees: {} See {places}.",
        sentence(&claim.text),
        evidence.describe(),
    );
    if !repeats.is_empty() {
        let same = repeats.iter();
        let same = same.map(|own| format!("{}:{}", show_line(&own.path), own.lines.0));
        let same = same.collect::<Vec<_>>().join(", ");
        explanation.push_str(&format!(" The same rule is also in {same}."));
    }
    let tally = evidence.tally;
    let severity = if is_harmful {
        Severity::MustFix
    } else if tally.against > tally.follow {
        Severity::ShouldFix
    } else {
        Severity::Suggestion
    };
    let title = if tally.follow == 0 {
        "The code does not do what this rule says"
    } else {
        "Some code does not do what this rule says"
    };
    let finding = Finding {
        path: claim.path,
        start_line,
        end_line,
        severity,
        category: Category::Documentation,
        title: title.to_owned(),
        explanation,
        example,
        evidence: written.get(first - 1..last)?.join("\n"),
        replacement: None,
        rule: None,
    };
    let calls = FindingCalls {
        found_by,
        verified_by: weighed_by,
        ..FindingCalls::default()
    };
    Some((finding, calls))
}

/// The lines of the rule that the change wrote, or else the nearest one above that gave the rule
/// another meaning, such as its heading.
fn changed_lines(file: &ChangedFile, (first, last): (u32, u32)) -> (u32, u32) {
    let lines = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let added = lines.filter(|line| line.kind == LineKind::Added);
    let added: Vec<u32> = added.filter_map(|line| line.new_line).collect();
    let own = || {
        added
            .iter()
            .copied()
            .filter(|line| (first..=last).contains(line))
    };
    match (own().min(), own().max()) {
        (Some(first), Some(last)) => (first, last),
        _ => {
            let above = added.iter().copied().filter(|line| *line < first).max();
            above.map_or((first, last), |line| (line, line))
        }
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

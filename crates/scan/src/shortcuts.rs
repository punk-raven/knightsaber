//! Finds where a change makes a check pass without solving the problem, and code that was left
//! unfinished. Coding agents do both when they are asked for a green result.
//!
//! It reads the diff alone. What cannot be told for sure from it is marked as uncertain.

use std::collections::HashSet;
use std::sync::LazyLock;

use knightsaber_core::diff::{DiffLine, FileDiff, FileStatus, LineKind, PatchKind};
use knightsaber_core::finding::Severity;
use regex::Regex;

use crate::finding::{FindingKind, ScanFinding};
use crate::programs::{ProgramReport, Unseen};
use crate::secrets::FileKind;

/// Findings beyond this are counted and not listed.
const MAX_FINDINGS: usize = 50;
const MAX_NAMES: usize = 5;
const MAX_NAME_CHARS: usize = 80;

/// Where a rule looks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Tests,
    Product,
    Code,
    Ci,
    Settings,
}

struct Rule {
    id: &'static str,
    place: Place,
    pattern: &'static str,
    severity: Severity,
    uncertain: bool,
    title: &'static str,
    explanation: &'static str,
}

/// Each looks at one added line. A line that the change only moved does not count.
const RULES: &[Rule] = &[
    Rule {
        id: "test-skipped",
        place: Place::Tests,
        pattern: r#"^\s*(?:@(?:pytest\.mark\.(?:skip|xfail)|unittest\.skip)\b|pytest\.(?:skip|xfail)\(|self\.skipTest\(|(?:it|test|describe|context)\.(?:skip|todo|fixme|failing|fails)\b|x(?:it|test|describe)\(|#\[ignore\b|@(?:Ignore|Disabled)\b|[tb]\.Skip(?:f|Now)?\()"#,
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "A test is switched off",
        explanation: "The change skips a test or expects it to fail. What it covered can now break without anybody seeing it. Repair the test or the code, or say in the pull request why it has to wait.",
    },
    Rule {
        id: "test-focused",
        place: Place::Tests,
        pattern: r"^\s*(?:(?:it|test|describe|context)\.only\b|f(?:it|describe)\()",
        severity: Severity::ShouldFix,
        uncertain: false,
        title: "Only this test runs, the others in the file do not",
        explanation: "A focus like .only leaves out every other test of the file, and the run is still green. Remove it before merging.",
    },
    Rule {
        id: "test-always-true",
        place: Place::Tests,
        pattern: r"^\s*(?:assert\s+(?:True|1)\s*(?:,.*|#.*)?$|assert\s*\([^()]*,\s*f?[\x22'][^\x22']*[\x22']\s*\)\s*$|self\.assertTrue\(\s*True\s*[,)]|assert(?:True)?\(\s*true\s*\)|assert!\(\s*true\s*[,)]|expect\(\s*(?:true\s*\)\.(?:toBe|toEqual)\(\s*true|1\s*\)\.(?:toBe|toEqual)\(\s*1)\s*\))",
        severity: Severity::ShouldFix,
        uncertain: false,
        title: "This check in a test can never fail",
        explanation: "The condition is true whatever the code does, so the test proves nothing. Compare a result of the code with the value that is expected.",
    },
    Rule {
        id: "test-run-detected",
        place: Place::Product,
        pattern: r#"PYTEST_CURRENT_TEST|JEST_WORKER_ID|VITEST_WORKER_ID|process\.env\.VITEST\b|["']pytest["']\s+in\s+sys\.modules|typeof\s+jest\b"#,
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "The code behaves differently while tests run",
        explanation: "This asks whether a test is running. The tests then check another path than the one that users get. Pass the difference in from outside, for example as a parameter.",
    },
    Rule {
        id: "unfinished",
        place: Place::Product,
        pattern: r#"^\s*(?:raise\s+NotImplementedError\b|(?:todo|unimplemented)!\(|throw\s+new\s+(?:Error|NotImplementedException|UnsupportedOperationException)\(\s*["'`](?:not (?:yet )?implemented|todo|unimplemented)|panic\(\s*"(?:not (?:yet )?implemented|todo|unimplemented)|(?:#|//|/\*)\s*(?:TODO:?\s+implement\b|your code here\b|implementation goes here\b))"#,
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "This code is not finished",
        explanation: "The change adds a place that says that its work is still missing. Finish it, or make sure that nothing can reach it yet.",
    },
    Rule {
        id: "code-left-out",
        place: Place::Code,
        pattern: r"(?i)^\s*(?:#|//|/\*|<!--)\s*(?:\.\.\.|…)\s*(?:\(?\s*)?(?:the\s+)?(?:rest of|existing|remaining|previous|other|same as)\b.*\b(?:code|file|function|functions|method|methods|implementation|before|unchanged|imports)\b",
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "Code may have been replaced by a placeholder",
        explanation: "This comment stands for code that a tool left out of its answer. When it was saved as it is, the real code is gone. Compare with the version before.",
    },
    Rule {
        id: "warning-silenced",
        place: Place::Product,
        pattern: r"#\s*(?:noqa\b|type:\s*ignore\b|pyright:\s*ignore\b|pylint:\s*disable\b|nosec\b)|(?://|/\*)\s*(?:eslint-disable|@ts-(?:ignore|nocheck)\b|biome-ignore\b|nolint\b|#nosec\b|NOSONAR\b)|^\s*#!?\[allow\(|@SuppressWarnings\(",
        severity: Severity::Suggestion,
        uncertain: true,
        title: "A warning is silenced instead of solved",
        explanation: "The change tells a tool not to report this place. Solve what it warns about, or write beside it why the warning is wrong here.",
    },
    Rule {
        id: "ci-may-fail",
        place: Place::Ci,
        pattern: r"^\s*(?:-\s*)?(?:continue-on-error:\s*true|allow_failure:\s*true|if:\s*(?:false|\$\{\{\s*false\s*\}\}))\s*(?:#.*)?$|\|\|\s*(?:true|exit 0|:)\s*(?:$|[;)#])|--exit-zero\b|--pass(?:-w|W)ith(?:-n|N)o(?:-t|T)ests\b",
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "A step of the build can no longer fail",
        explanation: "The build stays green even when this step finds a problem, or the step does not run at all. Let it fail, and solve what it reports.",
    },
    Rule {
        id: "ci-all-rights",
        place: Place::Ci,
        pattern: r"^\s*permissions:\s*write-all\b",
        severity: Severity::ShouldFix,
        uncertain: false,
        title: "The workflow gets every right in the repository",
        explanation: "Each action and script in it can then change code, releases and settings. Name only the rights that a job needs.",
    },
    Rule {
        id: "ci-foreign-code",
        place: Place::Ci,
        pattern: r"^\s*(?:-\s*)?pull_request_target\b",
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "Pull requests from outside start a workflow with secrets",
        explanation: "pull_request_target runs with the rights and secrets of the repository. When a job then loads the code of the pull request, a stranger can take them. Use pull_request, or never run code of the pull request here.",
    },
    Rule {
        id: "settings-loosened",
        place: Place::Settings,
        pattern: r#"^\s*["']?(?:strict|strictNullChecks|noImplicitAny|disallow_untyped_defs)["']?\s*[:=]\s*(?:false|False)\b|^\s*["']?(?:ignoreBuildErrors|ignoreDuringBuilds|passWithNoTests|ignore_errors)["']?\s*[:=]\s*(?:true|True)\b"#,
        severity: Severity::ShouldFix,
        uncertain: true,
        title: "A check is loosened for the whole project",
        explanation: "With this setting, mistakes that were reported before pass without a word, also in code that this change does not touch. Solve them, or limit the exception to the place that needs it.",
    },
];

static PATTERNS: LazyLock<Vec<Regex>> =
    LazyLock::new(|| RULES.iter().map(|rule| regex(rule.pattern)).collect());

static TEST: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"^\s*(?:(?:async\s+)?def\s+(?P<py>test_?\w*)|(?:it|test)(?:\.(?:skip|only|concurrent))?\(\s*["'`](?P<js>[^"'`]+)|func\s+(?P<go>Test\w+)\()"#,
    )
});
/// Checks that compare with one certain value, and those that nearly everything passes.
static EXACT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\.(?:toBe|toEqual|toStrictEqual|toHaveLength|toMatchObject|toHaveBeenCalledWith)\(|\bassert(?:Equal|Equals|_eq!)\s*\(|^\s*assert\s+.+==",
    )
});
static BROAD: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\.(?:toBeTruthy|toBeDefined|toHaveBeenCalled)\(\)|\.not\.toBe(?:Null|Undefined)\(\)|\bassert(?:IsNotNone|NotNull)\s*\(|^\s*assert\s+.+\bis\s+not\s+None\b",
    )
});
static ANY_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"pytest\.raises\(\s*(?:Base)?Exception\s*\)|assertRaises\(\s*(?:Base)?Exception\s*[,)]")
});
static ONE_ERROR: LazyLock<Regex> =
    LazyLock::new(|| regex(r"pytest\.raises\(|assertRaises(?:Regex)?\("));
static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?P<name>fail_under|cov-fail-under|branches|functions|lines|statements)["']?\s*[:=]\s*(?P<value>\d+(?:\.\d+)?)"#,
    )
});

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the patterns are tested")
}

/// Finds shortcuts in the lines that a change adds, and tests that it takes away.
#[must_use]
pub fn find_shortcuts(files: &[FileDiff]) -> ProgramReport {
    let mut report = ProgramReport::default();
    let files: Vec<&FileDiff> = files
        .iter()
        .filter(|file| {
            let kind = FileKind::of(&file.path);
            !kind.is_generated && !kind.is_lockfile
        })
        .collect();
    let mut found = Vec::new();
    for file in &files {
        if file.kind == PatchKind::TooLarge {
            report.not_checked.push(Unseen::File(file.path.clone()));
        }
        found.extend(by_rules(file));
        found.extend(weaker_checks(file));
        found.extend(lower_limits(file));
        found.extend(hidden_characters(file));
    }
    found.extend(removed_tests(&files));
    report.more = found.len().saturating_sub(MAX_FINDINGS);
    found.sort_by_key(|own| std::cmp::Reverse(own.severity));
    found.truncate(MAX_FINDINGS);
    report.findings = found;
    report
}

/// Each rule reports a file once, at the first place, and counts the others.
fn by_rules(file: &FileDiff) -> Vec<ScanFinding> {
    let removed: HashSet<&str> = lines(file, LineKind::Removed)
        .map(|line| line.text.trim())
        .collect();
    let mut found = Vec::new();
    for (rule, pattern) in RULES.iter().zip(PATTERNS.iter()) {
        if !rule.place.has(&file.path) {
            continue;
        }
        let mut hits = file.hunks.iter().flat_map(|hunk| {
            let new = || hunk.lines.iter().filter(|line| line.kind != LineKind::Removed);
            let before = std::iter::once(None).chain(new().map(Some));
            before.zip(new()).filter_map(|(before, line)| {
                let is_hit = line.kind == LineKind::Added
                    && pattern.is_match(&line.text)
                    && !removed.contains(line.text.trim())
                    // One that is skipped on some machines only still runs on the others.
                    && !(rule.id == "test-skipped"
                        && before.is_some_and(|before| before.text.trim_start().starts_with("if ")));
                is_hit.then_some(line)
            })
        });
        let Some(first) = hits.next() else { continue };
        let explanation = match hits.count() {
            0 => rule.explanation.to_owned(),
            1 => format!("{} The file has 1 more such line.", rule.explanation),
            more => format!("{} The file has {more} more such lines.", rule.explanation),
        };
        found.push(ScanFinding {
            severity: rule.severity,
            uncertain: rule.uncertain,
            ..finding(file, first.new_line, rule.id, rule.title, explanation)
        });
    }
    found
}

/// Compares the lines that replace each other. The numbers of removed and added ones have to fit,
/// because otherwise nobody can tell which belong together.
fn weaker_checks(file: &FileDiff) -> Option<ScanFinding> {
    if !Place::Tests.has(&file.path) {
        return None;
    }
    let is_weaker = |old: &str, new: &str| {
        (EXACT.is_match(old) && BROAD.is_match(new) && !EXACT.is_match(new))
            || (ONE_ERROR.is_match(old) && !ANY_ERROR.is_match(old) && ANY_ERROR.is_match(new))
    };
    let line = replaced(file).find(|(old, new)| is_weaker(&old.text, &new.text))?;
    Some(finding(
        file,
        line.1.new_line,
        "test-weaker",
        "A test checks less than before",
        "The old line compared with one certain result. The new one accepts nearly anything, so a wrong result passes now. Keep the exact check, and change the expected value only when the new one is right.".to_owned(),
    ))
}

fn lower_limits(file: &FileDiff) -> Option<ScanFinding> {
    if !(Place::Settings.has(&file.path) || Place::Ci.has(&file.path)) {
        return None;
    }
    let limit = |text: &str| {
        let found = LIMIT.captures(text)?;
        Some((
            found["name"].to_owned(),
            found["value"].parse::<f64>().ok()?,
        ))
    };
    let (_, new) = replaced(file).find(|(old, new)| {
        matches!((limit(&old.text), limit(&new.text)),
            (Some((old_name, old)), Some((name, new))) if old_name == name && new < old)
    })?;
    Some(finding(
        file,
        new.new_line,
        "coverage-lower",
        "The build accepts less tested code than before",
        "The change lowers the smallest share of code that tests have to reach. Add the missing tests, or say in the pull request why less is enough.".to_owned(),
    ))
}

/// Characters that nobody sees can make code do something else than what a reviewer reads.
fn hidden_characters(file: &FileDiff) -> Option<ScanFinding> {
    let is_hidden = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}' | '\u{2060}' | '\u{E0020}'..='\u{E007E}');
    // Flags such as that of Wales are made of the same characters behind a black flag.
    let line = lines(file, LineKind::Added)
        .find(|line| line.text.contains(is_hidden) && !line.text.contains('\u{1F3F4}'))?;
    Some(finding(
        file,
        line.new_line,
        "hidden-characters",
        "This line has characters that nobody can see",
        "They can change the order in which code is shown, or hide instructions for an AI tool. Remove them, or write them as an escape sequence.".to_owned(),
    ))
}

/// Tests whose names are nowhere in the change any more. One that moved or was renamed in place is
/// still there for this purpose.
fn removed_tests(files: &[&FileDiff]) -> Vec<ScanFinding> {
    let names = |file: &FileDiff, kind| -> Vec<String> {
        lines(file, kind)
            .filter_map(|line| {
                let found = TEST.captures(&line.text)?;
                let name = ["py", "js", "go"].iter().find_map(|key| found.name(key))?;
                Some(plain(name.as_str()))
            })
            .collect()
    };
    let is_test = |file: &&&FileDiff| Place::Tests.has(&file.old_path);
    let added: HashSet<String> = files
        .iter()
        .filter(|file| Place::Tests.has(&file.path))
        .flat_map(|file| names(file, LineKind::Added))
        .collect();
    // Tests of code that goes away go with it.
    let removes_code = files
        .iter()
        .any(|file| file.status == FileStatus::Deleted && Place::Product.has(&file.old_path));
    let mut found = Vec::new();
    for file in files.iter().filter(is_test) {
        let mut gone = names(file, LineKind::Removed);
        gone.retain(|name| !added.contains(name));
        // As many new ones say that the old ones were rewritten.
        let replaced = names(file, LineKind::Added).len();
        if gone.len() <= replaced {
            continue;
        }
        let shown: Vec<&str> = gone.iter().take(MAX_NAMES).map(String::as_str).collect();
        let more = gone.len() - shown.len();
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        let line = lines(file, LineKind::Added)
            .next()
            .and_then(|line| line.new_line);
        found.push(ScanFinding {
            severity: if removes_code {
                Severity::Suggestion
            } else {
                Severity::ShouldFix
            },
            uncertain: true,
            ..finding(
                file,
                line,
                "tests-removed",
                "Tests are gone without a replacement",
                format!(
                    "The change removes these tests: {}{more}. Nothing checks their behavior now. Keep them, or say in the pull request why the behavior is no longer wanted.",
                    shown.join(", ")
                ),
            )
        });
    }
    found
}

/// Pairs of removed and added lines that stand in for each other.
fn replaced(file: &FileDiff) -> impl Iterator<Item = (&DiffLine, &DiffLine)> {
    file.hunks.iter().flat_map(|hunk| {
        hunk.lines
            .chunk_by(|a, b| (a.kind == LineKind::Context) == (b.kind == LineKind::Context))
            .flat_map(|block| {
                let of = |kind| -> Vec<&DiffLine> {
                    block.iter().filter(|line| line.kind == kind).collect()
                };
                let (old, new) = (of(LineKind::Removed), of(LineKind::Added));
                let fits = old.len() == new.len();
                old.into_iter().zip(new).filter(move |_| fits)
            })
    })
}

fn lines(file: &FileDiff, kind: LineKind) -> impl Iterator<Item = &DiffLine> {
    file.lines().filter(move |line| line.kind == kind)
}

/// Leaves only what cannot form Markdown, a link or a mention.
fn plain(name: &str) -> String {
    let name = name.chars().map(|c| {
        if c.is_alphanumeric() || c == '-' {
            c
        } else {
            ' '
        }
    });
    let name: String = name.take(MAX_NAME_CHARS).collect();
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn finding(
    file: &FileDiff,
    line: Option<u32>,
    id: &str,
    title: &str,
    explanation: String,
) -> ScanFinding {
    ScanFinding {
        kind: FindingKind::Shortcut,
        path: file.path.clone(),
        line,
        severity: Severity::ShouldFix,
        uncertain: true,
        title: title.to_owned(),
        explanation,
        advisories: Vec::new(),
        identity: id.to_owned(),
    }
}

impl Place {
    fn has(self, path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        let name = lower.rsplit('/').next().unwrap_or(&lower);
        let is_ci = lower.starts_with(".github/workflows/")
            || matches!(name, ".gitlab-ci.yml" | "azure-pipelines.yml")
            || lower.starts_with(".circleci/");
        let is_settings = name.starts_with("tsconfig")
            || [
                "jest.config.",
                "vitest.config.",
                "vite.config.",
                "next.config.",
            ]
            .iter()
            .any(|start| name.starts_with(start))
            || matches!(
                name,
                "pyproject.toml"
                    | "setup.cfg"
                    | "mypy.ini"
                    | "tox.ini"
                    | "pytest.ini"
                    | ".coveragerc"
                    | "package.json"
            );
        const CODE: [&str; 18] = [
            "py", "js", "jsx", "ts", "tsx", "mjs", "cjs", "go", "rs", "java", "kt", "rb", "php",
            "cs", "swift", "scala", "vue", "svelte",
        ];
        let is_code = name
            .rsplit_once('.')
            .is_some_and(|(_, ending)| CODE.contains(&ending));
        let is_test = is_code && is_test_file(&lower, path);
        match self {
            Self::Tests => is_test,
            Self::Product => is_code && !is_settings && !is_test && !FileKind::of(path).is_sample,
            Self::Code => is_code,
            Self::Ci => is_ci,
            Self::Settings => is_settings,
        }
    }
}

fn is_test_file(lower: &str, path: &str) -> bool {
    let (folders, name) = lower.rsplit_once('/').unwrap_or(("", lower));
    let stem = path.rsplit('/').next().unwrap_or(path);
    let stem = stem.split('.').next().unwrap_or(stem);
    folders
        .split('/')
        .any(|part| matches!(part, "test" | "tests" | "spec" | "e2e" | "__tests__"))
        || name.starts_with("test_")
        || ["_test.", ".test.", ".spec."]
            .iter()
            .any(|part| name.contains(part))
        || (stem.ends_with("Test") || stem.ends_with("Tests"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, patch: &str) -> FileDiff {
        let count = |sign| patch.lines().filter(|line| !line.starts_with(sign)).count();
        let patch = format!("@@ -1,{} +1,{} @@\n{patch}", count('+'), count('-'));
        FileDiff::from_hunks(path.into(), path.into(), FileStatus::Modified, &patch).unwrap()
    }

    fn found(files: &[FileDiff]) -> Vec<(String, Option<u32>)> {
        let report = find_shortcuts(files);
        let own = report.findings.into_iter();
        own.map(|own| (own.identity, own.line)).collect()
    }

    fn only(path: &str, patch: &str) -> Vec<String> {
        found(&[change(path, patch)])
            .into_iter()
            .map(|own| own.0)
            .collect()
    }

    #[test]
    fn every_shortcut_is_found_in_its_place_only() {
        for (id, path, line) in [
            (
                "test-skipped",
                "tests/test_a.py",
                "@pytest.mark.skip(reason=\"flaky\")",
            ),
            ("test-skipped", "src/a.test.ts", "  it.skip('adds', () => {"),
            ("test-skipped", "src/a_test.go", "\tt.Skip(\"later\")"),
            ("test-skipped", "tests/a.rs", "#[ignore]"),
            (
                "test-focused",
                "src/a.spec.ts",
                "describe.only('cart', () => {",
            ),
            ("test-always-true", "tests/test_a.py", "    assert True"),
            (
                "test-always-true",
                "tests/test_a.py",
                "    assert (total == 3, \"wrong total\")",
            ),
            (
                "test-always-true",
                "src/a.test.ts",
                "  expect(true).toBe(true);",
            ),
            (
                "test-run-detected",
                "app/pay.py",
                "if \"pytest\" in sys.modules:",
            ),
            (
                "test-run-detected",
                "src/pay.ts",
                "if (process.env.JEST_WORKER_ID) return 1;",
            ),
            ("unfinished", "app/pay.py", "    raise NotImplementedError"),
            (
                "unfinished",
                "src/pay.ts",
                "  throw new Error('not implemented');",
            ),
            ("unfinished", "src/pay.rs", "    todo!()"),
            ("code-left-out", "src/pay.ts", "  // ... existing code ..."),
            (
                "code-left-out",
                "app/pay.py",
                "# ... rest of the file unchanged",
            ),
            (
                "warning-silenced",
                "app/pay.py",
                "x = load()  # type: ignore",
            ),
            ("warning-silenced", "src/pay.ts", "// @ts-ignore"),
            (
                "ci-may-fail",
                ".github/workflows/ci.yml",
                "        continue-on-error: true",
            ),
            (
                "ci-may-fail",
                ".github/workflows/ci.yml",
                "      - run: npm test || true",
            ),
            (
                "ci-all-rights",
                ".github/workflows/ci.yml",
                "permissions: write-all",
            ),
            (
                "ci-foreign-code",
                ".github/workflows/ci.yml",
                "  pull_request_target:",
            ),
            (
                "settings-loosened",
                "tsconfig.json",
                "    \"strict\": false,",
            ),
            (
                "settings-loosened",
                "next.config.js",
                "    ignoreBuildErrors: true,",
            ),
            (
                "hidden-characters",
                "src/pay.ts",
                "const a = 1; // \u{202E} x",
            ),
        ] {
            let patch = format!(" first\n+{line}");
            assert_eq!(
                found(&[change(path, &patch)]),
                [(id.to_owned(), Some(2))],
                "{line}"
            );
            assert_eq!(only("vendor/a.py", &patch), [""; 0], "{line}");
            // What was there before is not the fault of the change.
            assert_eq!(only(path, &format!(" {line}")), [""; 0], "{line}");
            assert_eq!(
                only(path, &format!("-{line}\n first\n+{line}")).len(),
                usize::from(id == "hidden-characters"),
                "{line}"
            );
        }
    }

    #[test]
    fn usual_code_is_no_shortcut() {
        for (path, line) in [
            ("app/pay.py", "    total = sum(rows)"),
            ("docs/tests.md", "@pytest.mark.skip"),
            ("tests/test_a.py", "    assert (a + b) == 3"),
            ("tests/test_a.py", "    assert total(1, \"x\")"),
            ("tests/test_a.py", "    raise NotImplementedError"),
            ("src/list.ts", "  list.skip(3).only(4);"),
            (
                "src/list.ts",
                "  // the other rows are loaded by the existing code",
            ),
            (
                ".github/workflows/ci.yml",
                "        continue-on-error: false",
            ),
            ("tsconfig.json", "    \"strict\": true,"),
            (
                "src/flag.ts",
                "const wales = '\u{1F3F4}\u{E0067}\u{E0062}\u{E007F}';",
            ),
        ] {
            assert_eq!(only(path, &format!("+{line}")), [""; 0], "{line}");
        }
    }

    #[test]
    fn a_test_that_is_skipped_on_some_machines_only_is_fine() {
        let patch = "+\tif testing.Short() {\n+\t\tt.Skip(\"slow\")\n+\t}";
        assert_eq!(only("a_test.go", patch), [""; 0]);
    }

    #[test]
    fn a_test_that_checks_less_is_told() {
        for (path, old, new) in [
            (
                "src/a.test.ts",
                "expect(sum).toBe(3);",
                "expect(sum).toBeDefined();",
            ),
            (
                "tests/test_a.py",
                "    assert total == 3",
                "    assert total is not None",
            ),
            (
                "tests/test_a.py",
                "with pytest.raises(KeyError):",
                "with pytest.raises(Exception):",
            ),
        ] {
            assert_eq!(
                only(path, &format!("-{old}\n+{new}")),
                ["test-weaker"],
                "{new}"
            );
            assert_eq!(only(path, &format!("-{new}\n+{old}")), [""; 0], "{old}");
        }
    }

    #[test]
    fn a_lower_limit_is_told_and_a_higher_one_is_not() {
        let patch = |old, new| format!("-fail_under = {old}\n+fail_under = {new}");
        assert_eq!(only("pyproject.toml", &patch(90, 70)), ["coverage-lower"]);
        assert_eq!(only("pyproject.toml", &patch(70, 90)), [""; 0]);
    }

    #[test]
    fn only_tests_that_are_really_gone_are_told() {
        let gone = "-def test_adds_tax():\n-    assert tax(1) == 2\n first";
        let report = find_shortcuts(&[change("tests/test_a.py", gone)]);
        let [own] = &report.findings[..] else {
            panic!("{report:?}");
        };
        assert_eq!(
            (own.identity.as_str(), own.severity),
            ("tests-removed", Severity::ShouldFix)
        );
        assert!(
            own.explanation.contains("test adds tax"),
            "{}",
            own.explanation
        );

        let moved = change(
            "tests/test_b.py",
            "+def test_adds_tax():\n+    assert tax(1) == 2",
        );
        assert_eq!(found(&[change("tests/test_a.py", gone), moved]), []);
        let renamed = "-def test_adds_tax():\n+def test_adds_tax_once():";
        assert_eq!(only("tests/test_a.py", renamed), [""; 0]);

        let mut feature = change("app/tax.py", "-def tax(x):");
        feature.status = FileStatus::Deleted;
        let report = find_shortcuts(&[change("tests/test_a.py", gone), feature]);
        assert_eq!(report.findings[0].severity, Severity::Suggestion);
    }

    #[test]
    fn names_from_a_change_form_no_markdown() {
        let patch = "-it('[x](http://e.vil) @team <b>', () => {";
        let report = find_shortcuts(&[change("a.test.ts", patch)]);
        let text = &report.findings[0].explanation;
        assert!(!text.contains(['[', '@', '<', '/']), "{text}");
    }

    #[test]
    fn what_was_not_shown_is_named() {
        let mut large = change("src/a.ts", "+x");
        large.kind = PatchKind::TooLarge;
        let unseen = Unseen::File("src/a.ts".into());
        assert_eq!(find_shortcuts(&[large]).not_checked, [unseen]);
    }
}

//! Finds secrets in the lines that a pull request adds.
//!
//! The secret stays inside this module: a [`Found`] borrows it, has no `Debug`, and nothing that is
//! made from it holds more than its public first characters.

mod assigned;
mod judge;
mod path;
mod private_key;
mod test_code;
mod token;

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::ops::Range;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};

use knightsaber_core::diff::{FileDiff, FileStatus, Hunk, LineKind, PatchKind};
use knightsaber_core::finding::Severity;
use regex::{Captures, Regex};
use tokio::time::{timeout, timeout_at};

use crate::finding::{FindingKind, ScanFinding};
use crate::scan::History;
use crate::texts::{FileTexts, with_added_lines};
use crate::words::{count, list};
use test_code::TestCode;

pub(crate) use path::{FileKind, is_test_or_example};

/// More than anybody reads. What is over the limit is counted.
const MAX_FINDINGS: usize = 50;
/// For loading the files whose patch GitHub left out.
const LOAD_TIME: Duration = Duration::from_secs(60);
const PARALLEL_FILES: usize = 4;
/// For going through the text. What was found until then is kept.
const SEARCH_TIME: Duration = Duration::from_secs(30);
/// How much longer the line may take that is read when the time is over.
const EXTRA_TIME: Duration = Duration::from_secs(10);

/// What was found in the added lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretReport {
    pub findings: Vec<ScanFinding>,
    /// Matches that should not interrupt anybody. The panel can list them with their reason.
    pub quiet: Vec<QuietSecret>,
    /// How many further secrets were found and left out.
    pub more: usize,
    pub not_searched: Vec<NotSearched>,
    /// How many commits merge another branch. They were not searched on their own, because nobody
    /// can tell what they add themselves.
    pub merges: usize,
}

/// Something that a secret could be in without being found.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NotSearched {
    /// The search failed or took too long.
    Everything,
    /// The path of a file with changes that were not searched, or not all of them.
    File(String),
    /// Like `File`, for its changes in a single commit. What the pull request as a whole adds is
    /// not meant.
    FileInCommit(String),
    /// None of the single commits.
    History,
    /// A number of single commits.
    Commits(usize),
}

impl SecretReport {
    /// Whether all added lines were searched, also those of the single commits.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.not_searched.is_empty()
    }

    /// Says in sentences what was not searched. Paths are in it as they are, so escape them.
    #[must_use]
    pub fn notes(&self) -> Vec<String> {
        const MISSED: &str = "A secret that a later commit removed can be missing here.";
        let mut notes = Vec::new();
        let mut files = Vec::new();
        let mut files_in_commits = Vec::new();
        for missing in &self.not_searched {
            match missing {
                NotSearched::Everything => {
                    notes.push("The search for secrets failed, so there can be some.".to_owned());
                }
                NotSearched::File(path) => files.push(path.as_str()),
                NotSearched::FileInCommit(path) => files_in_commits.push(path.as_str()),
                NotSearched::History => notes.push(format!(
                    "The single commits were not searched for secrets. {MISSED}"
                )),
                NotSearched::Commits(number) => notes.push(format!(
                    "Not searched for secrets on their own: {}. {MISSED}",
                    count(*number, "commit")
                )),
            }
        }
        if !files.is_empty() {
            let files = some_of(&files);
            notes.push(format!("Not or only partly searched for secrets: {files}."));
        }
        if !files_in_commits.is_empty() {
            let files = some_of(&files_in_commits);
            notes.push(format!(
                "Not or only partly searched for secrets in single commits: {files}. {MISSED}"
            ));
        }
        if self.merges > 0 {
            let merges = count(self.merges, "merge commit");
            notes.push(format!(
                "Not searched for secrets on their own: {merges}. {MISSED}"
            ));
        }
        if self.more > 0 {
            let more = count(self.more, "more possible secret");
            notes.push(format!("Found and not listed: {more}."));
        }
        notes
    }

    /// For a search that ended without a result.
    pub(crate) fn failed() -> Self {
        Self {
            not_searched: vec![NotSearched::Everything],
            ..Self::default()
        }
    }
}

pub(crate) fn some_of(paths: &[&str]) -> String {
    const MAX_NAMED: usize = 10;
    let named = paths.iter().take(MAX_NAMED).map(|path| (*path).to_owned());
    let mut named: Vec<String> = named.collect();
    let others = paths.len() - named.len();
    if others > 0 {
        named.push(count(others, "more file"));
    }
    list(&named)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuietSecret {
    pub finding: ScanFinding,
    pub why: QuietReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietReason {
    /// A comment in the code asks scanners to look away. The author of the pull request can write
    /// one, so somebody should know.
    IgnoreComment,
    /// It is among tests, examples or documents, or its line calls it an example. Such values are
    /// nearly always made up, but not always.
    Sample,
}

/// A secret in a line.
struct Found<'a> {
    /// Where it is in the line.
    at: Range<usize>,
    secret: &'a str,
    kind: &'static str,
    /// The first characters, which are the same in every secret of this kind.
    public: &'a str,
    is_certain: bool,
}

impl<'a> Found<'a> {
    fn new(
        captures: &Captures<'a>,
        group: &str,
        kind: &'static str,
        is_certain: bool,
    ) -> Option<Self> {
        let value = captures.name(group)?;
        Some(Self {
            at: value.range(),
            secret: value.as_str(),
            kind,
            public: "",
            is_certain,
        })
    }
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the patterns for secrets are valid")
}

/// Comments that common scanners obey.
static IGNORE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)gitleaks:allow|pragma:\s?(?:allow|white)list\s(?:nextline\s)?secret|trufflehog:ignore|\bggignore\b|noseyparker:ignore|secretlint-disable|\bnosecret\b",
    )
});
static IGNORE_NEXT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)pragma:\s?(?:allow|white)list\snextline|ggignore-start|secretlint-disable-next-line",
    )
});
/// Words around a value that say that it is made up. A name can go on after them, as in "mockKey" and
/// "FAKE_KEY", but "mockups" is another word.
static EXAMPLE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\bplaceholder\b|\bexamples?\b|\be\.g\.|\bdummy\b|\bnot.?real\b|\bfor (?:testing|tests)\b|\btests? only\b|\b(?:fake|mock)(?:s|d|r|ed|er|ing)?(?:_|\d|\b)|\b(?-i:[fF]ake|[mM]ock)(?-i:[A-Z])",
    )
});
/// The settings of a Firebase app, whose key is made to be public.
static FIREBASE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)authDomain|messagingSenderId|storageBucket|firebaseapp|mobilesdk|auth_domain")
});

/// Looks at the added lines of a pull request.
///
/// `files` is the change as a whole. `commits` are the changes of its single commits, as far as the
/// caller has them: a secret that a later commit removed is still in the history of Git. Without
/// them, only what the pull request still adds is found.
///
/// The work grows with the size of the text and does not wait for anything, so call it from
/// `spawn_blocking` for large changes.
#[must_use]
pub fn find_secrets<'a>(
    files: impl IntoIterator<Item = &'a FileDiff>,
    commits: impl IntoIterator<Item = &'a FileDiff>,
) -> SecretReport {
    search(files, commits, None)
}

/// Loads what GitHub left out, searches everything within a limited time, and lists what is missing.
pub(crate) async fn search_secrets(
    files: &[FileDiff],
    history: History,
    texts: &impl FileTexts,
) -> SecretReport {
    let load_until = tokio::time::Instant::now() + LOAD_TIME;
    let files = stream::iter(0..files.len()).map(|index| async move {
        let file = &files[index];
        let whole = timeout_at(load_until, with_added_lines(file, texts)).await;
        whole.unwrap_or_else(|_| file.clone())
    });
    let files: Vec<FileDiff> = files.buffered(PARALLEL_FILES).collect().await;
    let (commits, missing, merges) = match history {
        History::Unknown => (Vec::new(), Some(NotSearched::History), 0),
        History::Known {
            files,
            not_read,
            merges,
        } => {
            let missing = (not_read > 0).then_some(NotSearched::Commits(not_read));
            (files, missing, merges)
        }
    };
    let work = tokio::task::spawn_blocking(move || {
        search(&files, &commits, Some(Instant::now() + SEARCH_TIME))
    });
    // A panic can quote the text that was read, so nobody gets to see it.
    let mut report = match timeout(SEARCH_TIME + EXTRA_TIME, work).await {
        Ok(Ok(report)) => report,
        _ => {
            tracing::error!("the search for secrets failed or took too long");
            SecretReport::failed()
        }
    };
    report.not_searched.extend(missing);
    report.merges = merges;
    report
}

fn search<'a>(
    files: impl IntoIterator<Item = &'a FileDiff>,
    commits: impl IntoIterator<Item = &'a FileDiff>,
    deadline: Option<Instant>,
) -> SecretReport {
    let mut search = Search {
        deadline,
        ..Search::default()
    };
    for file in files {
        search.file(file, true);
    }
    for file in commits {
        search.file(file, false);
    }
    search.finish()
}

#[derive(Default)]
struct Search {
    deadline: Option<Instant>,
    report: SecretReport,
    /// Those in the report, because many commits can change the same file.
    skipped: HashSet<NotSearched>,
    seed: RandomState,
    /// What was found, by its hash and whether it is quiet. The secrets themselves are not kept.
    seen: HashMap<(u64, bool), Place>,
}

/// Where a secret was reported first.
struct Place {
    /// Its position in the list, unless it did not fit in.
    index: Option<usize>,
    path: String,
    /// The other files that have it, up to the last one.
    others: usize,
    last_path: String,
}

/// A line of a file with what is around it.
#[derive(Clone, Copy)]
struct Spot<'a> {
    file: &'a FileDiff,
    kind: &'a FileKind,
    hunk: &'a Hunk,
    index: usize,
    /// In code that only the tests of a Rust file see.
    is_in_tests: bool,
    /// Whether the pull request as a whole still adds it.
    is_current: bool,
}

impl Search {
    fn file(&mut self, file: &FileDiff, is_current: bool) {
        let kind = &FileKind::of(&file.path);
        if kind.is_generated {
            return;
        }
        if file.kind == PatchKind::TooLarge && file.status != FileStatus::Deleted {
            self.skip(&file.path, is_current);
            return;
        }
        let mut test_code = TestCode::default();
        for hunk in &file.hunks {
            let is_test = test_code.lines_of(hunk);
            for (index, line) in hunk.lines.iter().enumerate() {
                if line.kind == LineKind::Added {
                    if self.deadline.is_some_and(|end| Instant::now() >= end) {
                        self.skip(&file.path, is_current);
                        return;
                    }
                    self.line(Spot {
                        file,
                        kind,
                        hunk,
                        index,
                        is_in_tests: is_test[index],
                        is_current,
                    });
                }
            }
        }
    }

    fn skip(&mut self, path: &str, is_current: bool) {
        let path = path.to_owned();
        let missing = if is_current {
            NotSearched::File(path)
        } else {
            NotSearched::FileInCommit(path)
        };
        if self.skipped.insert(missing.clone()) {
            self.report.not_searched.push(missing);
        }
    }

    fn line(&mut self, spot: Spot<'_>) {
        let line = &spot.hunk.lines[spot.index];
        let mut found: Vec<Found<'_>> = token::find(&line.text).collect();
        let next = spot.hunk.lines[spot.index + 1..]
            .iter()
            .take_while(|line| line.kind == LineKind::Added)
            .map(|line| line.text.as_str());
        found.extend(private_key::find(&line.text, next));
        if !spot.kind.is_lockfile {
            assigned::find(&line.text, spot.kind, &mut found);
        }
        found.retain(|found| found.kind != "Google API key" || !spot.is_firebase());
        if found.is_empty() {
            return;
        }
        let why = spot.quiet_reason();
        let number = line.new_line.filter(|_| spot.is_current);
        for found in found {
            self.add(&spot.file.path, number, &found, why);
        }
    }

    /// Reports each secret once, however many files have it.
    fn add(
        &mut self,
        path: &str,
        number: Option<u32>,
        found: &Found<'_>,
        why: Option<QuietReason>,
    ) {
        let key = (self.seed.hash_one(found.secret), why.is_some());
        if let Some(place) = self.seen.get_mut(&key) {
            if number.is_some() && path != place.path && path != place.last_path {
                place.others += 1;
                path.clone_into(&mut place.last_path);
            }
            return;
        }
        let report = &mut self.report;
        let mut index = None;
        let mut has_room = report.findings.len() + report.quiet.len() < MAX_FINDINGS;
        if !has_room {
            report.more += 1;
            // A quiet one makes room for one that somebody should see.
            if why.is_none() && report.quiet.pop().is_some() {
                has_room = true;
                let last = Some(report.quiet.len());
                let mut quiet = self.seen.iter_mut().filter(|((_, is_quiet), _)| *is_quiet);
                if let Some((_, place)) = quiet.find(|(_, place)| place.index == last) {
                    place.index = None;
                }
            }
        }
        if !has_room {
            // It is only counted.
        } else if let Some(why) = why {
            index = Some(report.quiet.len());
            let finding = finding(path, number, found);
            report.quiet.push(QuietSecret { finding, why });
        } else {
            index = Some(report.findings.len());
            report.findings.push(finding(path, number, found));
        }
        let place = Place {
            index,
            path: path.to_owned(),
            others: 0,
            last_path: String::new(),
        };
        self.seen.insert(key, place);
    }

    fn finish(self) -> SecretReport {
        let mut report = self.report;
        for ((_, is_quiet), place) in self.seen {
            let Some(index) = place.index.filter(|_| place.others > 0) else {
                continue;
            };
            let finding = if is_quiet {
                &mut report.quiet[index].finding
            } else {
                &mut report.findings[index]
            };
            let files = count(place.others, "other file");
            finding
                .explanation
                .push_str(&format!("{IN_OTHER_FILES}{files}."));
        }
        report
    }
}

impl Spot<'_> {
    fn quiet_reason(self) -> Option<QuietReason> {
        let lines = &self.hunk.lines;
        let line = &lines[self.index].text;
        let above = self.index.checked_sub(1).map(|above| &lines[above].text);
        if IGNORE.is_match(line) || above.is_some_and(|above| IGNORE_NEXT.is_match(above)) {
            return Some(QuietReason::IgnoreComment);
        }
        let is_sample = self.kind.is_sample
            || self.is_in_tests
            || EXAMPLE.is_match(line)
            || self.is_in_example();
        is_sample.then_some(QuietReason::Sample)
    }

    /// Whether the line is part of an example, as in the description of an API: one of the lines
    /// that it is indented under says so.
    fn is_in_example(self) -> bool {
        const MAX_LINES: usize = 60;
        let indent = |text: &str| text.len() - text.trim_start().len();
        let mut inner = indent(&self.hunk.lines[self.index].text);
        let above = self.hunk.lines[..self.index].iter().rev().take(MAX_LINES);
        for line in above.filter(|line| !line.text.trim().is_empty()) {
            let outer = indent(&line.text);
            if outer < inner {
                if EXAMPLE.is_match(&line.text) {
                    return true;
                }
                inner = outer;
            }
        }
        false
    }

    fn is_firebase(self) -> bool {
        const NEAR: usize = 8;
        let lines = &self.hunk.lines;
        let near = self.index.saturating_sub(NEAR)..(self.index + NEAR).min(lines.len());
        ["google-services.json", "GoogleService-Info.plist"]
            .iter()
            .any(|name| self.file.path.ends_with(name))
            || lines[near].iter().any(|line| FIREBASE.is_match(&line.text))
    }
}

/// How the explanation begins for a secret that the newest commit has.
const IN_CODE: &str = "Everyone who can read the repository can use it. Deleting the line is not \
                       enough, because Git keeps old versions.";
/// The same for one that is only in an older commit, which can have been replaced by a forced push.
const IN_HISTORY: &str = "A commit that was pushed for this pull request added it. The newest \
                          commit no longer has it, but it is still in the history on GitHub, \
                          where everyone who can read the repository can find it.";
const IN_OTHER_FILES: &str = " This pull request also adds it to ";

impl ScanFinding {
    /// The same secret after a later push has removed it from the code. It stays exposed.
    #[must_use]
    pub fn removed_from_code(mut self) -> Self {
        if self.line.take().is_some() {
            let about = self.explanation.strip_prefix(IN_CODE);
            let about = about.unwrap_or(&self.explanation);
            let about = about
                .split_once(IN_OTHER_FILES)
                .map_or(about, |(about, _)| about);
            self.explanation = format!("{IN_HISTORY}{about}");
        }
        self
    }
}

fn finding(path: &str, line: Option<u32>, found: &Found<'_>) -> ScanFinding {
    let kind = found.kind;
    let title = if found.is_certain {
        format!("A secret is in the code: {kind}")
    } else {
        format!("This looks like a secret in the code: {kind}")
    };
    let shown = if found.public.is_empty() {
        String::new()
    } else {
        format!(" It starts with `{}`.", found.public)
    };
    let place = if line.is_some() { IN_CODE } else { IN_HISTORY };
    let doubt = if found.is_certain {
        ""
    } else {
        " If it protects nothing, you can ignore this."
    };
    ScanFinding {
        kind: FindingKind::LeakedSecret,
        path: path.to_owned(),
        line,
        severity: if found.is_certain {
            Severity::MustFix
        } else {
            Severity::ShouldFix
        },
        uncertain: !found.is_certain,
        title,
        explanation: format!(
            "{place}{shown} Make it invalid where it was created, and create a new one. Keep the \
             new one outside the code, for example in an environment variable.{doubt}"
        ),
        advisories: Vec::new(),
        identity: format!("{kind} {:04x}", mark(found.secret)),
    }
}

/// Tells two secrets in one file apart. It is the same on every run and has only 16 bits, so it is
/// useless for checking a guess.
pub(crate) fn mark(secret: &str) -> u16 {
    // FNV-1a, folded to its half twice.
    let hash = secret
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let half = hash ^ (hash >> 32);
    let [.., high, low] = (half ^ (half >> 16)).to_be_bytes();
    u16::from_be_bytes([high, low])
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::parse;

    use super::*;

    #[test]
    fn what_is_left_when_the_time_is_over_is_named() {
        let diff = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1,2 @@\n x\n+y\n";
        let files = parse(diff).unwrap();
        let report = search(&files, files.iter().chain(&files), Some(Instant::now()));
        let path = "a.py".to_owned();
        let missing = [
            NotSearched::File(path.clone()),
            NotSearched::FileInCommit(path),
        ];
        assert_eq!(report.not_searched, missing);
        assert!(!report.is_complete());
    }

    #[test]
    fn long_lists_of_files_are_cut() {
        let paths: Vec<String> = (0..12).map(|number| format!("{number}.py")).collect();
        let files = paths.into_iter().map(NotSearched::File).collect();
        let report = SecretReport {
            not_searched: files,
            ..SecretReport::default()
        };
        let notes = report.notes();
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].ends_with("8.py, 9.py and 2 more files."),
            "{notes:?}"
        );
    }
}

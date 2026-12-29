//! Lets the verifier look at more of the repository before it decides what was unclear.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use knightsaber_core::finding::Finding;
use knightsaber_llm::{CallId, Purpose};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::crew::Crew;
use crate::custom::CustomPrompt;
use crate::knowledge::RuleBook;
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::{Codebase, SourceFile};
use crate::review::BatchReview;
use crate::verify::{Shown, Verdict, Verdicts, verify};

/// Most lookups for the findings of one call.
pub(crate) const MAX_LOOKUPS: usize = 5;
/// How often the verifier is asked again.
pub const MAX_ROUNDS: usize = 2;
/// For everything that is looked up for one call.
const MAX_CHARS: usize = 8_000;
/// Leaves room for the other lookups.
const MAX_LOOKUP_CHARS: usize = 3_000;
const MAX_LINE_CHARS: usize = 300;
const MAX_READ_LINES: usize = 80;
/// Lines shown before and after a line that was searched for.
const MARGIN: usize = 4;
const MAX_PLACES: usize = 6;
const MAX_PLACES_IN_FILE: usize = 2;
/// Anything shorter is almost everywhere.
const MIN_TEXT_CHARS: usize = 3;

/// Something the verifier wants to see.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    /// The number of the finding that it is about.
    pub finding: usize,
    /// The file to read, or the file or folder to search in. Null to search everywhere.
    pub path: Option<String>,
    /// The first line to read.
    pub line: Option<usize>,
    /// What to search for, or null to read the file.
    pub text: Option<String>,
}

/// What was looked up so far.
#[derive(Debug, Default)]
pub struct LookedUp {
    /// Says what was asked and what was found.
    pub text: String,
    /// Only what stands in the repository. The verifier may prove something with this, but not with
    /// its own question.
    pub code: String,
}

impl LookedUp {
    /// Adds the lookups of one round in their order, because each leaves less room for the next.
    /// This does not hold up other work.
    async fn add_all(mut self, codebase: &Codebase, lookups: Vec<Lookup>) -> Self {
        let look = move |own: &Codebase| {
            for lookup in lookups.iter().take_while(|_| own.is_wanted()) {
                self.add(own, lookup);
            }
            self
        };
        codebase.aside(look).await
    }

    fn add(&mut self, codebase: &Codebase, lookup: &Lookup) {
        let path = lookup.path.as_deref().map(|path| path.trim_matches('/'));
        let path = path.filter(|path| !path.is_empty());
        let text = lookup.text.as_deref().map(str::trim);
        match (text.filter(|text| !text.is_empty()), path) {
            (Some(text), path) => self.search(codebase, text, path),
            (None, Some(path)) => self.read(codebase, path, lookup.line.unwrap_or(1)),
            (None, None) => {}
        }
    }

    fn read(&mut self, codebase: &Codebase, path: &str, line: usize) {
        let named = show_line(path);
        let Some(file) = find_file(codebase, path) else {
            let _ = writeln!(self.text, "\n{named} was not read or does not exist.");
            return;
        };
        let lines = Lines::of(file);
        let start = line.saturating_sub(1);
        if start >= lines.0.len() {
            let count = lines.0.len();
            let _ = writeln!(self.text, "\n{named} has only {count} lines.");
            return;
        }
        let _ = writeln!(self.text, "\n{named} from line {}:", start + 1);
        let mut room = self.room();
        self.show(file, &lines, start, start + MAX_READ_LINES, &mut room);
    }

    fn search(&mut self, codebase: &Codebase, text: &str, folder: Option<&str>) {
        let named = show_line(text);
        if text.chars().count() < MIN_TEXT_CHARS || text.contains('\n') {
            let _ = writeln!(self.text, "\n\"{named}\" cannot be searched for.");
            return;
        }
        let mut folder = folder.map(str::to_owned);
        if let Some(path) = &mut folder
            && !codebase
                .all()
                .any(|file| is_at(&show_line(&file.path), path))
        {
            let Some(file) = find_file(codebase, path) else {
                let path = show_line(path);
                let _ = writeln!(self.text, "\n{path} was not read or does not exist.");
                return;
            };
            *path = show_line(&file.path);
        }
        let folder = folder.as_deref();
        let place = folder.map_or_else(|| "the files that were read".to_owned(), show_line);
        let is_inside =
            |file: &SourceFile| folder.is_none_or(|folder| is_at(&show_line(&file.path), folder));
        let (mut count, mut files) = (0, Vec::new());
        for file in codebase.all().filter(|file| is_inside(file)) {
            if !file.content.contains(text) {
                continue;
            }
            let lines = file.content.lines().enumerate();
            let found = lines.filter(|(_, line)| line.contains(text));
            let found: Vec<usize> = found.map(|(at, _)| at).collect();
            count += found.len();
            if files.len() < MAX_PLACES {
                files.push((file, found));
            }
        }
        if count == 0 {
            let _ = writeln!(self.text, "\nNo line in {place} has \"{named}\".");
            return;
        }
        let _ = writeln!(self.text, "\nLines in {place} with \"{named}\": {count}.");
        let (mut room, mut places) = (self.room(), 0);
        for (file, found) in files {
            // Hiding the secrets of a whole file takes long.
            if places == MAX_PLACES {
                break;
            }
            let lines = Lines::of(file);
            let (mut end, mut in_file) = (0, 0);
            for at in found {
                if at < end {
                    continue;
                }
                if in_file == MAX_PLACES_IN_FILE || places == MAX_PLACES {
                    break;
                }
                let start = at.saturating_sub(MARGIN).max(end);
                end = at + MARGIN + 1;
                self.show(file, &lines, start, end, &mut room);
                in_file += 1;
                places += 1;
            }
        }
    }

    fn room(&self) -> usize {
        MAX_CHARS
            .saturating_sub(self.text.len())
            .min(MAX_LOOKUP_CHARS)
    }

    /// Shows as many of the lines as there is room for.
    fn show(
        &mut self,
        file: &SourceFile,
        lines: &Lines,
        start: usize,
        end: usize,
        room: &mut usize,
    ) {
        let mut excerpt = format!("=== {} ===\n", show_line(&file.path));
        let heading = excerpt.len();
        let own = lines.0.iter().enumerate().take(end).skip(start);
        for (at, line) in own {
            let line: String = line.chars().take(MAX_LINE_CHARS).collect();
            let line = format!(" {:>6} | {line}\n", at + 1);
            if excerpt.len() + line.len() > *room {
                break;
            }
            excerpt.push_str(&line);
        }
        if excerpt.len() == heading {
            return;
        }
        *room -= excerpt.len();
        self.text.push_str(&excerpt);
        self.code.push_str(&excerpt);
    }
}

/// The lines of a file without its secrets. A key over several lines is only seen in the whole file.
struct Lines(Vec<String>);

impl Lines {
    fn of(file: &SourceFile) -> Self {
        Self(show_lines(file.content.lines(), Syntax::of(&file.path)))
    }
}

/// The model saw paths as they were shown, and may leave out the first folders.
fn find_file<'a>(codebase: &'a Codebase, path: &str) -> Option<&'a SourceFile> {
    let files = || codebase.all().map(|file| (show_line(&file.path), &**file));
    let exact = files().find(|(shown, _)| shown == path);
    let ending = format!("/{path}");
    let found = exact.or_else(|| files().find(|(shown, _)| shown.ends_with(&ending)));
    found.map(|(_, file)| file)
}

/// Whether a file is the named one, or in the named folder.
fn is_at(file: &str, place: &str) -> bool {
    let rest = file.strip_prefix(place);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A question to the verifier that goes on with what it wants to see.
pub(crate) struct Inquiry<'a> {
    pub purpose: Purpose,
    pub crew: &'a Crew,
    pub asked_by: Option<&'a CustomPrompt>,
    pub rules: &'a RuleBook,
    pub shown: Shown<'a>,
    pub codebase: &'a Codebase,
}

impl Inquiry<'_> {
    /// Asks again about the findings that the verifier wants to see more for, and returns which call
    /// decided them. What it said before stands when that fails.
    pub async fn go_on(
        &self,
        findings: &[Finding],
        verdicts: &mut Verdicts,
        review: &mut BatchReview,
    ) -> HashMap<usize, CallId> {
        let mut decided_by = HashMap::new();
        let mut looked_up = LookedUp::default();
        let mut left = MAX_LOOKUPS;
        let mut lookups = std::mem::take(&mut verdicts.lookups);
        for round in 1..=MAX_ROUNDS {
            lookups.retain(|own| verdicts.of(own.finding).is_some_and(Verdict::is_open));
            lookups.truncate(left);
            left -= lookups.len();
            // The verifier counts them from 1 again.
            let open: BTreeSet<usize> = lookups.iter().map(|own| own.finding).collect();
            let open: Vec<(usize, &Finding)> = open
                .into_iter()
                .filter_map(|number| Some((number, findings.get(number.checked_sub(1)?)?)))
                .collect();
            if open.is_empty() {
                break;
            }
            looked_up = looked_up.add_all(self.codebase, lookups).await;
            let asked: Vec<Finding> = open.iter().map(|(_, own)| (*own).clone()).collect();
            let shown = Shown {
                looked_up: Some(&looked_up),
                may_look_up: if round < MAX_ROUNDS { left } else { 0 },
                ..self.shown
            };
            let answer = verify(
                self.purpose,
                self.crew,
                self.asked_by,
                &asked,
                self.rules,
                shown,
            );
            let answer = match answer.await {
                Ok(answer) => answer,
                Err(error) => {
                    tracing::warn!(%error, "going on with what the verifier said before its lookup");
                    break;
                }
            };
            review.count_check(&answer);
            let number = |own: usize| Some(open.get(own.checked_sub(1)?)?.0);
            lookups = answer.output.lookups;
            lookups.retain_mut(|own| {
                let real = number(own.finding);
                own.finding = real.unwrap_or_default();
                real.is_some()
            });
            for mut verdict in answer.output.verdicts {
                let Some(real) = number(verdict.finding) else {
                    continue;
                };
                verdict.finding = real;
                verdict.repeats = verdict.repeats.and_then(number);
                verdicts.replace(verdict);
                if let Some(call) = answer.call {
                    decided_by.insert(real, call);
                }
            }
        }
        decided_by
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codebase(files: &[(&str, &str)]) -> Codebase {
        Codebase::new(files.iter().map(|(path, content)| SourceFile {
            path: (*path).into(),
            content: (*content).into(),
        }))
    }

    fn look(codebase: &Codebase, path: Option<&str>, line: usize, text: Option<&str>) -> LookedUp {
        let mut looked_up = LookedUp::default();
        let lookup = Lookup {
            finding: 1,
            path: path.map(Into::into),
            line: Some(line),
            text: text.map(Into::into),
        };
        looked_up.add(codebase, &lookup);
        looked_up
    }

    #[test]
    fn reads_a_file_in_any_language_from_a_line_on() {
        let codebase = codebase(&[("api/store.go", "package api\n\nfunc Save() {}\n")]);
        for path in ["api/store.go", "store.go", "/api/store.go"] {
            let seen = look(&codebase, Some(path), 3, None);
            assert_eq!(
                seen.code, "=== api/store.go ===\n      3 | func Save() {}\n",
                "{path}"
            );
        }
        for (path, line, answer) in [
            ("tore.go", 1, "tore.go was not read or does not exist."),
            ("store.go", 4, "store.go has only 3 lines."),
        ] {
            let seen = look(&codebase, Some(path), line, None);
            assert!(seen.text.contains(answer), "{}", seen.text);
            assert_eq!(seen.code, "");
        }
    }

    #[test]
    fn searches_everywhere_or_in_one_folder() {
        let codebase = codebase(&[
            ("api/a.rs", "fn a() {\n    save(1);\n}\n"),
            ("apis/b.rs", "save(2);\n"),
            ("web/c.ts", "save(3);\n"),
        ]);
        let all = look(&codebase, None, 1, Some("save("));
        assert!(all.text.contains("with \"save(\": 3."), "{}", all.text);
        assert!(all.code.contains("fn a() {") && all.code.contains("save(3)"));
        let one = look(&codebase, Some("api"), 1, Some("save("));
        assert!(one.code.contains("save(1)") && !one.code.contains("save(2)"));
        // Like for reading, the first folders can be missing.
        let short = look(&codebase, Some("a.rs"), 1, Some("save("));
        assert!(short.text.contains("Lines in api/a.rs with \"save(\": 1."));
        for (path, answer) in [
            ("api", "No line in api has \"load(\"."),
            ("gone", "gone was not read or does not exist."),
        ] {
            let seen = look(&codebase, Some(path), 1, Some("load("));
            assert!(seen.text.contains(answer), "{}", seen.text);
            assert_eq!(seen.code, "");
        }
    }

    #[test]
    fn a_question_is_never_part_of_the_code() {
        let codebase = codebase(&[("a.rs", "fn a() {}\n")]);
        for text in ["is_admin(user)", "a", "x\ny = 1"] {
            let seen = look(&codebase, None, 1, Some(text));
            assert!(!seen.text.is_empty());
            assert_eq!(seen.code, "", "{text}");
        }
        assert_eq!(look(&codebase, None, 1, None).text, "");
    }

    #[test]
    fn shows_two_places_of_each_file_until_there_are_six() {
        let twice = format!("save(1);\n{}save(2);\n", "\n".repeat(20));
        let paths = ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"];
        let codebase = codebase(&paths.map(|path| (path, twice.as_str())));
        let seen = look(&codebase, None, 1, Some("save("));
        assert!(seen.text.contains("with \"save(\": 10."), "{}", seen.text);
        let shown = seen.code.lines().filter(|line| line.starts_with("==="));
        let shown: Vec<_> = shown.collect();
        let [a, b, c] = ["=== a.rs ===", "=== b.rs ===", "=== c.rs ==="];
        assert_eq!(shown, [a, a, b, b, c, c]);
    }

    #[test]
    fn a_round_of_lookups_leaves_the_thread_that_asks_and_finds_the_same() {
        let many = "call(y);\n\n\n\n\n\n\n\n\n\n".repeat(500);
        let codebase = codebase(&[("a.rs", "fn a() {}\n"), ("b.rs", &many), ("c.rs", &many)]);
        let lookup = |path: Option<&str>, text: Option<&str>| Lookup {
            finding: 1,
            path: path.map(Into::into),
            line: None,
            text: text.map(Into::into),
        };
        let lookups = vec![
            lookup(None, Some("call(")),
            lookup(Some("a.rs"), None),
            lookup(Some("gone.rs"), None),
            lookup(Some("b.rs"), None),
            lookup(Some("c.rs"), None),
        ];
        let mut direct = LookedUp::default();
        for lookup in &lookups {
            direct.add(&codebase, lookup);
        }
        // The only thread for such work is busy, so a round that needs it has to wait.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (free, is_free) = std::sync::mpsc::channel::<()>();
        runtime.spawn_blocking(move || is_free.recv());
        let found = runtime.block_on(async {
            let mut round = std::pin::pin!(LookedUp::default().add_all(&codebase, lookups));
            assert!(futures_util::poll!(&mut round).is_pending());
            free.send(()).unwrap();
            round.await
        });
        assert!(!direct.code.is_empty());
        assert_eq!((found.text, found.code), (direct.text, direct.code));
    }

    #[test]
    fn stays_within_its_room() {
        let long = "call(x);".repeat(10_000);
        let many = "call(y);\n\n\n\n\n\n\n\n\n\n".repeat(500);
        let codebase = codebase(&[("a.min.js", &long), ("b.rs", &many), ("c.rs", &many)]);
        let mut looked_up = LookedUp::default();
        for path in [None, Some("b.rs"), Some("c.rs"), None, Some("b.rs")] {
            let lookup = Lookup {
                finding: 1,
                path: path.map(Into::into),
                line: None,
                text: path.is_none().then(|| "call(".into()),
            };
            looked_up.add(&codebase, &lookup);
        }
        assert!(looked_up.code.len() > MAX_LOOKUP_CHARS);
        assert!(
            looked_up.code.len() <= MAX_CHARS,
            "{}",
            looked_up.code.len()
        );
        assert!(looked_up.code.contains("b.rs"));
    }

    #[test]
    fn hides_secrets_also_in_the_middle_of_a_key() {
        let begin = ["-----BEGIN RSA ", "PRIVATE KEY-----"].concat();
        let end = ["-----END RSA ", "PRIVATE KEY-----"].concat();
        let key = "MIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn\n".repeat(20);
        let content = format!("KEY = '''\n{begin}\n{key}{end}\n'''\n");
        let codebase = codebase(&[("settings.py", &content)]);
        let read = look(&codebase, Some("settings.py"), 10, None);
        assert!(!read.text.contains("MIIEpAIBAAKC"), "{}", read.text);
        let found = look(&codebase, None, 1, Some("MIIEpAIBAAKC"));
        assert!(!found.code.contains("MIIEpAIBAAKC"), "{}", found.code);
    }
}

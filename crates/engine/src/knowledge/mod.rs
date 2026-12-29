//! Learns the written rules of a repository: finds the files that hold them, takes them apart into
//! single rules, and measures how the code keeps to each of them.

mod background;
mod book;
mod call;
mod changes;
mod check;
mod claim;
mod excerpt;
mod extract;
mod look;
mod names;
mod packs;
pub(crate) mod prompt;
mod rationale;
mod rule_file;
mod scope;
mod search;
mod unwritten;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::sync::Arc;

use futures_util::{Stream, StreamExt, stream};
use knightsaber_core::filter::ReviewFilter;
use knightsaber_llm::{LlmError, Usage};
use tokio::sync::Semaphore;

use crate::crew::Crew;
use crate::redact::{Syntax, show_line};
use crate::related::SourceFile;
pub(crate) use book::{Claimed, RulesInUse};
pub(crate) use call::{Asker, PARALLEL_CALLS, is_limit};
pub(crate) use changes::{BrokenRule, ChangedRules, EarlierFile};
pub(crate) use check::blocking;
use check::{Checked, Rule, check};
pub(crate) use excerpt::{block_at, indent_of};
pub(crate) use extract::tidy;
use extract::{Extracted, Section, chunks, extract};
use look::Code;
pub(crate) use rationale::list_rationales;
pub(crate) use rule_file::resolve;

pub use background::{Background, Fact};
pub use book::{ConfirmedRule, RuleBook};
pub use claim::{CheckedClaim, Claim, Evidence, Kind, Outcome, Topic};
pub use packs::{
    FromPack, PACKS, Pack, PackRule, PackSource, default_packs, pack, pack_rule, pack_rules,
};
pub use rationale::{MAX_EXAMPLE_CHARS, MAX_REASON_CHARS, Rationale};
pub use rule_file::{
    Guide, LeftOut, RuleFile, RuleFiles, Source, UnreadableScope, UnusableGuide, is_document,
    is_rule_file,
};
pub use scope::{Matcher, Scope, is_valid as is_valid_glob};
pub use search::{Place, Tally};
pub use unwritten::{Area, KnownRule, USUAL_UNWRITTEN, Unwritten, UnwrittenRule};

const PARALLEL_PARTS: usize = 4;
const MAX_FOLDERS: usize = 120;
const OPEN_CLAIMS_PER_PART: usize = 10;

/// One version of a repository, ready for its rules to be read.
#[derive(Debug)]
pub struct Repository {
    code: Arc<Code>,
    rule_files: RuleFiles,
    overview: String,
    room: Semaphore,
}

/// A piece of a reading, which can be saved before the others are done.
#[derive(Debug, Default)]
pub struct Part {
    /// Newly found rules, or the ones that were compared with the code again.
    pub claims: Vec<CheckedClaim>,
    /// The parts of rule files that were read. A later reading needs to read only the others.
    pub blocks: Vec<String>,
    pub usage: Usage,
    /// The spending limit that kept this part from being finished.
    pub stopped_by: Option<LlmError>,
    /// Rule files that were not read because of it.
    pub unread: Vec<String>,
}

const MAX_PARAGRAPH_BYTES: usize = 1_500;
const LIMIT_NOTE: &str = "The spending limit was reached before this rule was checked.";

/// A piece of work with at least one call to a model.
enum Task<'a> {
    Read(Vec<Section<'a>>),
    CheckAgain(Vec<Claim>),
}

impl Repository {
    /// Whether reading the rules needs a file with this path.
    #[must_use]
    pub fn reads(path: &str, filter: &ReviewFilter) -> bool {
        is_rule_file(path) || is_document(path) || (is_checked(path) && !filter.ignores(path))
    }

    /// Takes the files that [`Repository::reads`] accepts. This is a lot of work for a large
    /// repository, so it does not belong on a thread that serves requests.
    #[must_use]
    pub fn new(files: Vec<SourceFile>) -> Self {
        Self::of(files.into_iter().map(Arc::new).collect())
    }

    /// Adds rule files of other repositories, which are read after those of this one.
    #[must_use]
    pub fn with_guides(mut self, guides: Vec<Guide>) -> Self {
        self.rule_files.add_guides(guides);
        self
    }

    pub(crate) fn of(files: Vec<Arc<SourceFile>>) -> Self {
        let rule_files = RuleFiles::find(&files);
        let code: Vec<Arc<SourceFile>> = files
            .into_iter()
            .filter(|file| is_checked(&file.path))
            .collect();
        Self {
            overview: overview(&code),
            code: Arc::new(Code::new(code)),
            rule_files,
            room: Semaphore::new(PARALLEL_CALLS as usize),
        }
    }

    #[must_use]
    pub fn rule_files(&self) -> &RuleFiles {
        &self.rule_files
    }

    /// Reads the blocks of the rule files that are not in `known`, and compares the claims in
    /// `open` with the code again. The parts come in no particular order.
    ///
    /// Reaching a spending limit is not an error, because what was done before it stays useful.
    pub fn read<'a>(
        &'a self,
        crew: &'a Crew,
        known: &HashSet<String>,
        open: &[Claim],
    ) -> impl Stream<Item = Result<Part, LlmError>> + Send + 'a {
        let RuleFiles { files, guides, .. } = &self.rule_files;
        // What this repository says too is its own rule. The texts of others never share a request
        // with its files, so that they cannot change what is read there.
        let own = files.iter().flat_map(RuleFile::block_names);
        let own = known.iter().map(String::as_str).chain(own);
        let known_or_own = own.map(str::to_owned).collect();
        let new = chunks(files, known).into_iter();
        let new = new.chain(chunks(guides, &known_or_own)).map(Task::Read);
        let again = open.chunks(OPEN_CLAIMS_PER_PART);
        let again = again.map(|claims| Task::CheckAgain(claims.to_vec()));
        let tasks = (1..).zip(new.chain(again));
        let tasks: Vec<_> = tasks
            .map(|(part, task)| self.run(crew, part, task))
            .collect();
        stream::iter(tasks).buffer_unordered(PARALLEL_PARTS)
    }

    /// Adds the paragraph, because a sentence alone often says more than its author meant.
    fn rule<'a>(&self, claim: &'a Claim) -> Rule<'a> {
        let place = self.rule_files.locate(&claim.path, &claim.source);
        let paragraph = place.map(|(file, (first, last))| {
            let lines = &file.lines()[first as usize - 1..last as usize];
            lines.join("\n").trim().to_owned()
        });
        let is_short = |text: &String| text.len() <= MAX_PARAGRAPH_BYTES;
        Rule {
            claim,
            paragraph: paragraph
                .filter(is_short)
                .unwrap_or_else(|| claim.quote.clone()),
        }
    }

    async fn run(&self, crew: &Crew, number: u32, task: Task<'_>) -> Result<Part, LlmError> {
        let asker = Asker {
            crew,
            room: &self.room,
            part: number,
            asked_again: None,
        };
        let mut part = Part::default();
        let is_new = matches!(task, Task::Read(_));
        let claims = match task {
            Task::CheckAgain(claims) => claims,
            Task::Read(sections) => match extract(asker, &sections, &self.overview).await {
                Ok(Extracted { claims, usage, .. }) => {
                    part.usage += usage;
                    let blocks = sections.iter().flat_map(|section| section.new_blocks());
                    part.blocks.extend(blocks);
                    claims
                }
                Err(error) if is_limit(&error) => {
                    let paths: BTreeSet<_> = sections.iter().map(Section::path).collect();
                    part.unread.extend(paths.into_iter().map(str::to_owned));
                    part.stopped_by = Some(error);
                    return Ok(part);
                }
                Err(error) => return Err(error),
            },
        };
        let (for_reviews, others): (Vec<Claim>, Vec<Claim>) = claims
            .into_iter()
            .partition(|claim| claim.kind == Kind::Review);
        let rules: Vec<Rule<'_>> = for_reviews.iter().map(|own| self.rule(own)).collect();
        let Checked {
            evidence,
            usage,
            stopped_by,
            failed_by,
        } = check(asker, &self.code, &rules).await;
        // A part is saved whole or read again.
        if let Some(error) = failed_by {
            return Err(error);
        }
        part.usage += usage;
        part.stopped_by = stopped_by;
        let checked = for_reviews.into_iter().zip(evidence);
        part.claims.extend(checked.filter_map(|(claim, evidence)| {
            // An earlier reading may know more about a rule than that there was no money for it.
            let evidence = evidence.or(is_new.then(|| Evidence::unchecked(LIMIT_NOTE)))?;
            Some(CheckedClaim {
                claim,
                evidence: Some(evidence),
            })
        }));
        part.claims
            .extend(others.into_iter().map(|claim| CheckedClaim {
                claim,
                evidence: None,
            }));
        Ok(part)
    }
}

/// Whether rules are compared with this file: code, and what builds, configures and runs it. Files
/// that are made to hold secrets are not even opened.
fn is_checked(path: &str) -> bool {
    const ENDINGS: [&str; 11] = [
        "yml",
        "yaml",
        "toml",
        "sh",
        "bash",
        "tf",
        "hcl",
        "conf",
        "ini",
        "cfg",
        "dockerfile",
    ];
    const NAMES: [&str; 6] = [
        "Dockerfile",
        "Containerfile",
        "Makefile",
        "Caddyfile",
        "package.json",
        "tsconfig.json",
    ];
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let ending = lower.rsplit_once('.').map_or("", |(_, ending)| ending);
    let is_named = NAMES.contains(&name) || name.starts_with("Dockerfile.");
    Syntax::of(path) == Syntax::Code
        || ((is_named || ENDINGS.contains(&ending))
            && !["secret", "credential", ".env"]
                .iter()
                .any(|word| lower.contains(word)))
}

/// Lists the folders with their kinds of code, so that a model can name files that exist.
fn overview(code: &[Arc<SourceFile>]) -> String {
    let mut folders: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for file in code {
        let (folder, name) = file.path.rsplit_once('/').unwrap_or((".", &file.path));
        let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
        *folders
            .entry(folder)
            .or_default()
            .entry(ending)
            .or_default() += 1;
    }
    let mut largest: Vec<_> = folders.into_iter().collect();
    largest.sort_by_key(|(_, endings)| std::cmp::Reverse(endings.values().sum::<usize>()));
    let hidden = largest.len().saturating_sub(MAX_FOLDERS);
    largest.truncate(MAX_FOLDERS);
    largest.sort_unstable_by_key(|(folder, _)| *folder);
    let mut text = String::new();
    for (folder, endings) in largest {
        let endings: Vec<String> = endings
            .iter()
            .map(|(ending, count)| format!("{count} .{ending}"))
            .collect();
        let _ = writeln!(text, "{}: {}", show_line(folder), endings.join(", "));
    }
    if hidden > 0 {
        let _ = writeln!(text, "and {hidden} smaller folders");
    }
    text
}

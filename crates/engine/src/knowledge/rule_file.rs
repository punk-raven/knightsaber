//! Finds the files in which a repository writes down its rules, and tells when a rule in them has
//! changed.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::excerpt::indent_of;
use super::names::words;
use super::scope::{Scope, is_valid};
use crate::redact::{Syntax, show_lines};
use crate::related::SourceFile;

const MAX_FILES: usize = 60;
/// Long guides are read in parts, and the spending limit of a reading ends them early.
const MAX_FILE_BYTES: usize = 160 * 1024;
const MAX_TOTAL_BYTES: usize = 400 * 1024;
const MAX_FILE_GLOBS: usize = 50;
/// Folders with code from elsewhere, whose rules are not those of this repository.
const FOREIGN: [&str; 4] = ["node_modules", "vendor", "dist", "build"];
const DOCUMENTS: [&str; 3] = [".md", ".mdc", ".txt"];

/// A file on an own line or in a sentence, as in `See @docs/style.md`.
static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\s)@([\w./~-]+\.(?:md|mdc|txt))\b").expect("the import pattern is valid")
});
static LIST_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:[-*+]|\d{1,3}[.)])\s").expect("the list pattern is valid")
});

/// Something that was not read, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub path: String,
    pub reason: Cow<'static, str>,
}

/// The rule files of one version of a repository.
#[derive(Debug, Clone, Default)]
pub struct RuleFiles {
    pub files: Vec<RuleFile>,
    /// Those of other repositories. Nothing in this one decides which they are.
    pub guides: Vec<RuleFile>,
    pub left_out: Vec<LeftOut>,
}

/// A rule file of another repository, as an admin chose it.
#[derive(Debug, Clone)]
pub struct Guide {
    /// Stands for the path, such as `owner/repository:guide.md`.
    pub name: String,
    /// The files that it applies to. Empty for those that it names itself, or for all.
    pub patterns: Vec<String>,
    pub text: String,
}

/// Names the paragraphs, list items or headings that a rule was taken from, in their order. It
/// changes with their words, with the headings above them and with the files they apply to.
pub type Source = Vec<String>;

/// A file with written rules, with its secrets hidden.
#[derive(Debug, Clone)]
pub struct RuleFile {
    pub path: String,
    folder: String,
    file_globs: Vec<String>,
    lines: Vec<String>,
    blocks: Vec<Block>,
    /// The lines that belong to the code example that began above them.
    inside_code: Vec<bool>,
}

/// A paragraph, list item, table row, heading or code example.
#[derive(Debug, Clone)]
struct Block {
    lines: Range<usize>,
    /// The headings, list items and introductions that it belongs to.
    above: Vec<Range<usize>>,
    id: String,
    /// Like `id`, but the same after a change of numbering, marks or upper and lower case.
    gist: String,
}

/// Whether a file with this path holds rules by its name alone.
#[must_use]
pub fn is_rule_file(path: &str) -> bool {
    folder_of(path).is_some()
}

/// Whether the text can be imported by a rule file.
#[must_use]
pub fn is_document(path: &str) -> bool {
    DOCUMENTS.iter().any(|ending| path.ends_with(ending)) && !is_foreign(path)
}

fn is_foreign(path: &str) -> bool {
    path.split('/').any(|part| FOREIGN.contains(&part))
}

/// The folder that a rule file applies to, or `None` for any other file.
pub(super) fn folder_of(path: &str) -> Option<&str> {
    if is_foreign(path) {
        return None;
    }
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    match name {
        "AGENTS.md" | "CLAUDE.md" | "GEMINI.md" | ".cursorrules" => {
            return Some(match folder.strip_suffix(".claude") {
                Some("") => "",
                Some(parent) => parent.strip_suffix('/').unwrap_or(folder),
                None => folder,
            });
        }
        "CONTRIBUTING.md" => {
            let is_for_all = matches!(folder, ".github" | "docs");
            return Some(if is_for_all { "" } else { folder });
        }
        _ => {}
    }
    if path == ".github/copilot-instructions.md"
        || (path.starts_with(".github/instructions/") && path.ends_with(".md"))
    {
        return Some("");
    }
    [
        (".claude/rules/", &[".md"][..]),
        (".cursor/rules/", &[".md", ".mdc"][..]),
    ]
    .iter()
    .find_map(|(rules, endings)| {
        if !endings.iter().any(|ending| path.ends_with(ending)) {
            return None;
        }
        let at = path.find(rules)?;
        let folder = &path[..at];
        (folder.is_empty() || folder.ends_with('/')).then(|| folder.trim_end_matches('/'))
    })
}

impl RuleFiles {
    /// Reads the rule files among `files`, and the documents in the repository that they import.
    #[must_use]
    pub fn find(files: &[Arc<SourceFile>]) -> Self {
        let texts: HashMap<&str, &str> = files
            .iter()
            .map(|file| (file.path.as_str(), file.content.as_str()))
            .collect();
        let mut named: Vec<(&str, &str)> = files
            .iter()
            .filter_map(|file| Some((file.path.as_str(), folder_of(&file.path)?)))
            .collect();
        // What was written for coding agents and for the whole repository matters most.
        named.sort_by_key(|(path, _)| {
            let is_guide = path.ends_with("CONTRIBUTING.md");
            (is_guide, path.matches('/').count(), *path)
        });
        let mut waiting: VecDeque<(String, String)> = named
            .into_iter()
            .map(|(path, folder)| (path.to_owned(), folder.to_owned()))
            .collect();
        let mut seen: HashSet<String> = waiting.iter().map(|(path, _)| path.clone()).collect();
        let mut digests = HashSet::new();
        let mut total = 0;
        let mut found = Self::default();
        while let Some((path, folder)) = waiting.pop_front() {
            let Some(content) = texts.get(path.as_str()) else {
                found.leave_out(
                    path,
                    "it is imported, but not a text file of this repository",
                );
                continue;
            };
            if content.trim().is_empty() {
                continue;
            }
            if content.len() > MAX_FILE_BYTES {
                found.leave_out(path, "it is over 160 KB");
                continue;
            }
            if found.files.len() == MAX_FILES || total + content.len() > MAX_TOTAL_BYTES {
                found.leave_out(path, "there are too many rule files");
                continue;
            }
            let file = match RuleFile::read(&path, &folder, content) {
                Ok(file) => file,
                Err(UnreadableScope) => {
                    found.leave_out(path, "the paths in its first lines could not be read");
                    continue;
                }
            };
            for import in file.imports() {
                match import {
                    Ok(path) if seen.insert(path.clone()) => {
                        waiting.push_back((path, folder.clone()));
                    }
                    Ok(_) => {}
                    Err(outside) => {
                        found.leave_out(outside, "it is imported from outside the repository");
                    }
                }
            }
            if digests.insert(file.digest()) {
                total += content.len();
                found.files.push(file);
            } else {
                found.leave_out(path, "it says the same as another rule file");
            }
        }
        found
    }

    /// Adds rule files of other repositories. What the repository itself says comes first.
    pub(super) fn add_guides(&mut self, guides: Vec<Guide>) {
        let mut digests: HashSet<String> = self.files.iter().map(RuleFile::digest).collect();
        for guide in guides {
            match RuleFile::of_guide(&guide) {
                Ok(file) if digests.insert(file.digest()) => self.guides.push(file),
                Ok(_) => self.leave_out(guide.name, "it says the same as another rule file"),
                Err(UnusableGuide::TooLong) => self.leave_out(guide.name, "it is over 160 KB"),
                Err(UnusableGuide::NoRules) => self.leave_out(guide.name, "it is empty"),
                Err(UnusableGuide::Scope) => {
                    self.leave_out(guide.name, "the paths in its first lines could not be read")
                }
            }
        }
    }

    /// Those of the repository first.
    pub fn all(&self) -> impl Iterator<Item = &RuleFile> {
        self.files.iter().chain(&self.guides)
    }

    /// Names all paragraphs of the files.
    pub fn blocks(&self) -> impl Iterator<Item = &str> {
        self.all().flat_map(RuleFile::block_names)
    }

    /// Shows the paragraphs that share the most words with a text, as many as fit.
    pub(super) fn about(&self, text: &str, max_chars: usize) -> String {
        let words = words(text);
        let mut paragraphs = Vec::new();
        for file in &self.files {
            for block in &file.blocks {
                let own = file.lines[block.lines.clone()].join("\n");
                let lower = own.to_lowercase();
                let shared = words.iter().filter(|word| lower.contains(*word)).count();
                paragraphs.push((Reverse(shared), own));
            }
        }
        paragraphs.sort_by_key(|(shared, _)| *shared);
        let mut left = max_chars;
        let shown = paragraphs.into_iter().filter_map(|(_, own)| {
            left = left.checked_sub(own.len() + 1)?;
            Some(own)
        });
        let shown: Vec<String> = shown.collect();
        if shown.is_empty() {
            return "nothing".to_owned();
        }
        shown.join("\n")
    }

    /// The file and lines where the source of a rule stands now, first in the file it came from.
    #[must_use]
    pub fn locate(&self, path: &str, source: &[String]) -> Option<(&RuleFile, (u32, u32))> {
        let (own, others): (Vec<_>, Vec<_>) = self.all().partition(|file| file.path == path);
        let mut files = own.into_iter().chain(others);
        files.find_map(|file| Some((file, file.find(source)?)))
    }

    fn leave_out(&mut self, path: String, reason: &'static str) {
        let left_out = LeftOut {
            path,
            reason: reason.into(),
        };
        if !self.left_out.contains(&left_out) {
            self.left_out.push(left_out);
        }
    }
}

/// The front matter limits where a file applies, in a way that cannot be understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadableScope;

/// Why a rule file of another repository cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusableGuide {
    TooLong,
    NoRules,
    /// See [`UnreadableScope`].
    Scope,
}

impl Guide {
    /// Names the paragraphs, or says why nothing can be read.
    pub fn blocks(&self) -> Result<Vec<String>, UnusableGuide> {
        let file = RuleFile::of_guide(self)?;
        Ok(file.blocks.into_iter().map(|block| block.id).collect())
    }
}

impl RuleFile {
    fn of_guide(guide: &Guide) -> Result<Self, UnusableGuide> {
        if guide.text.len() > MAX_FILE_BYTES {
            return Err(UnusableGuide::TooLong);
        }
        let globs = (!guide.patterns.is_empty()).then(|| guide.patterns.clone());
        // Its folder in the other repository says nothing about this one.
        let file = Self::read_for(&guide.name, "", &guide.text, globs);
        let file = file.map_err(|UnreadableScope| UnusableGuide::Scope)?;
        if file.blocks.is_empty() {
            return Err(UnusableGuide::NoRules);
        }
        Ok(file)
    }

    /// `folder` is where the file applies, which [`RuleFile::folder`] tells of an earlier version.
    pub fn read(path: &str, folder: &str, content: &str) -> Result<Self, UnreadableScope> {
        Self::read_for(path, folder, content, None)
    }

    /// Like [`Self::read`]. With `globs`, what the file says about its paths does not count.
    fn read_for(
        path: &str,
        folder: &str,
        content: &str,
        globs: Option<Vec<String>>,
    ) -> Result<Self, UnreadableScope> {
        let raw: Vec<&str> = content.lines().collect();
        let (own_globs, start) = front_matter(&raw)?;
        let file_globs = globs.unwrap_or(own_globs);
        let lines = show_lines(raw, Syntax::Text);
        let mut file = Self {
            path: path.to_owned(),
            folder: folder.to_owned(),
            file_globs,
            blocks: Vec::new(),
            inside_code: inside_code(&lines),
            lines,
        };
        file.blocks = file.split(start);
        Ok(file)
    }

    #[must_use]
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// Changes when anything in the file changes that a rule could depend on.
    #[must_use]
    pub fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for block in &self.blocks {
            hash.update(&block.id);
        }
        hex::encode(hash.finalize())
    }

    /// The first and last line, counted from 1, where the source of a rule stands now.
    #[must_use]
    pub fn find(&self, source: &[String]) -> Option<(u32, u32)> {
        if source.is_empty() {
            return None;
        }
        let place = self.blocks.windows(source.len()).find(|blocks| {
            let ids = blocks.iter().map(|block| &block.id);
            ids.eq(source)
        })?;
        Some(line_numbers(
            &(place[0].lines.start..place[place.len() - 1].lines.end),
        ))
    }

    pub(super) fn scope(&self, globs: Vec<String>) -> Scope {
        Scope {
            folder: self.folder.clone(),
            file_globs: self.file_globs.clone(),
            globs,
        }
    }

    pub(super) fn lines(&self) -> &[String] {
        &self.lines
    }

    pub(super) fn block_names(&self) -> impl Iterator<Item = &str> {
        self.blocks.iter().map(|block| block.id.as_str())
    }

    pub(super) fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// The lines from the first to the last of these blocks.
    pub(super) fn lines_of(&self, blocks: &Range<usize>) -> Range<usize> {
        match self.blocks.get(blocks.clone()) {
            Some([first, .., last]) => first.lines.start..last.lines.end,
            Some([only]) => only.lines.clone(),
            _ => 0..0,
        }
    }

    /// What gives a block its meaning, which stands somewhere above it.
    pub(super) fn above(&self, block: usize) -> &[Range<usize>] {
        &self.blocks[block].above
    }

    pub(super) fn is_heading(&self, block: usize) -> bool {
        heading_level(&self.lines[self.blocks[block].lines.start]).is_some()
            && !self.is_inside_code(block)
    }

    /// Whether a code example would be cut in two in front of this block.
    pub(super) fn is_inside_code(&self, block: usize) -> bool {
        self.inside_code[self.blocks[block].lines.start]
    }

    /// Names the blocks that say something else than every block of the `earlier` files.
    pub(super) fn changed_since(&self, earlier: &[Self]) -> impl Iterator<Item = &str> {
        let before = earlier.iter().flat_map(|file| &file.blocks);
        let before: HashSet<&str> = before.map(|block| block.gist.as_str()).collect();
        let changed = self.blocks.iter();
        let changed = changed.filter(move |block| !before.contains(block.gist.as_str()));
        changed.map(|block| block.id.as_str())
    }

    pub(super) fn source_of(&self, blocks: &Range<usize>) -> Source {
        let blocks = &self.blocks[blocks.clone()];
        blocks.iter().map(|block| block.id.clone()).collect()
    }

    /// The blocks within `blocks` that contain a line of `lines`.
    pub(super) fn blocks_at(
        &self,
        lines: &Range<usize>,
        blocks: &Range<usize>,
    ) -> Option<Range<usize>> {
        let touched = |index: &usize| {
            let own = &self.blocks[*index].lines;
            own.start < lines.end && lines.start < own.end
        };
        let first = blocks.clone().find(touched)?;
        let last = blocks.clone().rev().find(touched)?;
        Some(first..last + 1)
    }

    /// Paths of imported documents. Those outside the repository come back as they are written.
    fn imports(&self) -> Vec<Result<String, String>> {
        let own_folder = self.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let texts = self
            .blocks
            .iter()
            .map(|block| &self.lines[block.lines.clone()]);
        let texts = texts.filter(|lines| !is_fence(&lines[0]));
        texts
            .flatten()
            .flat_map(|line| IMPORT.captures_iter(line))
            .map(|found| resolve(own_folder, &found[1]).ok_or_else(|| found[1].to_owned()))
            .collect()
    }

    /// Splits the text after the front matter. A block is known by its own words and by those that
    /// give it its meaning: the headings above it, and the lines that lead into its list.
    fn split(&self, start: usize) -> Vec<Block> {
        let mut splitter = Splitter::default();
        let mut index = start;
        while index < self.lines.len() {
            let line = &self.lines[index];
            if is_fence(line) {
                let rest = &self.lines[index + 1..];
                let end = rest.iter().position(|line| is_fence(line));
                let end = end.map_or(self.lines.len(), |end| index + end + 2);
                splitter.close(index, &self.lines);
                splitter.open(Kind::Text, indent_of(line), index);
                splitter.close(end, &self.lines);
                index = end;
                continue;
            }
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                splitter.close(index, &self.lines);
            } else if let Some(hashes) = heading_level(line) {
                splitter.close(index, &self.lines);
                splitter.open(Kind::Heading(hashes), 0, index);
                splitter.close(index + 1, &self.lines);
            } else if LIST_ITEM.is_match(line) {
                splitter.close(index, &self.lines);
                splitter.open(Kind::Item, indent_of(line), index);
            } else if trimmed.starts_with('|') {
                splitter.close(index, &self.lines);
                splitter.open(Kind::Text, indent_of(line), index);
            } else if splitter.current.is_none() {
                splitter.open(Kind::Text, indent_of(line), index);
            }
            index += 1;
        }
        splitter.close(self.lines.len(), &self.lines);
        let identify = |(lines, above): (Range<usize>, Vec<Range<usize>>)| {
            let mut id = Digests::default();
            let mut gist = Digests::default();
            for text in [&self.folder].into_iter().chain(&self.file_globs) {
                id.add(text);
                gist.add(text);
            }
            for part in above.iter().chain([&lines]) {
                id.add("");
                gist.add("");
                for line in &self.lines[part.clone()] {
                    line.split_whitespace().for_each(|word| id.add(word));
                    let marker = LIST_ITEM.find(line).map_or(0, |marker| marker.end());
                    let words = line[marker..].split_whitespace().map(plain);
                    let words = words.filter(|word| !word.is_empty());
                    words.for_each(|word| gist.add(&word));
                }
            }
            Block {
                id: id.finish(),
                gist: gist.finish(),
                lines,
                above,
            }
        };
        splitter.done.into_iter().map(identify).collect()
    }
}

#[derive(Default)]
struct Digests(Sha256);

impl Digests {
    fn add(&mut self, text: &str) {
        self.0.update(text);
        self.0.update([0]);
    }

    fn finish(self) -> String {
        hex::encode(&self.0.finalize()[..12])
    }
}

/// A word without the marks around it that do not change what a sentence means.
fn plain(word: &str) -> String {
    let is_mark = |c: char| {
        matches!(
            c,
            '*' | '_' | '`' | '"' | '\'' | '.' | ',' | ':' | ';' | '#'
        )
    };
    word.trim_matches(is_mark).to_lowercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Heading(usize),
    Item,
    Text,
}

#[derive(Debug, Clone)]
struct Part {
    kind: Kind,
    indent: usize,
    lines: Range<usize>,
}

/// Keeps track of what stands above the current line.
#[derive(Default)]
struct Splitter {
    /// The headings, list items and introductions that the next block belongs to.
    above: Vec<Part>,
    current: Option<Part>,
    done: Vec<(Range<usize>, Vec<Range<usize>>)>,
}

impl Splitter {
    fn open(&mut self, kind: Kind, indent: usize, line: usize) {
        self.above.retain(|part| match (part.kind, kind) {
            (Kind::Heading(above), Kind::Heading(own)) => above < own,
            (Kind::Heading(_), _) => true,
            (_, Kind::Heading(_)) => false,
            // A list can stand as far left as the line that leads into it.
            (Kind::Text, Kind::Item) => part.indent <= indent,
            _ => part.indent < indent,
        });
        self.current = Some(Part {
            kind,
            indent,
            lines: line..line + 1,
        });
    }

    fn close(&mut self, end: usize, lines: &[String]) {
        let Some(mut part) = self.current.take() else {
            return;
        };
        part.lines.end = end;
        let above = self.above.iter().map(|part| part.lines.clone()).collect();
        self.done.push((part.lines.clone(), above));
        let leads_on = lines[end - 1].trim_end().ends_with(':');
        if part.kind != Kind::Text || leads_on {
            self.above.push(part);
        }
    }
}

fn heading_level(line: &str) -> Option<usize> {
    let line = line.trim_start();
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    ((1..=6).contains(&hashes) && line[hashes..].starts_with(' ')).then_some(hashes)
}

/// Marks the lines after the first one of each code example, as Markdown sees them: only a fence of
/// the same kind that is at least as long ends one. The blocks are cut in a simpler way, which
/// cannot change without asking about every rule again.
fn inside_code(lines: &[String]) -> Vec<bool> {
    let mut open: Option<(char, usize)> = None;
    let mark = |line: &String| {
        let line = line.trim();
        let was_open = open.is_some();
        let Some(kind) = line.chars().next().filter(|kind| matches!(kind, '`' | '~')) else {
            return was_open;
        };
        let rest = line.trim_start_matches(kind);
        let length = line.len() - rest.len();
        match open {
            None if length >= 3 && !rest.contains('`') => open = Some((kind, length)),
            Some((own, least)) if kind == own && length >= least && rest.is_empty() => open = None,
            _ => {}
        }
        was_open
    };
    lines.iter().map(mark).collect()
}

fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// Line numbers start at 1, and both ends are included.
pub(super) fn line_numbers(lines: &Range<usize>) -> (u32, u32) {
    let number = |index: usize| u32::try_from(index).unwrap_or(u32::MAX);
    (number(lines.start + 1), number(lines.end))
}

/// The path that a file in `folder` means. `None` when it leaves the repository.
pub(crate) fn resolve(folder: &str, import: &str) -> Option<String> {
    if import.starts_with(['/', '~']) {
        return None;
    }
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in import.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Reads where a file applies from the lines between two `---`, and returns the first line after
/// them. This understands the few forms in which coding tools write a list of paths, not all of
/// YAML.
fn front_matter(lines: &[&str]) -> Result<(Vec<String>, usize), UnreadableScope> {
    if lines.first().map(|line| line.trim_end()) != Some("---") {
        return Ok((Vec::new(), 0));
    }
    let end = lines[1..]
        .iter()
        .position(|line| matches!(line.trim_end(), "---" | "..."));
    let Some(end) = end.map(|end| end + 1) else {
        return Ok((Vec::new(), 0));
    };
    let mut globs = Vec::new();
    let mut applies_always = false;
    let mut in_list = false;
    for line in &lines[1..end] {
        let text = line.trim();
        if in_list && let Some(entry) = text.strip_prefix("- ") {
            globs.extend(split_list(without_comment(entry)));
            continue;
        }
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        in_list = false;
        // A nested key belongs to something else.
        let Some((key, value)) = text.split_once(':').filter(|_| indent_of(line) == 0) else {
            continue;
        };
        let value = without_comment(value).trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "alwaysapply" => applies_always = value.eq_ignore_ascii_case("true"),
            "paths" | "globs" | "applyto" => {
                in_list = value.is_empty();
                let inner = value
                    .strip_prefix('[')
                    .and_then(|value| value.strip_suffix(']'));
                globs.extend(split_list(inner.unwrap_or(value)));
            }
            _ => {}
        }
    }
    if applies_always {
        globs.clear();
    }
    if globs.len() > MAX_FILE_GLOBS || !globs.iter().all(|glob| is_valid(glob)) {
        return Err(UnreadableScope);
    }
    Ok((globs, end + 1))
}

/// Leaves out a comment at the end. It begins with `#` after a space and outside of quotes.
fn without_comment(text: &str) -> &str {
    let mut quote = None;
    let mut before = ' ';
    for (at, own) in text.char_indices() {
        match quote {
            Some(open) if own == open => quote = None,
            Some(_) => {}
            None if own == '#' && before.is_whitespace() => return &text[..at],
            None if matches!(own, '"' | '\'') => quote = Some(own),
            None => {}
        }
        before = own;
    }
    text
}

/// Splits at commas, except for those between braces.
fn split_list(text: &str) -> Vec<String> {
    let mut depth = 0_i32;
    text.split(|character| {
        match character {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        character == ',' && depth == 0
    })
    .map(|entry| entry.trim().trim_matches(['"', '\'']).trim().to_owned())
    .filter(|entry| !entry.is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn file(path: &str, content: &str) -> Arc<SourceFile> {
        Arc::new(crate::fixtures::source(path, content))
    }

    fn read(content: &str) -> RuleFile {
        RuleFile::read("AGENTS.md", "", content).unwrap()
    }

    /// The source of the block that contains `words`.
    fn source(file: &RuleFile, words: &str) -> Source {
        let line = file.lines.iter().position(|line| line.contains(words));
        let line = line.unwrap();
        let all = 0..file.block_count();
        file.source_of(&file.blocks_at(&(line..line + 1), &all).unwrap())
    }

    #[test]
    fn rule_files_are_known_by_their_place_and_apply_to_their_folder() {
        for (path, folder) in [
            ("AGENTS.md", Some("")),
            ("apps/web/CLAUDE.md", Some("apps/web")),
            (".claude/CLAUDE.md", Some("")),
            ("web/.claude/CLAUDE.md", Some("web")),
            ("GEMINI.md", Some("")),
            (".cursorrules", Some("")),
            (".claude/rules/deep/api.md", Some("")),
            ("web/.claude/rules/api.md", Some("web")),
            (".cursor/rules/a.mdc", Some("")),
            (".cursor/rules/a.json", None),
            ("my.claude/rules/a.md", None),
            ("my.claude/CLAUDE.md", Some("my.claude")),
            ("web/my.claude/AGENTS.md", Some("web/my.claude")),
            (".github/copilot-instructions.md", Some("")),
            (".github/instructions/deep/a.instructions.md", Some("")),
            (".github/CONTRIBUTING.md", Some("")),
            ("libs/a/CONTRIBUTING.md", Some("libs/a")),
            ("README.md", None),
            ("vendor/tool/AGENTS.md", None),
            ("node_modules/x/CLAUDE.md", None),
        ] {
            assert_eq!(folder_of(path), folder, "{path}");
        }
    }

    #[test]
    fn front_matter_in_every_usual_form_is_read() {
        for (matter, globs) in [
            (
                "paths:\n  - \"src/**\"\n  - 'b/*.ts'\n",
                &["src/**", "b/*.ts"][..],
            ),
            ("paths:\n- src/**\ntitle: x\n", &["src/**"]),
            (
                "globs: src/**/*.{ts,tsx}, b/**\n",
                &["src/**/*.{ts,tsx}", "b/**"],
            ),
            ("applyTo: \"**/*.ts,**/*.py\"\n", &["**/*.ts", "**/*.py"]),
            ("paths: [\"a/**\", b]\n", &["a/**", "b"]),
            ("description: x\nglobs:\nalwaysApply: false\n", &[]),
            ("globs: a/**\nalwaysApply: true\n", &[]),
            ("meta:\n  paths: a/**\n", &[]),
            ("paths: src/** # only the product\n", &["src/**"]),
            (
                "paths: # two\n  - \"src/**\" # one\n  - 'b #1/**'\n  - c#/**\n",
                &["src/**", "b #1/**", "c#/**"],
            ),
            ("paths: [\"a/**\", b] # both\n", &["a/**", "b"]),
            ("globs: a/**\nalwaysApply: true # all\n", &[]),
        ] {
            let text = format!("---\n{matter}---\nBody\n");
            let lines: Vec<&str> = text.lines().collect();
            let (found, start) = front_matter(&lines).unwrap();
            assert_eq!(found, globs, "{matter}");
            assert_eq!(lines[start], "Body");
        }
        assert_eq!(front_matter(&["---", "paths: a"]), Ok((Vec::new(), 0)));
        assert_eq!(
            front_matter(&["---", "paths: 'a['", "---"]),
            Err(UnreadableScope)
        );
    }

    #[test]
    fn what_is_too_much_missing_or_said_twice_is_left_out_and_named() {
        let big = "x".repeat(MAX_FILE_BYTES + 1);
        let found = RuleFiles::find(&[
            file("CLAUDE.md", "Be kind.\n"),
            file("AGENTS.md", "Be kind.\n"),
            file("GEMINI.md", " \n"),
            file("a/AGENTS.md", &big),
            file("b/AGENTS.md", "---\npaths: '{'\n---\nX\n"),
            file("README.md", "Not a rule.\n"),
        ]);
        let paths = |left: &[LeftOut]| -> Vec<String> {
            left.iter().map(|left| left.path.clone()).collect()
        };
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].path, "AGENTS.md");
        assert_eq!(
            paths(&found.left_out),
            ["CLAUDE.md", "a/AGENTS.md", "b/AGENTS.md"]
        );
        let many: Vec<_> = (0..MAX_FILES + 5)
            .map(|number| file(&format!("d{number}/AGENTS.md"), &format!("Rule {number}")))
            .collect();
        let found = RuleFiles::find(&many);
        assert_eq!((found.files.len(), found.left_out.len()), (MAX_FILES, 5));
        assert!(RuleFiles::find(&[]).files.is_empty());
    }

    #[test]
    fn imports_are_followed_only_inside_the_repository() {
        let found = RuleFiles::find(&[
            file(
                "web/CLAUDE.md",
                "@../docs/style.md\nSee @more.md and @~/own.md, @../../../etc/x.md, @gone.md\n\
                 ```\n@example.md\n```\nWrite to @someone and `@code.md`.\n",
            ),
            file("docs/style.md", "Style.\n@../web/CLAUDE.md\n"),
            file("web/more.md", "More.\n"),
            file("web/example.md", "No.\n"),
            file("web/code.md", "No.\n"),
        ]);
        let read: Vec<_> = found.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(read, ["web/CLAUDE.md", "docs/style.md", "web/more.md"]);
        assert!(found.files.iter().all(|file| file.folder == "web"));
        let left: Vec<_> = found
            .left_out
            .iter()
            .map(|left| left.path.as_str())
            .collect();
        assert_eq!(left, ["~/own.md", "../../../etc/x.md", "web/gone.md"]);
    }

    const TEXT: &str = "# Code\n\nNever:\n\n- use eval\n  in any file\n- log tokens\n\n\
                        ## Style\n\nWrite short names.\n";

    #[test]
    fn a_rule_is_found_again_when_it_moves_and_not_when_its_meaning_changes() {
        let before = read(TEXT);
        let eval = source(&before, "use eval");
        assert_eq!(before.find(&eval), Some((5, 6)));
        // Moved, wrapped differently, and with new neighbors.
        let moved = TEXT
            .replace("# Code\n", "Intro.\n\n# Code\n")
            .replace("eval\n  in any", "eval in\n  any")
            .replace("- log tokens", "- log tokens or keys\n- new");
        assert_eq!(read(&moved).find(&eval), Some((7, 8)));
        for changed in [
            TEXT.replace("use eval", "use exec"),
            TEXT.replace("any file", "any file, except tests"),
            TEXT.replace("Never:", "Always:"),
            TEXT.replace("# Code", "# Old code"),
            TEXT.replace("- use eval\n  in any file\n", ""),
            format!("---\npaths: web/**\n---\n{TEXT}"),
        ] {
            assert_eq!(read(&changed).find(&eval), None, "{changed}");
        }
        assert_ne!(
            before.digest(),
            read(&TEXT.replace("short", "long")).digest()
        );
        assert_eq!(before.find(&[]), None);
    }

    #[test]
    fn only_blocks_that_say_something_else_have_changed() {
        let before = [read("# Code\n\nAlways:\n\n1. Use `==`.\n2. Log errors.\n")];
        let changed = |text: &str| -> Vec<String> {
            let file = read(text);
            let ids: Vec<&str> = file.changed_since(&before).collect();
            let blocks = file.blocks.iter();
            let changed = blocks.filter(|block| ids.contains(&block.id.as_str()));
            changed
                .map(|block| file.lines[block.lines.start].clone())
                .collect()
        };
        for same in [
            "# Code\n\n**Always**:\n\n1. Log errors\n2. use ==\n",
            "# Code\n\nAlways:\n\n- Use\n  `==`.\n",
        ] {
            assert_eq!(changed(same), [""; 0], "{same}");
        }
        assert_eq!(
            changed("# Code\n\nAlways:\n\n1. Use `===`.\n2. Log errors.\n3. Test.\n"),
            ["1. Use `===`.", "3. Test."]
        );
        let all = changed("# Code\n\nNever:\n\n1. Use `==`.\n2. Log errors.\n");
        assert_eq!(all, ["Never:", "1. Use `==`.", "2. Log errors."]);
    }

    /// Every stored rule is found by these names, so another one would ask about all of them again.
    #[test]
    fn the_names_of_paragraphs_stay_as_they_are_stored() {
        let log = source(&read(TEXT), "log tokens");
        assert_eq!(log, ["8da57b67e19aeb0d218a377f"]);
        let web = RuleFile::read(
            "web/AGENTS.md",
            "web",
            "---\npaths: src/**\n---\nUse tabs.\n",
        );
        assert_eq!(source(&web.unwrap(), "tabs"), ["08825527ca9f6a50ff7e974f"]);
    }

    #[test]
    fn a_guide_applies_to_the_chosen_files_and_what_the_team_says_itself_is_not_read_twice() {
        let guide = |name: &str, patterns: &[&str], text: &str| Guide {
            name: name.into(),
            patterns: patterns.iter().map(|own| (*own).to_owned()).collect(),
            text: text.into(),
        };
        let mut found = RuleFiles::find(&[file("AGENTS.md", "Be kind.\n")]);
        let matter = "---\npaths: lib/**\n---\nBe brief.\n";
        found.add_guides(vec![
            guide("a/b:docs/one.md", &["src/**"], matter),
            guide("a/b:docs/two.md", &[], matter),
            guide("a/b:same.md", &[], "Be kind.\n"),
            guide("a/b:big.md", &[], &"x".repeat(MAX_FILE_BYTES + 1)),
            guide("a/b:empty.md", &[], " \n"),
        ]);
        let scopes: Vec<_> = found.guides.iter().map(|own| own.scope(vec![])).collect();
        assert_eq!(scopes[0].file_globs, ["src/**"]);
        assert_eq!(scopes[1].file_globs, ["lib/**"]);
        assert!(scopes.iter().all(|scope| scope.folder.is_empty()));
        let left: Vec<_> = found.left_out.iter().map(|own| own.path.as_str()).collect();
        assert_eq!(left, ["a/b:same.md", "a/b:big.md", "a/b:empty.md"]);
        assert_eq!((found.files.len(), found.blocks().count()), (1, 3));
    }

    #[test]
    fn nested_items_depend_on_the_item_above_them() {
        let text = "- In tests:\n  - sleep\n- Elsewhere\n  - wait\n";
        let file = read(text);
        let wait = source(&file, "wait");
        assert!(file.find(&wait).is_some());
        assert_eq!(read(&text.replace("Elsewhere", "Never")).find(&wait), None);
        assert!(
            read(&text.replace("In tests", "In code"))
                .find(&wait)
                .is_some()
        );
    }

    #[test]
    fn secrets_are_hidden_before_anything_else_sees_them() {
        let secret = format!("ghp_{}", "a1".repeat(20));
        let file = read(&format!("Use {secret} to deploy.\n"));
        assert!(!file.lines[0].contains(&secret));
    }

    proptest! {
        /// Whatever the text is, its blocks cover every line with words exactly once, in order.
        #[test]
        fn blocks_cover_the_text(lines in prop::collection::vec("[ ]{0,4}(#|##|-|1\\.|\\||```|a:|b|)( x)?", 0..40)) {
            let file = read(&lines.join("\n"));
            let mut covered = HashSet::new();
            let mut last = 0;
            for block in &file.blocks {
                prop_assert!(block.lines.start >= last && !block.lines.is_empty());
                last = block.lines.end;
                covered.extend(block.lines.clone());
                prop_assert!(file.find(std::slice::from_ref(&block.id)).is_some());
            }
            for (index, line) in file.lines.iter().enumerate() {
                prop_assert!(line.trim().is_empty() || covered.contains(&index));
            }
        }
    }
}

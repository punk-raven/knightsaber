//! Takes rule files apart into single rules. A model proposes them, and only those whose quote
//! really stands in the file are kept.

use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;

use knightsaber_llm::{CallId, GatewayKind, LlmError, Usage};
use schemars::JsonSchema;
use serde::Deserialize;

use super::call::{Asker, Step};
use super::claim::{Claim, Kind, Topic};
use super::rule_file::{RuleFile, line_numbers};
use super::scope::is_valid;
use crate::redact::{hide_tokens, show_line};

/// Little enough that the list of rules fits into one answer.
const MAX_CHUNK_CHARS: usize = 6_000;
const MAX_CLAIMS: usize = 60;
const MIN_QUOTE_CHARS: usize = 8;
const MAX_QUOTE_CHARS: usize = 600;
const MAX_TEXT_CHARS: usize = 240;
const MAX_NAME_CHARS: usize = 60;
const MAX_GLOBS: usize = 8;

/// Whole blocks of one rule file.
#[derive(Debug, Clone)]
pub(super) struct Section<'a> {
    file: &'a RuleFile,
    blocks: Range<usize>,
    /// Blocks that no earlier reading has seen. The others only give context.
    new: HashSet<usize>,
}

/// Collects the parts of the files with blocks that are not in `known`, in groups that fit into one
/// request.
pub(super) fn chunks<'a>(files: &'a [RuleFile], known: &HashSet<String>) -> Vec<Vec<Section<'a>>> {
    let mut chunks = Vec::new();
    let mut chunk = Vec::new();
    let mut size = 0;
    for section in files.iter().flat_map(|file| sections(file, known)) {
        let own = section.size();
        if size + own > MAX_CHUNK_CHARS && !chunk.is_empty() {
            chunks.push(std::mem::take(&mut chunk));
            size = 0;
        }
        size += own;
        chunk.push(section);
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

fn sections<'a>(file: &'a RuleFile, known: &HashSet<String>) -> Vec<Section<'a>> {
    let mut sections = Vec::new();
    let mut start = 0;
    while start < file.block_count() {
        let mut end = start + 1;
        while end < file.block_count() && size(file, &(start..end + 1)) <= MAX_CHUNK_CHARS {
            end += 1;
        }
        let blocks = start..end;
        let new: HashSet<usize> = blocks
            .clone()
            .filter(|&block| !known.contains(&file.source_of(&(block..block + 1))[0]))
            .collect();
        if !new.is_empty() {
            sections.push(Section { file, blocks, new });
        }
        start = end;
    }
    sections
}

fn size(file: &RuleFile, blocks: &Range<usize>) -> usize {
    let lines = &file.lines()[file.lines_of(blocks)];
    lines.iter().map(|line| line.len() + 1).sum()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Rules {
    rules: Vec<Proposal>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Proposal {
    file: usize,
    quote: String,
    rule: String,
    question: String,
    topic: Topic,
    applies_to: Vec<String>,
    kind: ProposedKind,
    enforced_by: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ProposedKind {
    Review,
    Workflow,
    Enforced,
    Vague,
}

#[derive(Debug, Default)]
pub(super) struct Extracted {
    pub claims: Vec<Claim>,
    pub usage: Usage,
    pub gateway: Option<GatewayKind>,
    pub call: Option<CallId>,
}

pub(super) async fn extract(
    asker: Asker<'_>,
    sections: &[Section<'_>],
    overview: &str,
) -> Result<Extracted, LlmError> {
    let mut user = format!("Overview of the repository:\n{overview}\nFiles with rules:\n");
    for (number, section) in (1..).zip(sections) {
        let _ = writeln!(user, "\n{number}. {}", show_line(&section.file.path));
        let lines = section.file.lines_of(&section.blocks);
        for (line, text) in (lines.start + 1..).zip(&section.file.lines()[lines]) {
            let _ = writeln!(user, "{line:>5} {text}");
        }
    }
    let answer = asker.ask::<Rules>(Step::Extract, &user).await?;
    let mut claims: Vec<Claim> = Vec::new();
    for proposal in answer.output.rules.into_iter().take(MAX_CLAIMS) {
        let section = proposal.file.checked_sub(1).and_then(|at| sections.get(at));
        let claim = section.and_then(|section| section.claim(proposal));
        if let Some(claim) = claim
            && !claims.iter().any(|earlier| earlier.text == claim.text)
        {
            claims.push(claim);
        }
    }
    Ok(Extracted {
        claims,
        usage: answer.usage,
        gateway: Some(answer.gateway),
        call: answer.call,
    })
}

impl Section<'_> {
    pub(super) fn path(&self) -> &str {
        &self.file.path
    }

    fn size(&self) -> usize {
        size(self.file, &self.blocks)
    }

    /// The names of the blocks that this section was the first to read.
    pub(super) fn new_blocks(&self) -> impl Iterator<Item = String> {
        let new = self.new.iter();
        new.flat_map(|&block| self.file.source_of(&(block..block + 1)))
    }

    /// Returns `None` for a rule that is not written here or that an earlier reading has seen.
    fn claim(&self, proposal: Proposal) -> Option<Claim> {
        let lines = self.find(&proposal.quote)?;
        let blocks = self.file.blocks_at(&lines, &self.blocks)?;
        if !blocks.clone().any(|block| self.new.contains(&block)) {
            return None;
        }
        let text = tidy(&proposal.rule, MAX_TEXT_CHARS);
        if text.is_empty() {
            return None;
        }
        let question = tidy(&proposal.question, MAX_TEXT_CHARS);
        let kind = match (proposal.kind, proposal.enforced_by) {
            (ProposedKind::Workflow, _) => Kind::Workflow,
            (ProposedKind::Vague, _) => Kind::Vague,
            (ProposedKind::Enforced, Some(name)) if self.names(&name) => {
                Kind::Enforced(tidy(&name, MAX_NAME_CHARS))
            }
            (ProposedKind::Review | ProposedKind::Enforced, _) => Kind::Review,
        };
        // A pattern that cannot be used is dropped. Without the others, the rule would hold for
        // more files than the text says, so then the whole rule is too vague to use.
        let globs: Vec<String> = proposal
            .applies_to
            .iter()
            .map(|glob| glob.trim().to_owned())
            .filter(|glob| is_valid(glob))
            .take(MAX_GLOBS)
            .collect();
        let lost_scope = globs.is_empty() && !proposal.applies_to.is_empty();
        Some(Claim {
            path: self.file.path.clone(),
            lines: line_numbers(&lines),
            source: self.file.source_of(&blocks),
            quote: words(&proposal.quote),
            question: if question.is_empty() {
                format!("Does this hold: {text}")
            } else {
                question
            },
            text,
            topic: proposal.topic,
            kind: if lost_scope && kind == Kind::Review {
                Kind::Vague
            } else {
                kind
            },
            scope: self.file.scope(globs),
        })
    }

    /// The lines that contain the quote, however its words are wrapped.
    fn find(&self, quote: &str) -> Option<Range<usize>> {
        let quote = words(quote);
        if !(MIN_QUOTE_CHARS..=MAX_QUOTE_CHARS).contains(&quote.len()) {
            return None;
        }
        let mut text = String::new();
        let mut starts = Vec::new();
        for line in self.file.lines_of(&self.blocks) {
            starts.push((text.len(), line));
            for word in self.file.lines()[line].split_whitespace() {
                text.push_str(word);
                text.push(' ');
            }
        }
        let start = text.find(&quote)?;
        let line_at = |offset: usize| {
            let after = starts.partition_point(|(start, _)| *start <= offset);
            starts[after - 1].1
        };
        Some(line_at(start)..line_at(start + quote.len() - 1) + 1)
    }

    /// Whether the text really names this tool.
    fn names(&self, tool: &str) -> bool {
        let tool = tool.trim().to_lowercase();
        let lines = &self.file.lines()[self.file.lines_of(&self.blocks)];
        !tool.is_empty() && lines.iter().any(|line| line.to_lowercase().contains(&tool))
    }
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Makes the words of a model fit for one line.
pub(crate) fn tidy(text: &str, max_chars: usize) -> String {
    let text = hide_tokens(&show_line(&words(text))).into_owned();
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut short: String = text.chars().take(max_chars - 3).collect();
    short.truncate(short.trim_end().len());
    short + "..."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> RuleFile {
        RuleFile::read("AGENTS.md", "", text).unwrap()
    }

    fn proposal(quote: &str) -> Proposal {
        Proposal {
            file: 1,
            quote: quote.into(),
            rule: "A rule.".into(),
            question: "Is it?".into(),
            topic: Topic::Other,
            applies_to: Vec::new(),
            kind: ProposedKind::Review,
            enforced_by: None,
        }
    }

    fn only_section<'a>(file: &'a RuleFile, known: &HashSet<String>) -> Section<'a> {
        let mut chunks = chunks(std::slice::from_ref(file), known);
        assert_eq!((chunks.len(), chunks[0].len()), (1, 1));
        chunks.remove(0).remove(0)
    }

    const TEXT: &str = "# Rules\n\n- Handlers call a service,\n  never the database.\n- Use tabs. \
                        Checked by ruff.\n";

    #[test]
    fn a_rule_needs_a_quote_from_the_file_and_gets_its_lines() {
        let file = file(TEXT);
        let section = only_section(&file, &HashSet::new());
        let claim = section.claim(proposal("a service, never  the database."));
        assert_eq!(claim.unwrap().lines, (3, 4));
        assert_eq!(section.claim(proposal("Use tabs.")).unwrap().lines, (5, 5));
        for invented in ["Handlers call the database.", "", "tabs", &"x".repeat(601)] {
            assert_eq!(section.claim(proposal(invented)), None, "{invented}");
        }
    }

    #[test]
    fn only_a_tool_that_the_text_names_enforces_a_rule() {
        let file = file(TEXT);
        let section = only_section(&file, &HashSet::new());
        let by = |tool: Option<&str>| {
            let claim = section.claim(Proposal {
                kind: ProposedKind::Enforced,
                enforced_by: tool.map(Into::into),
                ..proposal("Use tabs.")
            });
            claim.unwrap().kind
        };
        assert_eq!(by(Some("Ruff")), Kind::Enforced("Ruff".into()));
        assert_eq!(by(Some("eslint")), Kind::Review);
        assert_eq!(by(None), Kind::Review);
    }

    #[test]
    fn a_rule_never_applies_to_more_than_was_asked() {
        let file = file(TEXT);
        let section = only_section(&file, &HashSet::new());
        let with = |globs: &[&str]| {
            let claim = section.claim(Proposal {
                applies_to: globs.iter().map(|glob| (*glob).into()).collect(),
                ..proposal("Use tabs.")
            });
            claim.map(|claim| (claim.kind, claim.scope.globs)).unwrap()
        };
        assert_eq!(
            with(&["a[", "src/**"]),
            (Kind::Review, vec!["src/**".into()])
        );
        assert_eq!(with(&["a["]), (Kind::Vague, vec![]));
    }

    #[test]
    fn what_was_read_before_is_not_read_again() {
        let before = file(TEXT);
        let known: HashSet<String> = only_section(&before, &HashSet::new())
            .new_blocks()
            .collect();
        assert!(chunks(std::slice::from_ref(&before), &known).is_empty());
        let after = file(&format!("{TEXT}- Never log tokens.\n"));
        let section = only_section(&after, &known);
        assert_eq!(section.new.len(), 1);
        assert_eq!(section.claim(proposal("Use tabs.")), None);
        assert!(section.claim(proposal("Never log tokens.")).is_some());
    }

    #[test]
    fn long_files_are_split_between_blocks() {
        let rules: Vec<String> = (0..400)
            .map(|number| format!("- Rule {number} {}\n", "word ".repeat(20)))
            .collect();
        let file = file(&rules.concat());
        let chunks = chunks(std::slice::from_ref(&file), &HashSet::new());
        assert!(chunks.len() > 3);
        let mut next = 0;
        for section in chunks.iter().flatten() {
            assert_eq!(section.blocks.start, next);
            assert!(section.size() <= MAX_CHUNK_CHARS);
            next = section.blocks.end;
        }
        assert_eq!(next, 400);
    }

    #[test]
    fn long_words_of_a_model_are_shortened() {
        assert_eq!(tidy(" a\n b ", 10), "a b");
        assert_eq!(tidy(&"é".repeat(20), 10), format!("{}...", "é".repeat(7)));
    }
}

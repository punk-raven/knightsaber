//! Takes rule files apart into single rules. A model proposes them, and only those whose quote
//! really stands in the file are kept.

use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;

use knightsaber_llm::{CallId, GatewayKind, LlmError, Usage};
use schemars::JsonSchema;
use serde::Deserialize;

use super::call::Asker;
use super::claim::{Claim, Kind, Topic};
use super::prompt::EXTRACT;
use super::rationale::{MAX_EXAMPLE_CHARS, MAX_REASON_CHARS, Rationale};
use super::rule_file::{RuleFile, line_numbers};
use super::scope::is_valid;
use crate::batch::in_requests;
use crate::redact::{hide_tokens, show_line};

/// Little enough that the list of rules fits into one answer.
const MAX_CHUNK_CHARS: usize = 6_000;
/// Beyond this, a code example that never ends no longer keeps a part from being cut.
const MAX_UNCUT_CHARS: usize = 4 * MAX_CHUNK_CHARS;
const MAX_CLAIMS: usize = 60;
/// In bytes, because a few characters say more in a script such as Chinese.
const MIN_QUOTE_BYTES: usize = 8;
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
    let sections = files.iter().flat_map(|file| sections(file, known));
    in_requests(sections, [MAX_CHUNK_CHARS], |section| [section.size()])
}

fn sections<'a>(file: &'a RuleFile, known: &HashSet<String>) -> Vec<Section<'a>> {
    let mut sections = Vec::new();
    let mut start = 0;
    while start < file.block_count() {
        let mut end = start + 1;
        while end < file.block_count() && size(file, &(start..end + 1)) <= MAX_CHUNK_CHARS {
            end += 1;
        }
        let end = good_cut(file, start, end);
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

/// Moves the end of a part to a heading if it would not get much shorter, and never into a code
/// example or right behind a heading.
fn good_cut(file: &RuleFile, start: usize, end: usize) -> usize {
    let last = file.block_count();
    if end == last {
        return end;
    }
    let fits = |cut: &usize| !file.is_inside_code(*cut);
    let before = || (start + 1..=end).rev().filter(fits);
    let half = |cut: &usize| size(file, &(start..*cut)) >= MAX_CHUNK_CHARS / 2;
    let at_heading = before()
        .take_while(half)
        .find(|cut| file.is_heading(*cut) && !file.is_heading(*cut - 1));
    let anywhere = || before().find(|cut| !file.is_heading(*cut - 1));
    let later = || {
        let mut later = end + 1..=last;
        later.find(|cut| *cut == last || fits(cut) || size(file, &(start..*cut)) >= MAX_UNCUT_CHARS)
    };
    at_heading.or_else(anywhere).or_else(later).unwrap_or(end)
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
    // An own version of the prompt can be older than these, so they explain themselves.
    /// Why the rule exists, copied exactly from its file, or null when the file does not say it.
    reason: Option<String>,
    /// Code that breaks the rule, copied exactly from its file, or null when the file shows none.
    bad_example: Option<String>,
    /// Code that keeps to the rule, copied exactly from its file, or null when the file shows none.
    good_example: Option<String>,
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
        let mut show = |lines: Range<usize>| {
            for (line, text) in (lines.start + 1..).zip(&section.file.lines()[lines]) {
                let _ = writeln!(user, "{line:>5} {text}");
            }
        };
        // Without the headings, nobody could tell what a later part of a file is about.
        let above = section.file.above(section.blocks.start);
        above.iter().cloned().for_each(&mut show);
        show(section.file.lines_of(&section.blocks));
    }
    let answer = asker.ask::<Rules>(&EXTRACT, &user).await?;
    let mut claims: Vec<Claim> = Vec::new();
    let mut proposals = answer.output.rules;
    proposals.truncate(MAX_CLAIMS);
    let quotes = proposals.iter().map(|own| (own.file, words(&own.quote)));
    let quotes: Vec<_> = quotes.collect();
    for (at, proposal) in proposals.into_iter().enumerate() {
        let count = |own: &[_]| own.iter().filter(|own| **own == quotes[at]).count();
        let turn = Turn {
            before: count(&quotes[..at]),
            all: count(&quotes),
        };
        let section = proposal.file.checked_sub(1).and_then(|at| sections.get(at));
        let claim = section.and_then(|section| section.claim(proposal, turn));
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

/// Tells rules with the same quote apart. They come in the order of the file.
#[derive(Clone, Copy)]
struct Turn {
    /// How many rules with this quote came before.
    before: usize,
    all: usize,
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
    fn claim(&self, proposal: Proposal, turn: Turn) -> Option<Claim> {
        let (lines, blocks) = self.find(&proposal.quote, turn)?;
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
        let rationale = self.rationale(
            &proposal.quote,
            [proposal.reason, proposal.bad_example, proposal.good_example],
        );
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
            rationale,
        })
    }

    /// Keeps what really stands in the file and says more than the quote.
    fn rationale(&self, quote: &str, [reason, bad, good]: [Option<String>; 3]) -> Rationale {
        let quote = words(quote);
        let reason = reason.filter(|reason| words(reason) != quote);
        let mut rationale = Rationale {
            reason: self.copied(reason, MAX_REASON_CHARS),
            bad_example: self.copied(bad, MAX_EXAMPLE_CHARS),
            good_example: self.copied(good, MAX_EXAMPLE_CHARS),
        };
        if rationale.bad_example == rationale.good_example {
            rationale.bad_example = None;
            rationale.good_example = None;
        }
        rationale
    }

    /// Returns the text as the file has it, with its lines when it is made of whole ones.
    fn copied(&self, text: Option<String>, max_chars: usize) -> Option<String> {
        let fits = |text: &String| text.chars().count() <= max_chars;
        let text = Some(words(&text?)).filter(fits)?;
        let lines = self.places_of(&text).into_iter().next()?;
        let whole = self.file.lines()[lines].join("\n");
        let is_whole = fits(&whole) && words(&whole) == text;
        Some(if is_whole { whole } else { text })
    }

    /// The lines and blocks of the quote. When it stands in more places than there are rules with
    /// it, the new places count first. `None` when this one was read before.
    fn find(&self, quote: &str, turn: Turn) -> Option<(Range<usize>, Range<usize>)> {
        let quote = words(quote);
        if quote.chars().count() > MAX_QUOTE_CHARS {
            return None;
        }
        let places = self.places_of(&quote).into_iter().filter_map(|lines| {
            let blocks = self.file.blocks_at(&lines, &self.blocks)?;
            let is_new = blocks.clone().any(|block| self.new.contains(&block));
            Some((is_new, lines, blocks))
        });
        let mut places: Vec<_> = places.collect();
        places.sort_by_key(|(is_new, ..)| !is_new);
        places.truncate(turn.all);
        places.sort_by_key(|(_, lines, _)| lines.start);
        // One sentence can also hold several rules.
        let at = turn.before.min(places.len().checked_sub(1)?);
        let (is_new, lines, blocks) = places.swap_remove(at);
        is_new.then_some((lines, blocks))
    }

    /// The lines of each place that has these words, however they are wrapped. They come with single
    /// spaces between them.
    fn places_of(&self, quote: &str) -> Vec<Range<usize>> {
        if quote.len() < MIN_QUOTE_BYTES {
            return Vec::new();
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
        let line_at = |offset: usize| {
            let after = starts.partition_point(|(start, _)| *start <= offset);
            starts[after - 1].1
        };
        let places = text.match_indices(quote);
        let places = places.map(|(at, _)| line_at(at)..line_at(at + quote.len() - 1) + 1);
        let mut places: Vec<_> = places.collect();
        places.dedup();
        places
    }

    /// Whether the text really names this tool.
    fn names(&self, tool: &str) -> bool {
        let tool = tool.trim().to_lowercase();
        let lines = &self.file.lines()[self.file.lines_of(&self.blocks)];
        !tool.is_empty() && lines.iter().any(|line| line.to_lowercase().contains(&tool))
    }
}

pub(super) fn words(text: &str) -> String {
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
            reason: None,
            bad_example: None,
            good_example: None,
        }
    }

    fn claim_of(section: &Section<'_>, proposal: Proposal) -> Option<Claim> {
        let turn = Turn { before: 0, all: 1 };
        section.claim(proposal, turn)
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
        let claim = claim_of(&section, proposal("a service, never  the database."));
        assert_eq!(claim.unwrap().lines, (3, 4));
        assert_eq!(
            claim_of(&section, proposal("Use tabs.")).unwrap().lines,
            (5, 5)
        );
        for invented in ["Handlers call the database.", "", "tabs", &"x".repeat(601)] {
            assert_eq!(claim_of(&section, proposal(invented)), None, "{invented}");
        }
    }

    #[test]
    fn a_reason_and_examples_are_kept_only_as_the_file_states_them() {
        let text = "- Handlers call a service, because tests\n  replace it.\n\n```python\nif paid:\n    \
                    db.get()\n```\n\nBetter is `service.get()`.\n";
        let file = file(text);
        let section = only_section(&file, &HashSet::new());
        let quote = "Handlers call a service, because tests replace it.";
        let with = |[reason, bad, good]: [&str; 3]| {
            let claim = claim_of(
                &section,
                Proposal {
                    reason: Some(reason.into()),
                    bad_example: Some(bad.into()),
                    good_example: Some(good.into()),
                    ..proposal(quote)
                },
            );
            let own = claim.unwrap().rationale;
            [own.reason, own.bad_example, own.good_example]
        };
        assert_eq!(
            with([
                "because tests replace it.",
                "if paid: db.get()",
                "service.get()"
            ]),
            [
                "because tests replace it.",
                "if paid:\n    db.get()",
                "service.get()"
            ]
            .map(|text| Some(text.to_owned()))
        );
        // Invented, empty, the rule once more, and one example for both.
        let invented = "Databases are slow.";
        assert_eq!(with([invented, "db.delete()", ""]), [None, None, None]);
        assert_eq!(with([quote, "db.get()", "db.get()"]), [None, None, None]);
        assert_eq!(
            claim_of(&section, proposal(quote)).unwrap().rationale,
            Rationale::default()
        );
    }

    #[test]
    fn a_reason_or_example_that_is_too_long_is_left_out() {
        let long = "é".repeat(MAX_REASON_CHARS);
        let file = file(&format!("- Use tabs.\n- {long}é\n"));
        let section = only_section(&file, &HashSet::new());
        let with = |reason: String| {
            let reason = Some(reason);
            let claim = claim_of(
                &section,
                Proposal {
                    reason,
                    ..proposal("Use tabs.")
                },
            );
            claim.unwrap().rationale.reason
        };
        assert_eq!(with(long.clone()), Some(long.clone()));
        assert_eq!(with(long + "é"), None);
    }

    #[test]
    fn a_long_rule_counts_in_every_script() {
        for letter in ["e", "\u{e9}", "\u{8a9e}"] {
            let longest = letter.repeat(MAX_QUOTE_CHARS);
            let file = file(&format!("- {longest}{letter}\n"));
            let section = only_section(&file, &HashSet::new());
            assert!(claim_of(&section, proposal(&longest)).is_some(), "{letter}");
            let longer = longest + letter;
            assert!(claim_of(&section, proposal(&longer)).is_none(), "{letter}");
        }
    }

    #[test]
    fn only_a_tool_that_the_text_names_enforces_a_rule() {
        let file = file(TEXT);
        let section = only_section(&file, &HashSet::new());
        let by = |tool: Option<&str>| {
            let claim = claim_of(
                &section,
                Proposal {
                    kind: ProposedKind::Enforced,
                    enforced_by: tool.map(Into::into),
                    ..proposal("Use tabs.")
                },
            );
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
            let claim = claim_of(
                &section,
                Proposal {
                    applies_to: globs.iter().map(|glob| (*glob).into()).collect(),
                    ..proposal("Use tabs.")
                },
            );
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
        assert_eq!(claim_of(&section, proposal("Use tabs.")), None);
        assert!(claim_of(&section, proposal("Never log tokens.")).is_some());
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

    /// The text of every part that a model reads, as the lines of the file.
    fn parts(file: &RuleFile) -> Vec<Range<usize>> {
        let chunks = chunks(std::slice::from_ref(file), &HashSet::new());
        let sections = chunks.iter().flatten();
        sections
            .map(|section| file.lines_of(&section.blocks))
            .collect()
    }

    #[test]
    fn long_files_are_split_at_their_headings() {
        let sentence = "Write short names for things that live shortly.\n\n".repeat(40);
        let text: String = (0..12)
            .map(|number| format!("## Topic {number}\n\n{sentence}"))
            .collect();
        let file = file(&format!("# Guide\n\n{text}"));
        let parts = parts(&file);
        assert!(parts.len() > 3);
        for part in &parts[1..] {
            let first = &file.lines()[part.start];
            assert!(first.starts_with("## Topic"), "{first}");
        }
    }

    #[test]
    fn no_part_cuts_a_code_example_or_ends_with_a_heading() {
        // The inner fences and the comments look like the end of the example and like headings.
        let code = "# not a heading\n```\ncall(value)\n```\n\n".repeat(60);
        let example = format!("### Example\n\n````md\n{code}````\n\n");
        let text = format!("- Keep functions short.\n{example}").repeat(8);
        let file = file(&text);
        let lines = file.lines();
        let parts = parts(&file);
        assert!(parts.len() > 3);
        for part in &parts {
            let fences = lines[part.clone()].iter();
            let fences = fences.filter(|line| line.starts_with("````")).count();
            assert_eq!(fences % 2, 0, "{part:?}");
            assert_ne!(lines[part.end - 1], "### Example");
        }
    }

    #[test]
    fn a_code_example_that_never_ends_is_still_read_in_parts() {
        let file = file(&format!("````\n{}", "a\n```\nb\n```\n".repeat(9_000)));
        let parts = parts(&file);
        assert!(parts.len() > 2);
        for part in parts {
            let size: usize = file.lines()[part].iter().map(|line| line.len() + 1).sum();
            assert!(size <= MAX_UNCUT_CHARS + 100, "{size}");
        }
    }
}

//! Answers a comment below a finding.
//!
//! A model says what the comment wants and what the code shows. What follows from that is up to the
//! code: a finding is only dropped with a proof that was shown and that a second look accepts, and
//! only the words of the person who is answered can set it aside.

mod check;
pub(crate) mod prompt;
mod shown;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt::Write;

use knightsaber_core::finding::Finding;
use knightsaber_llm::LlmError;

pub(crate) use self::check::MAX_LESSON_CHARS;
use self::check::{Draft, Second, Verdict};
use self::prompt::{ANSWER, DOUBT_ANSWER};
use self::shown::ShownCode;
pub use self::shown::{Proof, hides_secret};
use crate::crew::Crew;
use crate::knowledge::{Background, RuleBook};
use crate::prompt::describe;
use crate::redact::{Syntax, show_line, show_lines};
use crate::related::Codebase;
use crate::review::ChangedFile;

const MAX_OUTPUT_TOKENS: u32 = 8_000;
const MAX_COMMENTS: usize = 10;
const MAX_THREAD_CHARS: usize = 4_000;

/// Who wrote a comment. The models never learn a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    Reviewer,
    /// Who gets the answer.
    Asker,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub by: Speaker,
    pub text: String,
}

/// Everything that an answer is made from.
#[derive(Debug)]
pub struct Talk<'a> {
    /// At the lines where its code is now.
    pub finding: &'a Finding,
    /// The comments below the finding, the oldest first. The last one is answered.
    pub thread: &'a [Said],
    /// The file of the finding in the newest commit.
    pub file: Option<&'a ChangedFile>,
    pub codebase: &'a Codebase,
    pub rules: &'a RuleBook,
    pub background: &'a Background,
    /// What people have taught earlier.
    pub lessons: &'a [String],
}

/// What a comment leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The finding stays, and the reason was asked for.
    Explained,
    /// The finding stays, because the code still shows it.
    Stands,
    Wrong,
    Fixed,
    SetAside,
    Reopened,
    /// The comment needs no answer.
    NotForMe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lesson {
    pub text: String,
    /// The position of an earlier lesson that says the same, counted from 0.
    pub same_as: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub outcome: Outcome,
    /// What the model has to say. It is only text, and can still hold any Markdown.
    pub text: String,
    /// Always there for [`Outcome::Wrong`] and [`Outcome::Fixed`].
    pub proof: Option<Proof>,
    pub lesson: Option<Lesson>,
}

impl Talk<'_> {
    fn newest(&self) -> &str {
        self.thread.last().map_or("", |said| said.text.as_str())
    }

    /// All files by the paths under which they are shown.
    fn contents(&self) -> HashMap<String, &str> {
        let own = self.file.and_then(|file| {
            let content = file.content.as_deref()?;
            Some((show_line(&file.diff.path), content))
        });
        let others = self.codebase.all();
        let others = others.map(|file| (show_line(&file.path), file.content.as_str()));
        others.chain(own).collect()
    }

    /// Writes the finding and the code, for both looks.
    fn describe(&self, code: &ShownCode) -> String {
        let finding = self.finding;
        let mut text = String::new();
        let _ = writeln!(
            text,
            "The finding, about {}:{}-{} ({}, {}):",
            show_line(&finding.path),
            finding.start_line,
            finding.end_line,
            finding.severity,
            finding.category,
        );
        describe(&mut text, finding, self.rules);
        let paths = || [finding.path.as_str()].into_iter();
        let rules = self.rules.for_files(paths());
        if rules.of_team().next().is_some() {
            text.push_str(&crate::prompt::rule_list(&rules));
        }
        let background = self.background.list_for(paths());
        if !background.is_empty() {
            let _ = write!(text, "\nBackground of this repository:\n{background}");
        }
        let _ = write!(text, "\nCode:\n{}", code.as_str());
        text
    }

    /// Writes the newest comments, as many as there is room for.
    fn conversation(&self) -> String {
        let mut room = MAX_THREAD_CHARS;
        let mut shown = Vec::new();
        for said in self.thread.iter().rev().take(MAX_COMMENTS) {
            // Before the cut, which could leave a part of a key that nothing recognizes.
            let text = show_lines(said.text.lines(), Syntax::Text).join("\n");
            let text: String = text.chars().take(room).collect();
            room -= text.chars().count();
            let by = match said.by {
                Speaker::Reviewer => "you",
                Speaker::Asker => "the person",
                Speaker::Other => "somebody else",
            };
            let title = if shown.is_empty() {
                "Newest comment"
            } else {
                "Comment"
            };
            let mut entry = format!("{title}, by {by}:\n");
            // Quoted, so that no line of it can pass for something else.
            for line in text.lines() {
                let _ = writeln!(entry, "> {line}");
            }
            shown.push(entry);
            if room == 0 {
                break;
            }
        }
        shown.reverse();
        shown.join("\n")
    }
}

/// Returns the answer to the newest comment.
pub async fn answer(crew: &Crew, talk: &Talk<'_>) -> Result<Answer, LlmError> {
    let code = ShownCode::new(talk).await;
    let about = talk.describe(&code);
    let mut user = format!("{about}\nConversation:\n{}", talk.conversation());
    if !talk.lessons.is_empty() {
        user.push_str("\nEarlier lessons:\n");
        for (number, lesson) in (1..).zip(talk.lessons) {
            let _ = writeln!(user, "{number}. {}", show_line(lesson));
        }
    }
    let draft: Draft = crew.ask(&ANSWER, &user, MAX_OUTPUT_TOKENS).await?.output;
    let mut answer = draft.weigh(talk, &code);
    let claim = match answer.outcome {
        Outcome::Wrong => "The finding was wrong. The problem cannot happen.",
        Outcome::Fixed => "The problem was there and is fixed now.",
        _ => return Ok(answer),
    };
    let Some(proof) = &answer.proof else {
        return Ok(answer.doubted(None));
    };
    let mut user =
        format!("{about}\nThe claim:\n{claim}\n\nLines that are said to prove it, from ");
    let _ = writeln!(user, "{}:{}:", proof.path, proof.line);
    for line in proof.code.lines() {
        let _ = writeln!(user, "> {line}");
    }
    let second = crew.ask(&DOUBT_ANSWER, &user, MAX_OUTPUT_TOKENS).await?;
    let second: Second = second.output;
    if second.verdict != Verdict::Holds || code.find(&second.proof, talk).is_none() {
        answer = answer.doubted(Some(&second.reason));
    }
    Ok(answer)
}

impl Answer {
    /// The finding stays after all, and the text that said otherwise goes.
    fn doubted(self, reason: Option<&str>) -> Self {
        let mut text = "I looked at the code again and could not prove this from it.".to_owned();
        if let Some(reason) = reason.map(str::trim).filter(|reason| !reason.is_empty()) {
            let _ = write!(text, " {}", check::shorten(reason));
        }
        Self {
            outcome: Outcome::Stands,
            text,
            proof: None,
            lesson: self.lesson,
        }
    }
}

/// Leaves out the lines of a comment that quote somebody else, and code.
#[must_use]
pub fn own_words(comment: &str) -> String {
    // The marks that opened the block of code around a line.
    let mut open: Option<&str> = None;
    let own = comment.lines().filter(|line| {
        let line = line.trim_start();
        let Some((marks, rest)) = fence(line) else {
            return open.is_none() && !line.starts_with('>');
        };
        match open {
            Some(first) if marks.starts_with(first) && rest.trim().is_empty() => open = None,
            Some(_) => {}
            None => open = Some(marks),
        }
        false
    });
    own.collect::<Vec<_>>().join("\n")
}

/// The marks that begin or end a block of code, and what follows them.
fn fence(line: &str) -> Option<(&str, &str)> {
    let mark = line.chars().next().filter(|mark| "`~".contains(*mark))?;
    let rest = line.trim_start_matches(mark);
    let marks = &line[..line.len() - rest.len()];
    // With another backtick behind them, they are code within the line.
    (marks.len() >= 3 && !(mark == '`' && rest.contains(mark))).then_some((marks, rest))
}

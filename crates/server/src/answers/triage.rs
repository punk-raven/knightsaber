//! What a comment asks for, as far as no model is needed to tell.

use knightsaber_engine::answer::own_words;
use knightsaber_github::{CodeComment, CommentId};

use super::text::answered_by;

/// Wishes that are clear without a model. They are only taken from the beginning of a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    SetAside,
    Reopen,
    SaysFixed,
}

impl Command {
    /// Reads the first sentence, without what the comment quotes. A question is never a command.
    pub fn read(comment: &str) -> Option<Self> {
        let words = own_words(comment).replace('\u{2019}', "'").to_lowercase();
        let first = words.lines().find(|line| !line.trim().is_empty())?;
        let (sentence, is_question) = first_sentence(first);
        if is_question {
            return None;
        }
        let sentence = sentence.trim_matches(is_around);
        let starts = |start: &str| {
            let rest = sentence.strip_prefix(start);
            rest.is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        };
        if [
            "won't fix",
            "wont fix",
            "wontfix",
            "we won't fix",
            "i won't fix",
        ]
        .into_iter()
        .any(starts)
        {
            return Some(Self::SetAside);
        }
        if starts("reopen") {
            return Some(Self::Reopen);
        }
        // With more words it can be a fix at another place, which has to be looked at.
        let says_fixed = ["fixed", "done", "fixed now", "fixed it", "resolved"];
        says_fixed.contains(&sentence).then_some(Self::SaysFixed)
    }
}

/// Whether a character only stands around words, such as the marks for bold text.
fn is_around(c: char) -> bool {
    c.is_whitespace() || "*_`\"".contains(c)
}

/// Whether a word ends with a dot because it is short for something, such as `e.g.` or `vs.`.
fn is_abbreviation(word: &str) -> bool {
    let Some(word) = word.strip_suffix('.') else {
        return false;
    };
    let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    ["approx", "cf", "etc", "incl", "resp", "vs"].contains(&word)
        || word.contains('.')
            && word
                .split('.')
                .all(|own| own.len() == 1 && own.chars().all(char::is_alphabetic))
}

/// Returns the first sentence without its end, and whether it is a question. A dot inside a word is
/// not an end, as in `2.0` or `guard.py`, and neither is anything inside a link.
fn first_sentence(line: &str) -> (&str, bool) {
    let mut start = 0;
    for word in line.split_inclusive(char::is_whitespace) {
        let bare = word.trim_end_matches(|c: char| is_around(c) || c == ')');
        let without_end = bare.trim_end_matches(['.', '!', '?']).len();
        let end = match bare.find(['!', '?']) {
            Some(mark) if !bare.contains("://") => mark.min(without_end),
            _ => without_end,
        };
        if end < bare.len() && !is_abbreviation(bare) {
            return (&line[..start + end], bare[end..].contains('?'));
        }
        start += word.len();
    }
    (line, false)
}

/// The slug of our own App, by which its comments are recognized.
#[derive(Debug, Clone, Copy)]
pub(super) struct Us<'a>(pub &'a str);

impl Us<'_> {
    /// Another App can quote our markers, so the name counts too.
    pub fn wrote(self, comment: &CodeComment) -> bool {
        let name = comment.author.strip_suffix("[bot]");
        comment.is_bot && name.is_some_and(|name| name.eq_ignore_ascii_case(self.0))
    }

    fn is_named_in(self, text: &str) -> bool {
        let text = own_words(text).to_lowercase();
        let name = format!("@{}", self.0.to_lowercase());
        text.match_indices(&name).any(|(at, _)| {
            let next = text[at + name.len()..].chars().next();
            next.is_none_or(|next| !next.is_ascii_alphanumeric() && next != '-')
        })
    }

    /// Whether the comment talks to us: it follows a text of ours, or it names us. What the same
    /// person wrote in between does not count.
    pub fn is_addressed(self, thread: &[CodeComment], at: usize) -> bool {
        let Some(comment) = thread.get(at) else {
            return false;
        };
        let mut before = thread[..at].iter().rev();
        let before = before.find(|other| other.author != comment.author);
        self.is_named_in(&comment.body) || before.is_some_and(|before| self.wrote(before))
    }

    /// Whether one of our answers covers this comment already.
    pub fn has_answered(self, thread: &[CodeComment], comment: CommentId) -> bool {
        let own = thread.iter().filter(|other| self.wrote(other));
        own.filter_map(|own| answered_by(&own.body))
            .any(|newest| newest.0 >= comment.0)
    }
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::*;

    const US: Us<'_> = Us("knightsaber");

    fn comment(id: i64, author: &str, body: &str) -> CodeComment {
        CodeComment {
            id: CommentId(id),
            first: CommentId(1),
            path: "src/till.py".into(),
            author: author.into(),
            is_bot: author.ends_with("[bot]"),
            body: body.into(),
            created_at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn only_the_beginning_of_a_comment_is_a_command() {
        for (text, command) in [
            ("won't fix", Some(Command::SetAside)),
            (
                "Won\u{2019}t fix: it runs once a month.",
                Some(Command::SetAside),
            ),
            ("**WONTFIX**", Some(Command::SetAside)),
            (
                "> Divides by zero\n\nWe won't fix this. Sorry!",
                Some(Command::SetAside),
            ),
            ("Reopen, please", Some(Command::Reopen)),
            ("Fixed!", Some(Command::SaysFixed)),
            ("done", Some(Command::SaysFixed)),
            ("Won't fix in 2.0, see guard.py.", Some(Command::SetAside)),
            ("Won't fix... It runs once.", Some(Command::SetAside)),
            (
                "Won't fix, see https://example.com/list?page=2",
                Some(Command::SetAside),
            ),
            ("Reopen for 2.0.", Some(Command::Reopen)),
            ("**Fixed.** Thanks!", Some(Command::SaysFixed)),
            ("won't fix?", None),
            ("**Won't fix?**", None),
            ("Won't fix?!", None),
            ("Won't fix in 2.0?", None),
            ("Won't fix in guard.py? It fails.", None),
            ("Reopen for v1.2?", None),
            ("Won't fix, e.g. in 2.0?", None),
            ("Won't fix (i.e. never)?", None),
            ("Won't fix, e.g. in 2.0. OK?", Some(Command::SetAside)),
            ("Would you say won't fix here?", None),
            ("> won't fix", None),
            ("```\nwon't fix\n```", None),
            ("I think it is fine. won't fix", None),
            ("won't fixate", None),
            ("Fixed in the caller, see guard.py", None),
            ("Reopened the file", None),
            ("", None),
        ] {
            assert_eq!(Command::read(text), command, "{text:?}");
        }
    }

    #[test]
    fn a_talk_between_people_is_left_alone() {
        let ours = || comment(1, "knightsaber[bot]", "A finding");
        let thread = [
            ours(),
            comment(2, "dana", "Is this true?"),
            comment(3, "dana", "I doubt it."),
            comment(4, "kim", "I think so."),
            comment(5, "dana", "@Knightsaber what do you say?"),
            comment(6, "kim", "@knightsaber-old is another one"),
        ];
        let addressed: Vec<_> = (1..=6).map(|at| US.is_addressed(&thread, at)).collect();
        assert_eq!(addressed, [true, true, false, true, false, false]);
    }

    #[test]
    fn only_our_own_answers_count() {
        let body = super::super::text::with_marker("Text", Some(CommentId(7)));
        let has = |author: &str, id| {
            let thread = [comment(9, author, &body)];
            US.has_answered(&thread, CommentId(id))
        };
        assert!(has("knightsaber[bot]", 7) && has("knightsaber[bot]", 5));
        assert!(!has("knightsaber[bot]", 8));
        assert!(!has("other[bot]", 7) && !has("knightsaber", 7));
    }
}

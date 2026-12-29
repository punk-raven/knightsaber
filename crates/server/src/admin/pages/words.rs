//! How numbers, times and untrusted text read on the Reviews and Logs pages.

use std::borrow::Cow;

use knightsaber_llm::CallProblem;

use super::upper_first;
use crate::runs::{Pause, Run, RunResult, Spent, Weight};

/// Stands where a value is not known, which is not the same as none.
pub(super) const NOT_REPORTED: &str = "Not reported";

/// Writes a number with commas, like `61,200`.
pub(super) fn number(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        text.push('-');
    }
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub(super) fn known(value: Option<i64>) -> String {
    value.map_or_else(|| NOT_REPORTED.to_owned(), number)
}

/// Writes a duration in one or two units, like `1 min 31 s`.
pub(super) fn took(ms: i64) -> String {
    if ms < 1_000 {
        return "under 1 s".to_owned();
    }
    let seconds = ms.saturating_add(500) / 1_000;
    let (hours, minutes) = (seconds / 3_600, seconds / 60 % 60);
    let (first, second) = match (hours, minutes) {
        (0, 0) => return format!("{seconds} s"),
        (0, _) => ((minutes, "min"), (seconds % 60, "s")),
        _ => ((hours, "h"), (minutes, "min")),
    };
    let mut text = format!("{} {}", first.0, first.1);
    if second.0 > 0 {
        text.push_str(&format!(" {} {}", second.0, second.1));
    }
    text
}

/// The price of one call, which is often far below a cent.
pub(super) fn small_dollars(usd: f64) -> String {
    match usd {
        ..=0.0 => "$0.00".to_owned(),
        ..0.0005 => "under $0.001".to_owned(),
        ..0.1 => format!("${usd:.3}"),
        _ => format!("${usd:.2}"),
    }
}

/// The same for a price that is not exact.
pub(super) fn about_dollars(usd: f64) -> String {
    let price = small_dollars(usd);
    if price.starts_with("under") {
        price
    } else {
        format!("about {price}")
    }
}

/// Characters that change the order of the text around them or cannot be seen. Someone can use them
/// to make code or a title look like something else.
pub(super) fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
    ) || (c.is_control() && c != '\t' && c != '\n')
}

/// Makes untrusted text safe to look at: no hidden characters, and not endless.
pub(super) fn plain(text: &str, max_chars: usize) -> Cow<'_, str> {
    let end = text.char_indices().nth(max_chars).map(|(end, _)| end);
    let shown = end.map_or(text, |end| &text[..end]);
    if end.is_none() && !shown.contains(is_deceptive) {
        return Cow::Borrowed(text);
    }
    let mut clean = shown.replace(is_deceptive, "\u{fffd}");
    if end.is_some() {
        clean.push_str("...");
    }
    Cow::Owned(clean)
}

const MAX_NAME_CHARS: usize = 300;
const MAX_TEXT_CHARS: usize = 8_000;
/// Git allows no longer path.
const MAX_PATH_CHARS: usize = 4_096;

/// For titles, branches, people and paths.
pub(super) fn name(text: &str) -> Cow<'_, str> {
    plain(text, MAX_NAME_CHARS)
}

/// For a path that must not be cut, because someone copies it or it has to be the only one.
pub(super) fn whole_path(text: &str) -> Cow<'_, str> {
    plain(text, MAX_PATH_CHARS)
}

pub(super) fn prose(text: &str) -> Cow<'_, str> {
    plain(text, MAX_TEXT_CHARS)
}

pub(super) fn weight(weight: Weight) -> &'static str {
    match weight {
        Weight::MustFix => "Must fix",
        Weight::ShouldFix => "Should fix",
        Weight::Minor => "Minor",
    }
}

/// Ends a sentence that begins with "the first answer" or stands alone.
pub(super) fn problem(problem: CallProblem) -> &'static str {
    match problem {
        CallProblem::CutOff => "the answer was cut off",
        CallProblem::TooLong => "the prompt was too long for the model",
        CallProblem::Declined => "the model declined",
        CallProblem::BadAnswer => "the answer could not be read",
        CallProblem::NothingFound => "the answer led nowhere",
        CallProblem::RateLimited => "the provider asked to slow down",
        CallProblem::TimedOut => "the provider took too long",
        CallProblem::Unreachable => "the provider could not be reached",
        CallProblem::ProviderError => "the provider had a problem",
        CallProblem::Rejected => "the provider refused the request",
        CallProblem::KeyRefused => "the provider refused the API key",
        CallProblem::ModelUnavailable => "the provider does not offer this model for this key",
        CallProblem::OutOfCredit => "the account at the provider has no credit left",
        CallProblem::SpendingLimit => "a spending limit was reached",
        CallProblem::Accounting => "the cost could not be recorded",
    }
}

pub(super) fn pause(pause: Pause) -> &'static str {
    match pause {
        Pause::Queued => "Waits for its turn",
        Pause::OverLimit => "Waiting for the limit",
        Pause::Skipped => "Nothing new to review",
        Pause::Closed => "The pull request is closed or a draft",
        Pause::Superseded => "A newer commit replaced it",
        Pause::Waiting => "Waits until someone starts it",
        Pause::Cancelled => "Cancelled",
    }
}

/// Stands where the calls of [`Record::OnlyTotals`] would be.
pub(super) const ONLY_TOTALS: &str =
    "There is no record of its single calls, so only the totals are known.";

/// What is known about what a run used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Record {
    Calls,
    /// Its calls were not recorded, for example because it was interrupted in the first one.
    OnlyTotals,
    /// No model was asked.
    Nothing,
}

impl Record {
    pub fn of(spent: &Spent) -> Self {
        if spent.calls > 0 {
            Self::Calls
        } else if spent.cost_usd > 0.0 || spent.input_tokens.is_some() {
            Self::OnlyTotals
        } else {
            Self::Nothing
        }
    }

    /// Shows a value that only recorded calls tell.
    pub fn of_calls(self, value: impl FnOnce() -> String) -> String {
        match self {
            Self::Calls => value(),
            Self::OnlyTotals => NOT_REPORTED.to_owned(),
            Self::Nothing => "-".to_owned(),
        }
    }
}

impl Spent {
    /// Read and written.
    pub(super) fn tokens(&self) -> Option<i64> {
        Some(self.input_tokens? + self.output_tokens?)
    }

    pub(super) fn tokens_text(&self) -> String {
        match Record::of(self) {
            Record::Nothing => "-".to_owned(),
            Record::Calls | Record::OnlyTotals => known(self.tokens()),
        }
    }

    pub(super) fn thinking_text(&self) -> String {
        match self.thinking_tokens {
            Some(tokens) if self.hides_thinking => format!("{} or more", number(tokens)),
            tokens => Record::of(self).of_calls(|| known(tokens)),
        }
    }
}

impl Run {
    /// One sentence on why there is no result, or not a full one.
    pub(super) fn reason(&self) -> Option<Cow<'_, str>> {
        let told = self.error.as_ref().or(self.notes.first());
        match self.result {
            RunResult::Failed | RunResult::Partial => told.map(|text| {
                let text = upper_first(text);
                Cow::Owned(name(&text).into_owned())
            }),
            RunResult::Running | RunResult::Skipped => self.pause.map(|why| pause(why).into()),
            RunResult::Done => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_are_easy_to_read() {
        assert_eq!(
            [0, 999, 1_000, 61_200, 1_234_567, -1_000].map(number),
            ["0", "999", "1,000", "61,200", "1,234,567", "-1,000"]
        );
        assert_eq!(
            [0, 999, 48_000, 59_700, 91_000, 120_000, 5_460_000].map(took),
            [
                "under 1 s",
                "under 1 s",
                "48 s",
                "1 min",
                "1 min 31 s",
                "2 min",
                "1 h 31 min"
            ]
        );
        assert_eq!(
            [-0.0, 0.0001, 0.034, 0.21].map(small_dollars),
            ["$0.00", "under $0.001", "$0.034", "$0.21"]
        );
    }

    #[test]
    fn text_cannot_hide_or_turn_around() {
        assert_eq!(
            plain("a\u{202e}b\u{200b}\0", 9),
            "a\u{fffd}b\u{fffd}\u{fffd}"
        );
        assert_eq!(plain("\u{ad}\u{2028}\u{e0041}", 9), "\u{fffd}".repeat(3));
        assert_eq!(plain("żółw", 3), "żół...");
        assert!(matches!(plain("żółw", 4), Cow::Borrowed("żółw")));
    }
}

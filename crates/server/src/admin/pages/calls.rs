//! The table of calls to models, for a whole review or for one finding.

use knightsaber_llm::CallStep;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::settings::provider_name;
use super::upper_first;
use super::words::{self, NOT_REPORTED};
use crate::runs::{Call, CallShare};
use crate::steps;

/// Names a call like `Verify, part 2`. The part is only told when its step has several.
pub(super) fn call_name(call: &Call, among: &[&Call]) -> String {
    let title = call_title(call);
    match call.part {
        Some(part) if has_parts(call, among) => format!("{title}, part {part}"),
        _ => title,
    }
}

/// The step, or the custom prompt with the name it had then.
fn call_title(call: &Call) -> String {
    let step = steps::name(call.step.0);
    match &call.prompt_name {
        None => step.to_owned(),
        Some(prompt) if call.step.0 == CallStep::Custom => words::name(prompt).into_owned(),
        Some(prompt) => format!("{step}: {}", words::name(prompt)),
    }
}

pub(super) fn has_parts(call: &Call, among: &[&Call]) -> bool {
    let is_same = |other: &&&Call| {
        other.step.0 == call.step.0
            && other.claim == call.claim
            && other.prompt_id == call.prompt_id
    };
    let mut same = among.iter().filter(is_same);
    same.any(|other| other.part > Some(1))
}

/// The tokens of one call. A call that failed on the way has none, which does not mean zero.
pub(super) fn call_tokens(call: &Call, tokens: i64) -> String {
    Used::from(call).tokens(tokens)
}

pub(super) fn call_cost(call: &Call) -> String {
    Used::from(call).cost()
}

/// The numbers of a call, or of the part of it that one provider had.
#[derive(Clone, Copy)]
struct Used {
    input_tokens: i64,
    output_tokens: i64,
    thinking_tokens: Option<i64>,
    cost_usd: f64,
    estimated_usd: f64,
    has_failed: bool,
}

impl From<&Call> for Used {
    fn from(call: &Call) -> Self {
        Self {
            input_tokens: call.input_tokens,
            output_tokens: call.output_tokens,
            thinking_tokens: call.thinking_tokens,
            cost_usd: call.cost_usd,
            estimated_usd: call.estimated_usd,
            has_failed: call.problem.is_some(),
        }
    }
}

impl From<&CallShare> for Used {
    fn from(share: &CallShare) -> Self {
        Self {
            input_tokens: share.input_tokens,
            output_tokens: share.output_tokens,
            thinking_tokens: share.thinking_tokens,
            cost_usd: share.cost_usd,
            estimated_usd: share.estimated_usd,
            has_failed: share.problem.is_some(),
        }
    }
}

impl Used {
    fn tokens(self, tokens: i64) -> String {
        if self.has_failed && self.input_tokens + self.output_tokens == 0 {
            NOT_REPORTED.to_owned()
        } else {
            words::number(tokens)
        }
    }

    fn thinking(self) -> String {
        self.thinking_tokens
            .map_or_else(|| NOT_REPORTED.to_owned(), |tokens| self.tokens(tokens))
    }

    fn answer(self) -> String {
        if let Some(thinking) = self.thinking_tokens {
            return self.tokens(self.output_tokens - thinking);
        }
        // Without the thinking it is not known how much of it was the answer.
        let written = self.tokens(self.output_tokens);
        if written == NOT_REPORTED {
            written
        } else {
            format!("{written} with thinking")
        }
    }

    fn cost(self) -> String {
        let cost = words::small_dollars(self.cost_usd);
        if self.estimated_usd <= 0.0 {
            cost
        } else if self.estimated_usd >= self.cost_usd {
            format!("{cost}, estimated")
        } else {
            format!("{cost}, partly estimated")
        }
    }
}

/// Everyone who was asked, when a backup had to step in.
pub(super) fn backed_up(call: &Call) -> &[CallShare] {
    if call.shares.len() > 1 {
        &call.shares
    } else {
        &[]
    }
}

/// Names the models that were asked, in turn.
pub(super) fn call_models(call: &Call) -> String {
    match backed_up(call) {
        [] => words::name(&call.model).into_owned(),
        shares => {
            let models: Vec<_> = shares
                .iter()
                .map(|share| words::name(&share.model))
                .collect();
            models.join(", then ")
        }
    }
}

/// What one provider had to do with a call, like `100 in, 30 out, $0.02`.
pub(super) fn share_text(share: &CallShare) -> String {
    let used = Used::from(share);
    let tokens = match used.tokens(share.input_tokens) {
        read if read == NOT_REPORTED => "tokens not reported".to_owned(),
        read => format!("{read} in, {} out", used.tokens(share.output_tokens)),
    };
    format!("{tokens}, {}", used.cost())
}

pub(super) fn share_provider(share: &CallShare) -> String {
    words::name(provider_name(&share.gateway)).into_owned()
}

pub(super) fn share_problem(share: &CallShare) -> Option<String> {
    let problem = share.problem.as_ref()?;
    Some(upper_first(words::problem(problem.0)).into_owned())
}

/// Why it was asked again, and why it has no answer.
pub(super) fn call_remarks(call: &Call) -> Vec<String> {
    let again = call.asked_again.as_ref();
    let again = again.map(|first| format!("Asked again: {}", words::problem(first.0)));
    let failed = call.problem.as_ref();
    let failed = failed.map(|problem| upper_first(words::problem(problem.0)).into_owned());
    again.into_iter().chain(failed).collect()
}

pub(super) struct CallRow<'a> {
    pub call: &'a Call,
    pub name: String,
    /// How many findings it was about, when that is known and it is only shown for one of them.
    pub shared_by: Option<usize>,
}

/// The last line of the table. Empty where a sum would be misleading.
#[derive(Debug, Default)]
pub(super) struct CallSum {
    pub title: &'static str,
    pub read: String,
    pub thinking: String,
    pub answer: String,
    pub turns: String,
    pub time: String,
    pub cost: String,
}

pub(super) struct CallsTable<'a> {
    pub rows: Vec<CallRow<'a>>,
    pub sum: Option<CallSum>,
}

struct Cell<'a> {
    label: &'a str,
    text: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Cell<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let class = (self.label == "Thinking").then_some("rv-thinking");
        html_sync! { <td data-label={self.label} class={class}>{self.text}</td> }.render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for CallsTable<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        const COLUMNS: [&str; 6] = ["Read", "Thinking", "Answer", "Turns", "Time", "Cost"];
        html_sync! {
            <div class="rv-scroll" tabindex="0" role="region" aria-label="Model calls">
                <table class="rv-calls">
                    <thead>
                        <tr>
                            <th scope="col">"Step"</th>
                            {for column in COLUMNS {
                                html_sync! { <th scope="col">{column}</th> }.render(cx)?;
                            }}
                        </tr>
                    </thead>
                    <tbody>
                        {for row in &self.rows {
                            let call = row.call;
                            let used = Used::from(call);
                            let values = [
                                used.tokens(used.input_tokens),
                                used.thinking(),
                                used.answer(),
                                call.turns.to_string(),
                                words::took(call.duration_ms),
                                used.cost(),
                            ];
                            let shared = row.shared_by.filter(|count| *count > 1);
                            let shared = shared.map(|count| format!(", shared by {count} findings"));
                            let models = call_models(call);
                            html_sync! {
                                <tr>
                                    <td>
                                        <b>{row.name.as_str()}</b>
                                        <small>{models} {shared.as_deref()}</small>
                                        {for remark in call_remarks(call) {
                                            html_sync! { <small class="is-warning">{remark}</small> }
                                                .render(cx)?;
                                        }}
                                    </td>
                                    {for (label, text) in COLUMNS.iter().zip(&values) {
                                        Cell { label, text }.render(cx)?;
                                    }}
                                </tr>
                                {for share in backed_up(call) {
                                    ShareRow { share, columns: &COLUMNS }.render(cx)?;
                                }}
                            }.render(cx)?;
                        }}
                    </tbody>
                    {if let Some(sum) = &self.sum {
                        let values =
                            [&sum.read, &sum.thinking, &sum.answer, &sum.turns, &sum.time, &sum.cost];
                        html_sync! {
                            <tfoot>
                                <tr>
                                    <td>{sum.title}</td>
                                    {for (label, text) in COLUMNS.iter().zip(values) {
                                        if text.is_empty() {
                                            html_sync! { <td></td> }.render(cx)?;
                                        } else {
                                            Cell { label, text }.render(cx)?;
                                        }
                                    }}
                                </tr>
                            </tfoot>
                        }.render(cx)?;
                    }}
                </table>
            </div>
        }
        .render(cx)
    }
}

/// The part of the call above that one provider had.
struct ShareRow<'a> {
    share: &'a CallShare,
    columns: &'a [&'static str; 6],
}

impl<L: DataLoader> WebRenderSync<L> for ShareRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { share, columns } = self;
        let used = Used::from(share);
        let model = words::name(&share.model);
        // Only the whole call was timed.
        let values = [
            used.tokens(used.input_tokens),
            used.thinking(),
            used.answer(),
            share.turns.to_string(),
            String::new(),
            used.cost(),
        ];
        html_sync! {
            <tr>
                <td>
                    <small>"Of that " {share_provider(share)} ", " {&*model}</small>
                    {share_problem(share).map(|problem| html_sync! {
                        <small class="is-warning">{problem}</small>
                    })}
                </td>
                {for (label, text) in columns.iter().zip(&values) {
                    if text.is_empty() {
                        html_sync! { <td></td> }.render(cx)?;
                    } else {
                        Cell { label, text }.render(cx)?;
                    }
                }}
            </tr>
        }
        .render(cx)
    }
}

/// What one finding took, when each of its calls is divided evenly among all it was about.
#[derive(Debug, PartialEq)]
pub(super) struct Share {
    read: f64,
    /// Missing when a provider did not report it.
    thinking: Option<f64>,
    written: f64,
    pub cost_usd: f64,
}

impl Share {
    /// Nothing without calls, or when it is not known how many findings share one of them.
    pub fn of(calls: &[(&Call, Option<usize>)]) -> Option<Self> {
        let mut share = Self {
            read: 0.0,
            thinking: Some(0.0),
            written: 0.0,
            cost_usd: 0.0,
        };
        for (call, shared_by) in calls {
            let count = (*shared_by)?.max(1) as f64;
            share.read += call.input_tokens as f64 / count;
            share.written += call.output_tokens as f64 / count;
            share.cost_usd += call.cost_usd / count;
            share.thinking = share
                .thinking
                .zip(call.thinking_tokens)
                .map(|(sum, tokens)| sum + tokens as f64 / count);
        }
        (!calls.is_empty()).then_some(share)
    }

    pub fn tokens(&self) -> String {
        about(self.read + self.written)
    }

    pub fn sum(&self) -> CallSum {
        let answer = self.thinking.map(|thinking| about(self.written - thinking));
        let answer = answer.unwrap_or_else(|| format!("{} with thinking", about(self.written)));
        CallSum {
            title: "Share of this finding, about",
            read: about(self.read),
            thinking: self.thinking.map_or_else(|| NOT_REPORTED.to_owned(), about),
            answer,
            cost: words::small_dollars(self.cost_usd),
            // A turn and its time cannot be divided.
            ..CallSum::default()
        }
    }
}

/// A divided number is not exact, so it does not look exact either.
fn about(tokens: f64) -> String {
    let step = match tokens {
        ..100.0 => 1.0,
        ..1_000.0 => 10.0,
        _ => 100.0,
    };
    words::number(((tokens / step).round() * step) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_rounded_to_what_it_is_worth() {
        assert_eq!([7.4, 123.0, 20_433.3].map(about), ["7", "120", "20,400"]);
    }
}

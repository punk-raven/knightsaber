//! What people wrote below a finding, what was answered, and what they decided.

use knightsaber_llm::CallStep;
use knightsaber_ui::components::{Badge, BadgeVariant, ButtonColor, ButtonSize, ButtonVariant};
use knightsaber_ui::markdown::preview;
use knightsaber_ui::parts::{ActionButton, CodeText, TextArea};
use proa::shared::text::UnsafeRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::finding::tag;
use super::{counted, words};
use crate::admin::agent_setup::step_page;
use crate::answers::{
    AnswerStatus, Decision, DecisionKind, Decisions, StoredAnswer, Verdict, plain,
};
use crate::record::StoredFinding;

/// Everything about the conversations of one pull request.
#[derive(Default)]
pub(in crate::admin) struct Conversations {
    pub answers: Vec<StoredAnswer>,
    pub decisions: Decisions,
    /// Whether an answer can be tried, which needs the steps to be on.
    pub can_try: bool,
    /// What one answer costs about, when the price is known.
    pub usual_usd: Option<f64>,
}

impl Conversations {
    fn about<'a>(&'a self, finding: &StoredFinding) -> impl Iterator<Item = &'a StoredAnswer> {
        let fingerprint = finding.fingerprint.to_string();
        let answers = self.answers.iter();
        answers.filter(move |answer| answer.fingerprint == fingerprint)
    }

    /// Says on the finding itself what became of it.
    pub(super) fn state(&self, finding: &StoredFinding) -> Option<Badge<&'static str>> {
        let kind = self.decisions.kind(finding)?;
        let (variant, text) = match kind {
            DecisionKind::Wrong => (BadgeVariant::Success, "Dropped"),
            DecisionKind::Fixed => (BadgeVariant::Success, "Fixed"),
            DecisionKind::SetAside => (BadgeVariant::Warning, "Set aside"),
        };
        Some(badge(variant, text))
    }
}

pub(super) const fn badge(variant: BadgeVariant, text: &str) -> Badge<&str> {
    Badge {
        variant,
        class: Some("is-small"),
        children: Some(text),
    }
}

struct Small<'a>(&'a str);

impl<L: DataLoader> WebRenderSync<L> for Small<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! { <p class="rv-small">{self.0}</p> }.render(cx)
    }
}

/// The replies to one finding, and a box to try one.
pub(super) struct FindingAnswers<'a> {
    pub conversations: &'a Conversations,
    pub finding: &'a StoredFinding,
    pub review: i64,
    pub index: usize,
}

impl<L: DataLoader> WebRenderSync<L> for FindingAnswers<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            conversations,
            finding,
            review,
            index,
        } = self;
        for answer in conversations.about(finding).filter(|own| !own.is_trial) {
            Exchange { answer }.render(cx)?;
        }
        if conversations.can_try {
            let last = conversations
                .about(finding)
                .filter(|own| own.is_trial)
                .last();
            TryBox {
                last,
                usual_usd: conversations.usual_usd,
                review,
                index,
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// One comment with its answer.
struct Exchange<'a> {
    answer: &'a StoredAnswer,
}

impl<L: DataLoader> WebRenderSync<L> for Exchange<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let answer = self.answer;
        let commenter = words::name(&answer.commenter);
        let question = words::prose(&answer.question);
        let is_answered = matches!(answer.status, AnswerStatus::Posted | AnswerStatus::Saved);
        let changed = if answer.was_deleted {
            Some("This comment was deleted, and so was its text here.")
        } else if is_answered && answer.reply.is_none() {
            Some("A comment of this conversation was deleted, and so was the answer here.")
        } else if answer.was_edited {
            Some("This comment was edited after the answer.")
        } else {
            None
        };
        html_sync! {
            <div class="rv-answer">
                <p class="rv-said"><b>{&*commenter}</b> " wrote"</p>
                {(!question.is_empty()).then(|| html_sync! {
                    <p class="rv-text">{CodeText(&question)}</p>
                })}
                {changed.map(Small)}
                {Outcome { answer }}
            </div>
        }
        .render(cx)
    }
}

/// What was answered, or why nothing was.
struct Outcome<'a> {
    answer: &'a StoredAnswer,
}

impl<L: DataLoader> WebRenderSync<L> for Outcome<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let answer = self.answer;
        let is_silent = answer.is_silent;
        let (title, state) = match answer.status {
            AnswerStatus::Posted => ("Answered", None),
            AnswerStatus::Saved => (
                "Would answer",
                Some(badge(BadgeVariant::Warning, "Not posted")),
            ),
            AnswerStatus::Queued | AnswerStatus::Running | AnswerStatus::Posting => {
                ("Being answered", None)
            }
            AnswerStatus::Ignored | AnswerStatus::Failed => ("No answer", None),
        };
        let reply = answer.reply.as_deref().map(|reply| {
            let reply = words::prose(plain(reply));
            preview(&reply)
        });
        let has_reason = answer.verdict != Some(Verdict::NoAccess);
        let note = answer.note.as_deref().filter(|_| has_reason);
        let note = note.map(words::prose);
        html_sync! {
            <div class="rv-verdict">
                <b>{title}</b>
                {state}
                {answer.verdict.and_then(|verdict| effect(verdict, is_silent))}
            </div>
            // The Markdown holds no HTML of the comment or the model.
            {reply.as_deref().map(|reply| html_sync! {
                <div class="rv-say">{UnsafeRaw(reply)}</div>
            })}
            {note.as_deref().map(|note| html_sync! { <p class="rv-text">{CodeText(note)}</p> })}
            {(answer.calls > 0).then_some(Spent { answer })}
        }
        .render(cx)
    }
}

/// What the answer does to the finding, or would do.
fn effect(verdict: Verdict, is_silent: bool) -> Option<Badge<&'static str>> {
    let (variant, done, would) = match verdict {
        Verdict::Wrong => (BadgeVariant::Success, "Dropped", "Would drop"),
        Verdict::Fixed => (BadgeVariant::Success, "Fixed", "Would count as fixed"),
        Verdict::SetAside => (BadgeVariant::Secondary, "Set aside", "Would set aside"),
        Verdict::Reopened => (BadgeVariant::Secondary, "Counts again", "Would count again"),
        Verdict::NoAccess => return Some(tag("No write access")),
        Verdict::ThreadLimit | Verdict::PullLimit => return Some(tag("Limit reached")),
        Verdict::NotForMe => return Some(tag("Would say nothing")),
        Verdict::Explained
        | Verdict::Stands
        | Verdict::Unchanged
        | Verdict::IsOpen
        | Verdict::Secret
        | Verdict::Scanned => return Some(tag("Stays open")),
    };
    Some(badge(variant, if is_silent { would } else { done }))
}

/// What the answer needed.
struct Spent<'a> {
    answer: &'a StoredAnswer,
}

impl<L: DataLoader> WebRenderSync<L> for Spent<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let answer = self.answer;
        let checks = counted(answer.calls, "check", "checks");
        let tokens = words::number(answer.tokens);
        let usd = words::about_dollars(answer.usd);
        let prompt = step_page(CallStep::AnswerComment);
        html_sync! {
            <p class="rv-small">
                {checks} " · " {tokens} " tokens · " {usd} " · "
                <a class="pb-link" href={prompt}>"Prompt: Answer comments"</a>
            </p>
        }
        .render(cx)
    }
}

/// Answers a text from here like one from GitHub, and only shows it.
struct TryBox<'a> {
    last: Option<&'a StoredAnswer>,
    usual_usd: Option<f64>,
    review: i64,
    index: usize,
}

impl<L: DataLoader> WebRenderSync<L> for TryBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            last,
            usual_usd,
            review,
            index,
        } = self;
        let id = format!("try-{index}");
        let hint = format!("{id}-hint");
        let result = format!("{id}-result");
        let action = format!("/reviews/{review}/findings/{index}/try");
        let cost = usual_usd.map(words::about_dollars);
        let is_waiting = last.is_some_and(|last| {
            matches!(last.status, AnswerStatus::Queued | AnswerStatus::Running)
        });
        html_sync! {
            <form class="rv-answer" method="post" action={action}>
                <label for={id.as_str()}><b>"Try an answer"</b></label>
                <p class="rv-small" id={hint.as_str()}>
                    "Write what you would write on GitHub. Nothing is posted or changed."
                </p>
                {TextArea {
                    id: Some(&id),
                    name: Some("text"),
                    value: last.map_or("", |last| &last.question),
                    required: true,
                    described_by: Some(&hint),
                    ..TextArea::default()
                }}
                <div class="rv-verdict">
                    {ActionButton {
                        size: Some(ButtonSize::Sm),
                        color: Some(ButtonColor::Primary),
                        variant: Some(ButtonVariant::Outline),
                        ..ActionButton::new("try", "yes", "Try it")
                    }}
                    {cost.as_deref().map(Small)}
                </div>
                <div
                    class="rv-tried"
                    id={result}
                    role="status"
                    data-waiting={is_waiting.then_some("")}
                >
                    {if is_waiting {
                        html_sync! {
                            <p class="rv-small">
                                "Working on it."
                                <noscript>" Reload the page to see the answer."</noscript>
                            </p>
                        }.render(cx)?;
                    } else if let Some(answer) = last {
                        Outcome { answer }.render(cx)?;
                    }}
                </div>
            </form>
        }
        .render(cx)
    }
}

/// The findings of the pull request that people have decided about.
pub(super) struct Decided<'a> {
    pub conversations: &'a Conversations,
    pub review: i64,
}

impl<L: DataLoader> WebRenderSync<L> for Decided<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let decisions = self.conversations.decisions.listed();
        if decisions.is_empty() {
            return Ok(());
        }
        let action = format!("/reviews/{}/reopen", self.review);
        html_sync! {
            <section class="pb-section" id="set-aside" aria-labelledby="set-aside-heading">
                <h2 class="pb-heading" id="set-aside-heading">
                    "Set aside " <span class="rv-count">{decisions.len()}</span>
                </h2>
                <p class="pb-lead">"These no longer come up in this pull request."</p>
                <div class="rv-cards">
                    {for decision in &decisions {
                        let title = words::name(&decision.finding.title);
                        let fingerprint = decision.finding.fingerprint.to_string();
                        let label = format!("Bring back: {}", CodeText(&title).plain());
                        html_sync! {
                            <article class="rv-card pb-cut" data-weight="none">
                                <h3>{CodeText(&title)}</h3>
                                <form class="rv-verdict" method="post" action={action.as_str()} aria-label={label}>
                                    <span class="rv-said">{reason(decision)}</span>
                                    {ActionButton {
                                        size: Some(ButtonSize::Sm),
                                        ..ActionButton::new("finding", &fingerprint, "Bring it back")
                                    }}
                                </form>
                            </article>
                        }.render(cx)?;
                    }}
                </div>
            </section>
        }
        .render(cx)
    }
}

fn reason(decision: &Decision) -> String {
    let by = words::name(&decision.decided_by);
    match decision.kind {
        DecisionKind::Wrong => format!("Dropped after a reply by {by}"),
        DecisionKind::Fixed => format!("Fixed, as {by} said"),
        DecisionKind::SetAside => format!("By {by}, \"won't fix\""),
    }
}

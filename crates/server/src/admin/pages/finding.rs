//! One finding of a review with its marks and the calls that led to it.

use knightsaber_engine::DropCause;
use knightsaber_ui::components::{Badge, BadgeVariant, ButtonSize};
use knightsaber_ui::parts::{ActionButton, CodeText, Fold, FoldLook};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::answers::FindingAnswers;
use super::calls::{CallRow, CallsTable, Share, call_name};
use super::list::WeightTag;
use super::review::{ReviewView, Tab};
use super::{upper_first, words};
use crate::finding_text::{MAX_ADVISORIES, plain_prompt_to_fix};
use crate::record::{FindingKind, Mark, StoredDrop, StoredFinding, StoredList};
use crate::runs::{Call, Weight};
use knightsaber_core::finding::Severity;

/// The stored place of a mark. An open finding of an earlier review keeps its mark there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MarkTarget {
    pub review: i64,
    pub claim: i32,
    pub list: StoredList,
    pub position: usize,
}

/// A finding as a review shows it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shown {
    /// Where the review holds it. Names it on the page.
    pub index: usize,
    pub weight: Weight,
    pub mark: Option<Mark>,
    /// Missing while the review runs and when the first review of the finding is gone.
    pub target: Option<MarkTarget>,
    /// The number of the run that found it, if that is an earlier one that is still stored.
    pub found_in: Option<usize>,
}

pub(super) fn weight(finding: &StoredFinding) -> Weight {
    match finding.severity {
        _ if finding.kind == FindingKind::Minor => Weight::Minor,
        Severity::MustFix => Weight::MustFix,
        Severity::ShouldFix => Weight::ShouldFix,
        Severity::Suggestion => Weight::Minor,
    }
}

pub(super) fn mark_name(mark: Mark) -> &'static str {
    match mark {
        Mark::Useful => "Useful",
        Mark::Trivial => "Trivial",
        Mark::Wrong => "Wrong",
    }
}

/// What is only in an older commit has no line.
fn place(path: &str, line: u32) -> String {
    let path = words::name(path);
    if line == 0 {
        path.into_owned()
    } else {
        format!("{path}:{line}")
    }
}

/// The address of a finding on the page.
pub(super) fn anchor(index: usize) -> String {
    format!("finding-{index}")
}

pub(super) struct FindingCard<'a> {
    pub view: &'a ReviewView,
    pub shown: Shown,
    /// The tab to come back to after a mark is saved.
    pub tab: Tab,
}

impl<L: DataLoader> WebRenderSync<L> for FindingCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { view, shown, tab } = self;
        let finding = &view.page.review.findings[shown.index];
        let title = words::name(&finding.title);
        let place = place(&finding.path, finding.start_line);
        let name = place.rsplit('/').next().unwrap_or(&place);
        let (text, example) = (
            words::prose(&finding.explanation),
            words::prose(&finding.example),
        );
        let category = finding.category.to_string();
        let prompt = plain_prompt_to_fix(finding);
        let prompt = words::plain(&prompt, usize::MAX);
        let earlier = match shown.found_in {
            Some(run) => Some(format!("Still open from run {run}")),
            None if finding.carried => Some("Still open from an earlier run".to_owned()),
            None => None,
        };
        html_sync! {
            <article
                class="rv-card pb-cut"
                id={anchor(shown.index)}
                data-weight={super::list::weight_value(shown.weight)}
                tabindex="-1"
            >
                <div class="rv-card-top">
                    {WeightTag::of(shown.weight)}
                    {tag(&category)}
                    {view.conversations.state(finding)}
                    {finding.uncertain.then(|| tag("Not certain"))}
                    {earlier.as_deref().map(tag)}
                    <span title={place.as_str()}>{name}</span>
                </div>
                <h3>{CodeText(&title)}</h3>
                <p class="rv-text">{CodeText(&text)}</p>
                {if !example.is_empty() {
                    // Some models begin with the word themselves.
                    let has_word = example.to_lowercase().starts_with("example");
                    html_sync! {
                        <p class="rv-text rv-example">
                            {(!has_word).then_some("Example: ")} {CodeText(&example)}
                        </p>
                    }.render(cx)?;
                }}
                {if let Some(reason) = &finding.label_reason {
                    let reason = words::prose(reason);
                    let reason = upper_first(&reason);
                    let lead = if finding.severity == Severity::MustFix {
                        "Merge stopper. "
                    } else {
                        "Not a merge stopper. "
                    };
                    html_sync! {
                        <p class="rv-text rv-example">{lead} {CodeText(&reason)}</p>
                    }.render(cx)?;
                }}
                {if let Some(rule) = &finding.rule {
                    let (text, source) = (words::prose(&rule.text), words::name(&rule.source));
                    if let Some(id) = &rule.pack_rule {
                        html_sync! {
                            <p class="rv-text rv-example">
                                "Breaks a rule of the pack \"" {&*source} "\": " {CodeText(&text)} " " <span class="pb-mono">{id.as_str()}</span>
                            </p>
                        }.render(cx)?;
                    } else if rule.is_own {
                        html_sync! {
                            <p class="rv-text rv-example">
                                "Breaks the rule \"" {&*source} "\": " {CodeText(&text)}
                            </p>
                        }.render(cx)?;
                    } else {
                        html_sync! {
                            <p class="rv-text rv-example">
                                "Breaks a rule: " {CodeText(&text)} " " <span class="pb-mono">{&*source}</span>
                            </p>
                        }.render(cx)?;
                    }
                }}
                {if let Some(prompt) = &finding.prompt {
                    let prompt = words::name(prompt);
                    html_sync! {
                        <p class="rv-text rv-example">"Found by the prompt: " {&*prompt}</p>
                    }.render(cx)?;
                }}
                {(finding.advisory_links().next().is_some()).then(|| html_sync! {
                    <p class="rv-text rv-example">
                        "Read more:"
                        {for link in finding.advisory_links().take(MAX_ADVISORIES) {
                            html_sync! {
                                " " <a class="pb-link" href={link.url.as_str()} rel="noreferrer">{link.id.as_str()}</a>
                            }.render(cx)?;
                        }}
                    </p>
                })}
                {if let Some(scanner) = finding.scanner {
                    html_sync! {
                        <p class="rv-text rv-example">{scanner.source()}</p>
                    }.render(cx)?;
                }}
                <div class="rv-card-acts">
                    {shown.target.map(|target| MarkForm {
                        review: view.page.review.id,
                        tab,
                        list: StoredList::Findings,
                        index: shown.index,
                        target,
                        mark: shown.mark,
                        title: &title,
                    })}
                    <button
                        type="button"
                        class="rv-copy"
                        data-button
                        data-size="sm"
                        data-color="secondary"
                        data-variant="outline"
                        data-copy={&*prompt}
                    >
                        "Copy for a coding agent"
                    </button>
                </div>
                {FindingLog { view, finding }}
                {(tab == Tab::Findings).then(|| FindingAnswers {
                    conversations: &view.conversations,
                    finding,
                    review: view.id(),
                    index: shown.index,
                })}
            </article>
        }
        .render(cx)
    }
}

pub(super) fn tag(text: &str) -> Badge<&str> {
    Badge {
        variant: BadgeVariant::Secondary,
        class: Some("is-small"),
        children: Some(text),
    }
}

/// The three buttons under a finding. Pressing one again takes the mark back.
pub(super) struct MarkForm<'a> {
    /// The review whose page this is.
    pub review: i64,
    pub tab: Tab,
    pub list: StoredList,
    pub index: usize,
    pub target: MarkTarget,
    pub mark: Option<Mark>,
    pub title: &'a str,
}

fn list_name(list: StoredList) -> &'static str {
    match list {
        StoredList::Findings => "findings",
        StoredList::Dropped => "dropped",
    }
}

impl<L: DataLoader> WebRenderSync<L> for MarkForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            review,
            tab,
            list,
            index,
            target,
            mark,
            title,
        } = self;
        let list = list_name(list);
        let id = format!("mark-{list}-{index}");
        let label = format!("Mark: {}", CodeText(title).plain());
        let to = |tab: Tab| {
            format!(
                "/marks?review={review}&tab={}&item={list}-{index}",
                tab.value()
            )
        };
        html_sync! {
            <form
                class="pb-marks rv-marks"
                id={id}
                method="post"
                action={to(tab)}
                role="group"
                aria-label={label}
                data-mark={to(Tab::Marks)}
            >
                <input type="hidden" name="review" value={target.review} />
                <input type="hidden" name="claim" value={target.claim} />
                <input type="hidden" name="list" value={list_name(target.list)} />
                <input type="hidden" name="position" value={target.position} />
                {for (choice, value) in [
                    (Mark::Useful, "useful"),
                    (Mark::Trivial, "trivial"),
                    (Mark::Wrong, "wrong"),
                ] {
                    let is_pressed = mark == Some(choice);
                    let value = if is_pressed { "clear" } else { value };
                    ActionButton {
                        size: Some(ButtonSize::Sm),
                        pressed: Some(is_pressed),
                        ..ActionButton::new("mark", value, mark_name(choice))
                    }.render(cx)?;
                }}
                <span class="pb-form-error" role="status"></span>
            </form>
        }
        .render(cx)
    }
}

/// The calls that one finding needed, and its share of them.
struct FindingLog<'a> {
    view: &'a ReviewView,
    finding: &'a StoredFinding,
}

impl<L: DataLoader> WebRenderSync<L> for FindingLog<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { view, finding } = self;
        let page = &view.page;
        let calls: Vec<(&Call, Option<usize>)> = finding
            .calls
            .iter()
            .filter_map(|id| page.call(id))
            .map(|call| (call, page.shared_by(call)))
            .collect();
        if calls.is_empty() {
            return Ok(());
        }
        let share = Share::of(&calls);
        let turns: i32 = calls.iter().map(|(call, _)| call.turns).sum();
        let turns = words::count(turns.into(), "turn", "turns");
        let own: Vec<_> = page.own_calls().collect();
        let rows = calls.iter().map(|(call, shared_by)| CallRow {
            call,
            name: call_name(call, &own),
            shared_by: *shared_by,
        });
        let table = CallsTable {
            rows: rows.collect(),
            sum: share.as_ref().map(Share::sum),
        };
        let note = if share.is_some() {
            "One model call covers several findings, so the share is the call divided evenly."
        } else {
            "These calls belong to an earlier run and are counted there."
        };
        html_sync! {
            <div class="rv-log pb-cut">
                {Fold {
                    id: None,
                    look: FoldLook::Line,
                    title: html_sync! {
                        "Model log"
                        {if let Some(share) = &share {
                            html_sync! {
                                <span>"about " {share.tokens()} " tokens"</span>
                                <span>{turns.as_str()}</span>
                                <span>{words::small_dollars(share.cost_usd)}</span>
                            }.render(cx)?;
                        } else {
                            html_sync! { <span>{turns.as_str()}</span> }.render(cx)?;
                        }}
                    },
                    children: html_sync! {
                        {table}
                        <p class="rv-note">{note}</p>
                    },
                }}
            </div>
        }
        .render(cx)
    }
}

/// A possible problem that was not reported.
pub(super) struct DroppedCard<'a> {
    pub view: &'a ReviewView,
    pub index: usize,
    pub dropped: &'a StoredDrop,
}

impl<L: DataLoader> WebRenderSync<L> for DroppedCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            index,
            dropped,
        } = self;
        let review = &view.page.review;
        let title = words::name(&dropped.title);
        let place = place(&dropped.path, dropped.start_line);
        let reason = drop_reason(dropped.cause, &dropped.reason);
        let reason = words::prose(&reason);
        let id = format!("dropped-{index}");
        let severity = dropped.severity.map(|severity| severity.to_string());
        let category = dropped.category.map(|category| category.to_string());
        let name = place.rsplit('/').next().unwrap_or(&place);
        html_sync! {
            <article class="rv-card pb-cut" id={id} data-weight="none" tabindex="-1">
                <div class="rv-card-top">
                    {severity.as_deref().map(tag)}
                    {category.as_deref().map(tag)}
                    {dropped.scanner.map(|scanner| tag(scanner.name()))}
                    <span title={place.as_str()}>{name}</span>
                </div>
                <h3>{CodeText(&title)}</h3>
                <p class="rv-text">{CodeText(&reason)}</p>
                {review.is_finished.then(|| MarkForm {
                    review: review.id,
                    tab: Tab::Findings,
                    list: StoredList::Dropped,
                    index,
                    target: MarkTarget {
                        review: review.id,
                        claim: review.claim,
                        list: StoredList::Dropped,
                        position: index,
                    },
                    mark: dropped.mark,
                    title: &title,
                })}
            </article>
        }
        .render(cx)
    }
}

/// The model's own words can be missing, so the cause always comes first when it is known.
fn drop_reason(cause: Option<DropCause>, reason: &str) -> String {
    let cause = match cause {
        None | Some(DropCause::Verifier) => "",
        Some(DropCause::Answered) => "Somebody has already decided about this. ",
        Some(DropCause::Repeat) => "Same cause as another finding. ",
        Some(DropCause::TooSmall) => "Too small to matter. ",
        Some(DropCause::OverLimit) => "Over the limit of this review. ",
        Some(DropCause::Known) => "Known from an earlier review. ",
        Some(DropCause::Late) => "Its code did not change since the last review. ",
    };
    format!("{cause}{}", upper_first(reason))
        .trim_end()
        .to_owned()
}

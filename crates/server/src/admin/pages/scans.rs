//! What the scanners did in a review, as its pages show it.

use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::logs::{Entry, EntryRow, Step};
use super::words;
use crate::scans::{Scan, ScanState, Scanner, Scans};

/// How each scanner ended and what it did not look at.
pub(super) struct ScanBox<'a> {
    /// Missing in reviews from before there were scanners, and in those that never got so far.
    pub scans: Option<&'a Scans>,
    pub is_running: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ScanBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { scans, is_running } = self;
        html_sync! {
            <section class="rv-box" id="security-checks">
                <h2>"Security checks"</h2>
                {if let Some(scans) = scans {
                    let notes = scans.notes();
                    html_sync! {
                        <dl class="rv-values">
                            {for (scanner, scan) in scans.each() {
                                html_sync! {
                                    <div data-state={state(scan.state)}>
                                        <dt>{scanner.name()}</dt>
                                        <dd>{scan.result()}</dd>
                                    </div>
                                }.render(cx)?;
                            }}
                        </dl>
                        {(!notes.is_empty()).then(|| html_sync! {
                            <ul>
                                {for note in &notes {
                                    let note = words::prose(note);
                                    html_sync! { <li>{&*note}</li> }.render(cx)?;
                                }}
                            </ul>
                        })}
                    }.render(cx)?;
                } else {
                    let text = if is_running {
                        "The results appear here soon."
                    } else {
                        "They did not run in this review."
                    };
                    html_sync! { <p class="rv-text">{text}</p> }.render(cx)?;
                }}
            </section>
        }
        .render(cx)
    }
}

fn state(state: ScanState) -> &'static str {
    match state {
        ScanState::Off => "off",
        ScanState::Complete => "complete",
        ScanState::Partial => "partial",
        ScanState::Failed => "failed",
        ScanState::NotInstalled => "not-installed",
    }
}

/// The scanners that ran.
fn ran(scans: Option<&Scans>) -> impl Iterator<Item = (Scanner, &Scan)> {
    let all = scans.into_iter().flat_map(Scans::each);
    all.filter(|(_, scan)| !matches!(scan.state, ScanState::Off | ScanState::NotInstalled))
}

/// The rows of the timeline for the scanners of an attempt.
pub(super) fn steps(scans: Option<&Scans>, depth: u8) -> impl Iterator<Item = Entry<'_>> {
    ran(scans).map(move |(scanner, scan)| Entry {
        step: Step::Scan(scanner, scan),
        start_ms: scan.took.offset_ms,
        end_ms: scan.took.offset_ms.saturating_add(scan.took.duration_ms),
        depth,
        is_in_group: false,
    })
}

/// The scanners alone, for a place where the calls to models are not on a timeline.
pub(super) struct ScanSteps<'a>(pub Option<&'a Scans>);

impl<L: DataLoader> WebRenderSync<L> for ScanSteps<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let entries: Vec<_> = steps(self.0, 0).collect();
        let Some(total) = entries.iter().map(|entry| entry.end_ms).max() else {
            return Ok(());
        };
        html_sync! {
            <ol class="rv-steps-list pb-cut" aria-label="Security checks">
                {for entry in &entries {
                    html_sync! { <li>{EntryRow::alone(entry, total.max(1))}</li> }.render(cx)?;
                }}
            </ol>
        }
        .render(cx)
    }
}

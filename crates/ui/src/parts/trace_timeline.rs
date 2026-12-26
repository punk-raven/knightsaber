use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;

pub const TRACE_TIMELINE_ANATOMY: Anatomy = Anatomy::new(
    "trace-timeline",
    &["root", "row", "name", "track", "bar", "duration"],
);

/// Keeps a very short step visible, in thousandths of the track.
const MIN_WIDTH: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpanTone {
    #[default]
    Normal,
    /// Needed more than one try.
    Retried,
    Failed,
    /// Work without a model, such as reading the pull request.
    Quiet,
}

impl SpanTone {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Retried => "retried",
            Self::Failed => "failed",
            Self::Quiet => "quiet",
        }
    }
}

/// One step of a run.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceSpan<'a> {
    pub name: &'a str,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub tone: SpanTone,
}

/// Steps of a run on a shared time axis. The bars are SVG, because the page allows no inline
/// styles.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceTimeline<'a> {
    pub label: &'a str,
    pub spans: &'a [TraceSpan<'a>],
}

/// A duration in one or two units, such as `1 min 14 s`.
#[derive(Debug, PartialEq, Eq)]
struct Took {
    first: (u64, &'static str),
    second: Option<(u64, &'static str)>,
}

impl Took {
    fn new(ms: u64) -> Self {
        if ms < 1_000 {
            return Self {
                first: (ms, "ms"),
                second: None,
            };
        }
        let seconds = ms.saturating_add(500) / 1_000;
        let (hours, minutes) = (seconds / 3_600, seconds / 60 % 60);
        let (first, second) = match (hours, minutes) {
            (0, 0) => ((seconds, "s"), (0, "")),
            (0, _) => ((minutes, "min"), (seconds % 60, "s")),
            _ => ((hours, "h"), (minutes, "min")),
        };
        Self {
            first,
            second: (second.0 > 0).then_some(second),
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for Took {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (amount, unit) = self.first;
        html_sync! {
            {amount}
            " "
            {unit}
            {if let Some((amount, unit)) = self.second {
                html_sync! { " " {amount} " " {unit} }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

/// Start and width of a bar in thousandths of the whole run.
fn place(span: &TraceSpan<'_>, total_ms: u64) -> (u64, u64) {
    let share = |ms: u64| {
        let share = u128::from(ms) * 1_000 / u128::from(total_ms.max(1));
        u64::try_from(share).unwrap_or(1_000).min(1_000)
    };
    let width = share(span.duration_ms).max(MIN_WIDTH);
    (share(span.start_ms).min(1_000 - width), width)
}

impl<L: DataLoader> WebRenderSync<L> for TraceTimeline<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = TRACE_TIMELINE_ANATOMY.scope();
        let ends = self
            .spans
            .iter()
            .map(|span| span.start_ms.saturating_add(span.duration_ms));
        let total_ms = ends.max().unwrap_or(0);
        html_sync! {
            <ol data-scope={scope} data-part="root" aria-label={self.label}>
                {for span in self.spans {
                    let (start, width) = place(span, total_ms);
                    html_sync! {
                        <li data-scope={scope} data-part="row" data-tone={span.tone.as_str()}>
                            <span data-scope={scope} data-part="name">{span.name}</span>
                            <svg data-scope={scope} data-part="track" aria-hidden="true">
                                <rect
                                    data-scope={scope}
                                    data-part="bar"
                                    x={proa::text!("{}.{}%", start / 10, start % 10)}
                                    y="3"
                                    width={proa::text!("{}.{}%", width / 10, width % 10)}
                                    height="8"
                                />
                            </svg>
                            <span data-scope={scope} data-part="duration">
                                {Took::new(span.duration_ms)}
                            </span>
                        </li>
                    }.render(cx)?;
                }}
            </ol>
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start_ms: u64, duration_ms: u64) -> TraceSpan<'static> {
        TraceSpan {
            start_ms,
            duration_ms,
            ..TraceSpan::default()
        }
    }

    #[test]
    fn a_bar_never_leaves_the_track() {
        assert_eq!(place(&span(0, 50), 100), (0, 500));
        assert_eq!(place(&span(100, 0), 100), (992, MIN_WIDTH));
        assert_eq!(place(&span(0, 0), 0), (0, MIN_WIDTH));
        assert_eq!(place(&span(u64::MAX, u64::MAX), u64::MAX), (0, 1_000));
    }

    #[test]
    fn durations_read_like_the_rest_of_the_dashboard() {
        let took = |ms| {
            let Took { first, second } = Took::new(ms);
            (first, second)
        };
        assert_eq!(took(0), ((0, "ms"), None));
        assert_eq!(took(999), ((999, "ms"), None));
        assert_eq!(took(48_000), ((48, "s"), None));
        assert_eq!(took(74_000), ((1, "min"), Some((14, "s"))));
        assert_eq!(took(120_000), ((2, "min"), None));
        assert_eq!(took(5_460_000), ((1, "h"), Some((31, "min"))));
    }
}

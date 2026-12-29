// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Progress component implementation
//!
//! Renders a progress bar showing task completion percentage.
//! Pure CSS component with no JS hydration needed.
use super::recipe::{ProgressRecipeProps, PROGRESS_RECIPE};
use crate::components::_proa::Anatomy;
use proa::{html_sync, text};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};

/// Stable DOM contract of the progress bar.
pub const PROGRESS_ANATOMY: Anatomy =
    Anatomy::new("progress", &["root", "track", "indicator", "value-text"]);
/// Progress component - displays a progress bar indicating completion percentage
///
/// # Example
///
/// ```ignore
/// use crate::components::Progress;
/// use proa::html_sync;
///
/// html_sync! {
///     <div>
///         {Progress {
///             value: 33,
///             ..Progress::new()
///         }}
///     </div>
/// }.render(cx);
/// ```
pub struct Progress {
    /// Progress value from 0 to 100
    pub value: u8,
    /// Additional CSS classes for the track
    pub class: Option<&'static str>,
    /// HTML id attribute
    pub id: Option<&'static str>,
    /// Accessible label for screen readers
    pub aria_label: Option<&'static str>,
}
impl Progress {
    /// Create a new progress bar with default settings (0%)
    pub const fn new() -> Self {
        Self {
            value: 0,
            class: None,
            id: None,
            aria_label: None,
        }
    }
}
impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}
impl<L: DataLoader> WebRenderSync<L> for Progress {
    #[inline(always)]
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = PROGRESS_RECIPE.resolve(ProgressRecipeProps);
        let value = self.value.min(100);
        let translate = 100u8.saturating_sub(value);
        html_sync! {
            <div
                _a11y_ok
                data-progress
                data-scope={PROGRESS_ANATOMY.scope()}
                data-part="root"
                data-slot="progress"
                role="progressbar"
                aria-valuenow={value}
                aria-valuemin="0"
                aria-valuemax="100"
                class={text!("{} {}", style, self.class)}
                id={self.id}
                aria-label={self.aria_label}
            >
                <div
                    data-progress-indicator
                    data-scope={PROGRESS_ANATOMY.scope()}
                    data-part="indicator"
                    data-slot="progress-indicator"
                    class={PROGRESS_RECIPE.indicator}
                    style={proa::style_ok(text!("transform: translateX(-{}%)", translate))}
                ></div>
            </div>
        }
        .render(cx)
    }
}


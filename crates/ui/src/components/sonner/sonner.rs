// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Sonner (Toast) component implementation
//!
//! Renders a toaster container that acts as a mount point for toast
//! notifications. Toasts are created dynamically via JavaScript:
//!
//! ```js
//! Proa.Sonner.toast("Event created");
//! Proa.Sonner.success("File uploaded");
//! Proa.Sonner.error("Something went wrong");
//! ```
use super::recipe::{SonnerRecipeProps, ToastPosition, SONNER_RECIPE, SONNER_THEME_CSS};
use proa::html_sync;
use proa::{DataLoader, UnsafeRaw, WebContext, WebRenderSync, WriteError};
/// Toaster container component.
///
/// Place this once in your layout (typically at the root). It renders a
/// fixed-position container where toast notifications will appear.
///
/// # Example
///
/// ```ignore
/// use crate::components::Toaster;
/// use proa::html_sync;
///
/// html_sync! {
///     <body>
///         // ... your app content ...
///         {Toaster::new()}
///     </body>
/// }
/// ```
pub struct Toaster {
    /// Position on the viewport
    pub position: ToastPosition,
    /// Auto-dismiss duration in milliseconds (0 = no auto-dismiss)
    pub duration: u32,
    /// Maximum number of visible toasts
    pub visible_toasts: u8,
    /// Whether to expand toasts on hover
    pub expand: bool,
    /// Whether toasts show a close button
    pub close_button: bool,
    /// Whether to use rich colors (colored backgrounds for typed toasts)
    pub rich_colors: bool,
    /// Additional CSS classes
    pub class: Option<&'static str>,
}
impl Toaster {
    /// Create a new Toaster with default settings
    pub const fn new() -> Self {
        Self {
            position: ToastPosition::BottomRight,
            duration: 4000,
            visible_toasts: 3,
            expand: true,
            close_button: true,
            rich_colors: false,
            class: None,
        }
    }
}
impl Default for Toaster {
    fn default() -> Self {
        Self::new()
    }
}
impl<L: DataLoader> WebRenderSync<L> for Toaster {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = SONNER_RECIPE.resolve(SonnerRecipeProps {
            position: Some(self.position),
        });
        let (y_pos, x_pos) = style.position().as_y_x();
        html_sync! {
            <section
                data-slot="sonner"
                aria-label="Notifications"
                tabindex="-1"
                class={SONNER_RECIPE.root}
            >
                <ol
                    data-sonner-toaster
                    data-slot="sonner-viewport"
                    data-theme="light"
                    data-rich-colors={self.rich_colors}
                    data-y-position={y_pos}
                    data-x-position={x_pos}
                    data-position={style.position().as_str()}
                    data-duration={self.duration}
                    data-visible-toasts={self.visible_toasts}
                    data-close-button={self.close_button}
                    data-expand={self.expand}
                    class={proa::text!("{} {}", style, self.class)}
                    tabindex="-1"
                ></ol>
            </section>
        }
        .render(cx)?;
        html_sync! {
            <style data-slot="sonner-theme">{UnsafeRaw(SONNER_THEME_CSS)}</style> // proa-perf-ok: trusted static markup emitted through the low-level writer
        }
        .render(cx)
    }
}

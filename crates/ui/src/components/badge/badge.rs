// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Badge component implementation
//!
//! Renders a small status indicator or label with variant styling.
use super::recipe::{BadgeRecipeProps, BadgeVariant, BADGE_RECIPE};
use proa::html_sync;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};
/// Badge component - displays a small status indicator or label
pub struct Badge<C = ()> {
    /// Style variant
    pub variant: BadgeVariant,
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The badge content (text or other elements)
    pub children: Option<C>,
}
impl Badge<()> {
    pub const fn new() -> Self {
        Self {
            variant: BadgeVariant::Default,
            class: None,
            children: None,
        }
    }
}
impl<C> Default for Badge<C> {
    fn default() -> Self {
        Self {
            variant: BadgeVariant::Default,
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Badge<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = BADGE_RECIPE.resolve(BadgeRecipeProps {
            variant: Some(self.variant),
        });
        html_sync! {
            <span
                data-badge
                data-slot="badge"
                data-variant={style.variant().as_str()}
                class={proa::text!("{} {}", style, self.class)}
            >
                {self.children}
            </span>
        }
        .render(cx)
    }
}

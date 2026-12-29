// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Card component implementation
//!
//! Renders a container for grouped content with header, body, and footer sections.
use super::recipe::{CardRecipeProps, CARD_RECIPE};
use super::CARD_ANATOMY;
use proa::html_sync;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};
/// Card component - a container for grouped content
pub struct Card<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The card content
    pub children: Option<C>,
}
impl<C> Default for Card<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Card<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = CARD_RECIPE.resolve(CardRecipeProps);
        html_sync! {
            <div
                data-card
                data-scope={CARD_ANATOMY.scope()}
                data-part="root"
                data-slot="card"
                class={proa::text!("{} {}", style, self.class)}
            >
                {self.children}
            </div>
        }
        .render(cx)
    }
}

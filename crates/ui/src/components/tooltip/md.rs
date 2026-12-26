// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{Tooltip, TooltipContent, TooltipTrigger};
use proa::omit;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Tooltip renders only its trigger content inline — the hover text is dropped.
impl<L: DataLoader, Trigger: MdRenderSync<L>, Content> MdRenderSync<L>
    for Tooltip<Trigger, Content>
{
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.content,
            "Hover-only text is omitted; Markdown renders the trigger label."
        );
        proa::md_sync! { "{self.trigger}" }.render_md(cx)?;
        Ok(())
    }
}

/// TooltipTrigger renders as just its label text — the button chrome is meaningless in markdown.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TooltipTrigger<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        Ok(())
    }
}

/// TooltipContent is hover-only supplementary text — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for TooltipContent<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

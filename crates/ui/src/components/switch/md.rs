// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Markdown rendering for the switch component.

use super::Switch;
use proa::md_sync;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Switch renders as `**Label:** on/off` (label from aria-label or name),
/// or just `on`/`off` when unlabeled.
impl<L: DataLoader> MdRenderSync<L> for Switch {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let state = if self.checked { "on" } else { "off" };
        if let Some(label) = self.aria_label {
            // The labeled form is a block-level `**Label:** state` line.
            cx.md_block_boundary()?;
            md_sync! { "**{label}:** {state}" }.render_md(cx)?;
            cx.md_block_boundary()?;
        } else if let Some(label) = self.name {
            cx.md_block_boundary()?;
            md_sync! { "**{label}:** {state}" }.render_md(cx)?;
            cx.md_block_boundary()?;
        } else {
            // Unlabeled, the bare state is inline text.
            md_sync! { "{state}" }.render_md(cx)?;
        }
        Ok(())
    }
}

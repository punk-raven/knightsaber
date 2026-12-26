// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{CircularProgress, Progress};
use proa::md_sync;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Progress renders as a "Progress: 45%" paragraph.
impl<L: DataLoader> MdRenderSync<L> for Progress {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        if let Some(label) = self.aria_label {
            md_sync! { "{label}: " }.render_md(cx)?;
        } else {
            md_sync! { "Progress: " }.render_md(cx)?;
        }
        md_sync! { "{(self.value.min(100))}%" }.render_md(cx)?;
        cx.md_block_boundary()?;
        Ok(())
    }
}

impl<L: DataLoader> MdRenderSync<L> for CircularProgress {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        if let Some(label) = self.aria_label {
            md_sync! { "{label}: " }.render_md(cx)?;
        } else {
            md_sync! { "Progress: " }.render_md(cx)?;
        }
        md_sync! { "{(self.value.min(100))}%" }.render_md(cx)?;
        cx.md_block_boundary()?;
        Ok(())
    }
}

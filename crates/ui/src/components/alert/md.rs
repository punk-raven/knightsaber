// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{Alert, AlertDescription, AlertTitle, AlertVariant};
use proa::md_sync;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Alert renders as a blockquote with a bold prefix indicating the variant.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Alert<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        if self.variant == AlertVariant::Default {
            md_sync! { "> **Note:** " }.render_md(cx)?;
        } else {
            md_sync! { "> **Warning:** " }.render_md(cx)?;
        }
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        md_sync! { "\n" }.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// AlertTitle renders its children as inline text (consumed by Alert's blockquote).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertTitle<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)
    }
}

/// AlertDescription renders its children as inline text.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDescription<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        md_sync! { " " }.render_md(cx)?;
        self.children.render_md(cx)
    }
}

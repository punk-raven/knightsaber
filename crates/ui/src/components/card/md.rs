// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle};
use proa::{DataLoader, MdRenderSync, WebContext, WriteError};

/// Card separates its content without changing authored heading levels.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Card<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// CardHeader is a passthrough — its children (title, description) handle formatting.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for CardHeader<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// CardTitle renders as an explicit level-two heading.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for CardTitle<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        // Heading levels are explicit; wrapper nesting must not rewrite them.
        cx.md_heading_with(2, |cx| self.children.render_md(cx))
    }
}

/// CardDescription renders as paragraph text.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for CardDescription<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        cx.md_blank_line()?;
        Ok(())
    }
}

/// CardContent is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for CardContent<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        cx.md_blank_line()?;
        Ok(())
    }
}

/// CardFooter is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for CardFooter<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        cx.md_blank_line()?;
        Ok(())
    }
}

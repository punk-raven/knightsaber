// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{
    AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
    AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, AlertDialogTrigger,
};
use proa::md_sync;
use proa::omit;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// AlertDialog renders its content as a plain block — the trigger is interaction chrome and is dropped.
impl<L: DataLoader, Trigger, Content: MdRenderSync<L>> MdRenderSync<L>
    for AlertDialog<Trigger, Content>
{
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.trigger,
            "Markdown renders the panel content without its opening control."
        );
        cx.md_block_boundary()?;
        self.content.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// AlertDialogTrigger is interaction chrome — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for AlertDialogTrigger<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

/// AlertDialogContent renders its children as a plain block.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogContent<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// AlertDialogHeader is a passthrough — its children (title, description) handle formatting.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogHeader<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// AlertDialogTitle renders as a bold line: `**title**`.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogTitle<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        md_sync! { "**{self.children}**" }.render_md(cx)?;
        cx.md_block_boundary()?;
        Ok(())
    }
}

/// AlertDialogDescription renders as a plain paragraph.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogDescription<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// AlertDialogFooter is a passthrough for its children (action/cancel labels).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogFooter<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// AlertDialogAction renders as just its label text (one per line in block context).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogAction<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        if !cx.md_inline() {
            md_sync! { "\n" }.render_md(cx)?;
        }
        Ok(())
    }
}

/// AlertDialogCancel renders as just its label text (one per line in block context).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for AlertDialogCancel<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        if !cx.md_inline() {
            md_sync! { "\n" }.render_md(cx)?;
        }
        Ok(())
    }
}

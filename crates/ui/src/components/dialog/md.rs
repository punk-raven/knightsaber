// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{
    Dialog, DialogButtonTrigger, DialogClose, DialogCloseButton, DialogContent, DialogDescription,
    DialogFooter, DialogHeader, DialogOverlay, DialogTitle, DialogTrigger,
};
use proa::md_sync;
use proa::omit;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Dialog renders its content as a plain block — the trigger is interaction chrome and is dropped.
impl<L: DataLoader, Trigger, Content: MdRenderSync<L>> MdRenderSync<L>
    for Dialog<Trigger, Content>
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

/// DialogTrigger is interaction chrome — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for DialogTrigger<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

/// DialogButtonTrigger is interaction chrome — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for DialogButtonTrigger<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

/// DialogOverlay is visual chrome — renders nothing.
impl<L: DataLoader> MdRenderSync<L> for DialogOverlay {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Ok(())
    }
}

/// DialogContent renders its children as a plain block (close button and size are dropped).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for DialogContent<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.show_close,
            "Panel interaction chrome is omitted from the static document."
        );
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// DialogHeader is a passthrough — its children (title, description) handle formatting.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for DialogHeader<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// DialogTitle renders as a bold line: `**title**`.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for DialogTitle<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        md_sync! { "**{self.children}**" }.render_md(cx)?;
        cx.md_block_boundary()?;
        Ok(())
    }
}

/// DialogDescription renders as a plain paragraph.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for DialogDescription<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// DialogFooter is a passthrough for its children (action buttons render as labels).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for DialogFooter<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// DialogClose is interaction chrome — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for DialogClose<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

/// DialogCloseButton is interaction chrome — renders nothing.
impl<L: DataLoader, C> MdRenderSync<L> for DialogCloseButton<C> {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Interaction labels are omitted from the static document."
        );
        Ok(())
    }
}

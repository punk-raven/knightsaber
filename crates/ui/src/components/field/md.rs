// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Markdown rendering for the field components.

use super::{
    Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel, FieldLegend,
    FieldSeparator, FieldSet, FieldTitle,
};
use proa::md_sync;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// FieldSet is a passthrough container followed by a blank line.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldSet<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// FieldLegend renders as bold text on its own line.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldLegend<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(children) = self.children {
            cx.md_block_boundary()?;
            md_sync! { "**{children}**" }.render_md(cx)?;
            cx.md_block_boundary()?;
        }
        Ok(())
    }
}

/// FieldGroup is a passthrough container.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldGroup<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// Field renders its children (label, control, help text) followed by a
/// blank line separating it from the next field.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Field<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// FieldLabel renders as bold text on its own line, above the control.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldLabel<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(children) = self.children {
            cx.md_block_boundary()?;
            md_sync! { "**{children}**" }.render_md(cx)?;
            cx.md_block_boundary()?;
        }
        Ok(())
    }
}

/// FieldContent is a passthrough container.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldContent<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// FieldTitle renders as inline bold text.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldTitle<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(children) = self.children {
            md_sync! { "**{children}**" }.render_md(cx)?;
        }
        Ok(())
    }
}

/// FieldDescription renders as italic help text.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldDescription<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(children) = self.children {
            cx.md_block_boundary()?;
            md_sync! { "*{children}*" }.render_md(cx)?;
            cx.md_block_boundary()?;
        }
        Ok(())
    }
}

/// FieldError renders as a bold "Error:" prefix with italic message text.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldError<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(children) = self.children {
            cx.md_block_boundary()?;
            md_sync! { "**Error:** *{children}*" }.render_md(cx)?;
            cx.md_block_boundary()?;
        }
        Ok(())
    }
}

/// FieldSeparator renders its centered content as an italic line, or a
/// horizontal rule when it has none.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for FieldSeparator<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        if let Some(children) = self.children {
            md_sync! { "*{children}*" }.render_md(cx)?;
            cx.md_block_boundary()?;
        } else {
            cx.md_hr()?;
        }
        Ok(())
    }
}

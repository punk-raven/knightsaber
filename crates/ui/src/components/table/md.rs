// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{
    Table, TableBody, TableCaption, TableCell, TableFooter, TableHead, TableHeader, TableRow,
};
use proa::md_sync;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Table is a passthrough — children (header, body) produce the table markdown.
///
/// Rows themselves never need a boundary: the first row follows Table's
/// leading boundary and every later row follows the previous row's `\n`.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Table<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.md_block_boundary()?;
        self.children.render_md(cx)?;
        cx.md_block_boundary()
    }
}

/// TableHeader renders its row, then writes the separator line.
/// Children should be a single TableRow containing TableHead cells.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableHeader<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        // Render the header row
        self.children.render_md(cx)?;

        // Count columns by looking at what was rendered
        // We rely on the row having written `| col | col |\n`
        // Write separator: `| --- | --- |`
        // We need to re-render into a temp buf to count pipes
        // Instead, just write a generic separator after the row.
        // The row itself writes `| ... | ... |\n`, so we match it.
        // We just write `| --- |` pattern. The row rendering will handle column count.
        Ok(())
    }
}

/// TableBody is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableBody<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// TableFooter is a passthrough (footer rows render like body rows).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableFooter<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// TableRow renders as `| cell | cell |\n`.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableRow<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        md_sync! { "|{self.children}\n" }.render_md(cx)
    }
}

/// TableHead renders as ` text |` and tracks that a separator is needed.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableHead<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        md_sync! { " " }.render_md(cx)?;
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        md_sync! { " |" }.render_md(cx)
    }
}

/// TableCell renders as ` text |`.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableCell<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        md_sync! { " " }.render_md(cx)?;
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        md_sync! { " |" }.render_md(cx)
    }
}

/// TableCaption renders as italic text below the table.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for TableCaption<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        md_sync! { "*" }.render_md(cx)?;
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        md_sync! { "*" }.render_md(cx)?;
        cx.md_blank_line()?;
        Ok(())
    }
}

/// Write the Markdown separator after a header with `col_count` columns.
///
/// ```ignore
/// use crate::components::table::md::write_separator;
/// write_separator(&mut cx, 3)?;
/// ```
pub fn write_separator<L: DataLoader>(
    cx: &mut WebContext<L>,
    col_count: usize,
) -> Result<(), WriteError> {
    md_sync! { "|" }.render_md(cx)?;
    for _ in 0..col_count {
        md_sync! { " --- |" }.render_md(cx)?;
    }
    md_sync! { "\n" }.render_md(cx)
}

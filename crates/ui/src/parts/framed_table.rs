use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::{Table, TableBody, TableHead, TableHeader, TableRow};

#[derive(Debug, Clone, Copy, Default)]
pub struct Column<'a> {
    pub label: &'a str,
    /// Stands at the right side, like numbers and buttons.
    pub at_end: bool,
}

/// Proa's `Table` in our frame. On a phone each row becomes a card without the header, so a cell
/// that needs its name there starts with [`PhoneLabel`].
#[derive(Debug, Clone, Copy)]
pub struct FramedTable<'a, C> {
    pub columns: &'a [Column<'a>],
    pub rows: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for FramedTable<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { columns, rows } = self;
        html_sync! {
            <div class="pb-table pb-cut">
                {Table {
                    children: Some(html_sync! {
                        {TableHeader {
                            children: Some(TableRow {
                                children: Some(Heads { columns }),
                                ..TableRow::default()
                            }),
                            ..TableHeader::default()
                        }}
                        {TableBody { children: Some(rows), ..TableBody::default() }}
                    }),
                    ..Table::default()
                }}
            </div>
        }
        .render(cx)
    }
}

struct Heads<'a> {
    columns: &'a [Column<'a>],
}

impl<L: DataLoader> WebRenderSync<L> for Heads<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        for column in self.columns {
            TableHead {
                class: column.at_end.then_some("is-end"),
                children: Some(column.label),
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// The name of a cell, only shown on a phone.
#[derive(Debug, Clone, Copy, Default)]
pub struct PhoneLabel<'a>(pub &'a str);

impl<L: DataLoader> WebRenderSync<L> for PhoneLabel<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <span class="pb-phone-only">{self.0} ": "</span>
        }
        .render(cx)
    }
}

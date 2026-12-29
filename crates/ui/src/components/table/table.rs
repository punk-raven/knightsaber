// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Table component implementation
//!
//! Renders a responsive data table with header, body, footer, and caption sections.
use super::recipe::TABLE_RECIPE;
use super::TABLE_ANATOMY;
use proa::html_sync;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};
/// Table component - a responsive data table wrapped in an overflow container
pub struct Table<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The table content
    pub children: Option<C>,
}
impl<C> Default for Table<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Table<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div
                data-scope={TABLE_ANATOMY.scope()}
                data-part="container"
                data-slot="table-container"
                class={TABLE_RECIPE.container}
            >
                <table
                    data-table
                    data-scope={TABLE_ANATOMY.scope()}
                    data-part="root"
                    data-slot="table"
                    class={proa::text!("{} {}", TABLE_RECIPE.root, self.class)}
                >
                    {self.children}
                </table>
            </div>
        }
        .render(cx)
    }
}
/// TableHeader component - groups header rows
pub struct TableHeader<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The header content
    pub children: Option<C>,
}
impl<C> Default for TableHeader<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for TableHeader<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <thead
                data-table-header
                data-scope={TABLE_ANATOMY.scope()}
                data-part="header"
                data-slot="table-header"
                class={proa::text!("{} {}", TABLE_RECIPE.header, self.class)}
            >
                {self.children}
            </thead>
        }
        .render(cx)
    }
}
/// TableBody component - groups body rows
pub struct TableBody<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The body content
    pub children: Option<C>,
}
impl<C> Default for TableBody<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for TableBody<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <tbody
                data-table-body
                data-scope={TABLE_ANATOMY.scope()}
                data-part="body"
                data-slot="table-body"
                class={proa::text!("{} {}", TABLE_RECIPE.body, self.class)}
            >
                {self.children}
            </tbody>
        }
        .render(cx)
    }
}
/// TableRow component - a single table row
pub struct TableRow<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The row content
    pub children: Option<C>,
}
impl<C> Default for TableRow<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for TableRow<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <tr
                data-table-row
                data-scope={TABLE_ANATOMY.scope()}
                data-part="row"
                data-slot="table-row"
                class={proa::text!("{} {}", TABLE_RECIPE.row, self.class)}
            >
                {self.children}
            </tr>
        }
        .render(cx)
    }
}
/// TableHead component - a header cell
pub struct TableHead<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The header cell content
    pub children: Option<C>,
}
impl<C> Default for TableHead<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for TableHead<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <th
                data-table-head
                data-scope={TABLE_ANATOMY.scope()}
                data-part="head"
                data-slot="table-head"
                class={proa::text!("{} {}", TABLE_RECIPE.head, self.class)}
            >
                {self.children}
            </th>
        }
        .render(cx)
    }
}
/// TableCell component - a data cell
pub struct TableCell<C = ()> {
    /// Additional CSS classes
    pub class: Option<&'static str>,
    /// The cell content
    pub children: Option<C>,
}
impl<C> Default for TableCell<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for TableCell<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <td
                data-table-cell
                data-scope={TABLE_ANATOMY.scope()}
                data-part="cell"
                data-slot="table-cell"
                class={proa::text!("{} {}", TABLE_RECIPE.cell, self.class)}
            >
                {self.children}
            </td>
        }
        .render(cx)
    }
}

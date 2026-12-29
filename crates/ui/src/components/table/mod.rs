// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Table component - responsive data table
//!
//! Renders a styled table with header, body, footer, and caption sections.

mod recipe;
mod table;

/// Stable scope/part contract shared by every Table renderer.
pub const TABLE_ANATOMY: crate::components::_proa::Anatomy = crate::components::_proa::Anatomy::new(
    "table",
    &[
        "root",
        "container",
        "header",
        "body",
        "footer",
        "row",
        "head",
        "cell",
        "caption",
    ],
);

pub use table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow};
pub use recipe::{TableRecipe, TABLE_RECIPE};

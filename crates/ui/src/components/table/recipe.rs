// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Table recipe — static named slots for responsive table parts.

use crate::tw_join;

mod base {
    use super::*;

    pub const CONTAINER: &str = tw_join!("relative", "w-full", "overflow-auto");
    pub const ROOT: &str = tw_join!("w-full", "caption-bottom", "text-sm");
    pub const HEADER: &str = "[&_tr]:border-b";
    pub const BODY: &str = "[&_tr:last-child]:border-0";
    pub const ROW: &str = tw_join!(
        "border-b",
        "transition-colors",
        "hover:bg-muted/50",
        "data-[state=selected]:bg-muted"
    );
    pub const HEAD: &str = tw_join!(
        "h-10",
        "px-2",
        "text-left",
        "align-middle",
        "font-medium",
        "text-muted-foreground",
        "[&:has([role=checkbox])]:pr-0",
        "[&>[role=checkbox]]:translate-y-[2px]"
    );
    pub const CELL: &str = tw_join!(
        "p-2",
        "align-middle",
        "[&:has([role=checkbox])]:pr-0",
        "[&>[role=checkbox]]:translate-y-[2px]"
    );
}

/// Static named classes for every Table part.
#[derive(Debug, Clone, Copy)]
pub struct TableRecipe {
    pub container: &'static str,
    pub root: &'static str,
    pub header: &'static str,
    pub body: &'static str,
    pub row: &'static str,
    pub head: &'static str,
    pub cell: &'static str,
}

pub const TABLE_RECIPE: TableRecipe = TableRecipe {
    container: base::CONTAINER,
    root: base::ROOT,
    header: base::HEADER,
    body: base::BODY,
    row: base::ROW,
    head: base::HEAD,
    cell: base::CELL,
};


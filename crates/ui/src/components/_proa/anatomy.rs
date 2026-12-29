// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Stable multipart-component anatomy and allocation-free part identifiers.
//!
//! Recipes own presentation, while an anatomy names the DOM contract shared by
//! static rendering, the delegated runtime, rsjs islands, tests, and external
//! styles. Components should expose the same scope and part names on every
//! render target.

/// The public DOM anatomy for a multipart component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anatomy {
    scope: &'static str,
    parts: &'static [&'static str],
}

impl Anatomy {
    /// Define a component scope and its complete set of public parts.
    pub const fn new(scope: &'static str, parts: &'static [&'static str]) -> Self {
        Self { scope, parts }
    }

    /// Stable value rendered through `data-scope`.
    pub const fn scope(self) -> &'static str {
        self.scope
    }

    /// Stable values accepted by `data-part`.
    pub const fn parts(self) -> &'static [&'static str] {
        self.parts
    }
}

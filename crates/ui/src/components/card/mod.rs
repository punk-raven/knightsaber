// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Card component - container for grouped content
//!
//! Cards organize content into sections with header, body, and footer.

mod card;
mod recipe;

/// Stable scope/part contract shared by every Card renderer.
pub const CARD_ANATOMY: crate::components::_proa::Anatomy = crate::components::_proa::Anatomy::new(
    "card",
    &[
        "root",
        "header",
        "title",
        "description",
        "content",
        "footer",
    ],
);

pub use card::Card;
pub use recipe::{CardRecipe, CardRecipeProps, CardStyle, CARD_RECIPE};

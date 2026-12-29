// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Badge component - displays a small status indicator or label
//!
//! The Badge component is used for highlighting status, categories, or counts.
//! It supports multiple variants for different visual styles.

mod badge;
mod recipe;

// Re-export badge types
pub use badge::Badge;

// Re-export recipe types
pub use recipe::{BadgeRecipe, BadgeRecipeProps, BadgeStyle, BadgeVariant, BADGE_RECIPE};

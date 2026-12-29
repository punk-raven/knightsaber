// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Button component - interactive element for triggering actions
//!
//! The Button component provides a type-safe builder API for creating buttons
//! with various styles, sizes, and states. Styling is handled by the ButtonRecipe
//! system which maps semantic variants to Tailwind CSS classes.

mod button;
mod recipe;

pub use button::{Button, ButtonType, BUTTON_ANATOMY};

pub use recipe::{
    ButtonColor, ButtonRadius, ButtonRecipe, ButtonRecipeProps, ButtonSize,
    ButtonStyle, ButtonVariant, BUTTON_RECIPE,
};

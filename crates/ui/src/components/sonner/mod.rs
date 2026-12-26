// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Sonner - Toast notification component
//!
//! An opinionated toast component inspired by sonner.
//! The `Toaster` renders a container; toasts are created via JavaScript.

mod md;
mod recipe;
mod sonner;

pub use recipe::{
    sonner_recipe, SonnerRecipe, SonnerRecipeProps, SonnerStyle, ToastPosition, ToastVariant,
    SONNER_RECIPE, SONNER_THEME_CSS,
};
pub use sonner::Toaster;

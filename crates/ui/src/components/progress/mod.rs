// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Progress component - displays a progress bar indicating completion percentage
//!
//! The Progress component shows task completion as a horizontal bar.
//! It is a pure CSS component with no JS hydration needed.

mod progress;
mod recipe;

pub use progress::{Progress, PROGRESS_ANATOMY};

pub use recipe::{ProgressRecipe, ProgressRecipeProps, ProgressStyle, PROGRESS_RECIPE};

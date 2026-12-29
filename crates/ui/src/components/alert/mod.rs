// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Alert component - displays a callout for user attention
//!
//! Supports Default and Destructive variants.

mod alert;
mod recipe;

pub use alert::{Alert, AlertDescription};
pub use recipe::{AlertRecipe, AlertRecipeProps, AlertStyle, AlertVariant, ALERT_RECIPE};

// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

#![allow(clippy::module_inception)]
//! Switch component - a sliding toggle control
//!
//! The Switch component provides a toggle that switches between checked and
//! unchecked states, styled as a sliding control similar to iOS-style switches.

use crate::components::_proa::Anatomy;

/// Stable DOM parts exposed by Switch.
pub const SWITCH_ANATOMY: Anatomy = Anatomy::new("switch", &["root", "thumb"]);

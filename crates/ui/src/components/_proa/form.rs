// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Shared form-control state and deterministic accessibility identifiers.

/// State axes owned by a form-control root.
///
/// Parts should read these values from their root instead of accepting their
/// own conflicting flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FormControlState {
    pub invalid: bool,
}

impl FormControlState {
    pub const fn data_invalid(self) -> Option<&'static str> {
        if self.invalid {
            Some("true")
        } else {
            None
        }
    }

    /// Explicit ARIA tokens are required because generic boolean attributes
    /// use HTML presence semantics, which are not valid for ARIA values.
    pub const fn aria_invalid(self) -> &'static str {
        bool_token(self.invalid)
    }
}

const fn bool_token(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

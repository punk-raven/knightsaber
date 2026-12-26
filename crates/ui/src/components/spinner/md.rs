// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::Spinner;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Spinner is visual-only — renders nothing in markdown.
#[proa::content(skip, reason = "Browser-only control has no static document content")]
impl<L: DataLoader> MdRenderSync<L> for Spinner {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Ok(())
    }
}

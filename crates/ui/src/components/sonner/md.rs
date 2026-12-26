// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::Toaster;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Toaster is a JavaScript mount point with no server-rendered content —
/// toasts are created dynamically at runtime, so it renders nothing.
#[proa::content(skip, reason = "Browser-only control has no static document content")]
impl<L: DataLoader> MdRenderSync<L> for Toaster {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Ok(())
    }
}

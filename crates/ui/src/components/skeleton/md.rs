// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::Skeleton;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Skeleton is visual-only — renders nothing in markdown.
impl<L: DataLoader> MdRenderSync<L> for Skeleton {
    fn render_md(self, _cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Ok(())
    }
}

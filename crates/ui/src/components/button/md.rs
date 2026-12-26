// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::Button;
use proa::omit;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Button renders as just its label text — the visual chrome is meaningless in markdown.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Button<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.loading.default,
            "Browser-only decorative control is absent from the static document."
        );
        proa::md_sync! { "{self.children}" }.render_md(cx)?;
        Ok(())
    }
}

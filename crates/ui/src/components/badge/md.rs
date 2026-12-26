// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::Badge;
use proa::WebContext;
use proa::{DataLoader, MdCodeContent, MdRenderSync, WriteError};

impl<L: DataLoader, C: MdCodeContent> MdRenderSync<L> for Badge<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        cx.write_md_inline_code(
            self.children
                .as_ref()
                .map_or("", MdCodeContent::md_code_content),
        )
    }
}

// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

use super::{
    Breadcrumb, BreadcrumbEllipsis, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage,
    BreadcrumbSeparator,
};
use proa::md_sync;
use proa::omit;
use proa::WebContext;
use proa::{DataLoader, MdRenderSync, WriteError};

/// Breadcrumb is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for Breadcrumb<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            "breadcrumb",
            "Browser navigation or action label has no Markdown control."
        );
        self.children.render_md(cx)?;
        cx.md_blank_line()?;
        Ok(())
    }
}

/// BreadcrumbList is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for BreadcrumbList<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// BreadcrumbItem is a passthrough.
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for BreadcrumbItem<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// BreadcrumbLink renders as `[text](url)`.
#[proa::content(
    skip,
    reason = "Markdown delegates validated URL and child-label formatting to the context link writer"
)]
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for BreadcrumbLink<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        if let Some(href) = self.href {
            cx.md_link_with(href, |cx| self.children.render_md(cx))?;
        } else {
            self.children.render_md(cx)?;
        }
        Ok(())
    }
}

/// BreadcrumbPage renders as plain text (current page, no link).
impl<L: DataLoader, C: MdRenderSync<L>> MdRenderSync<L> for BreadcrumbPage<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        self.children.render_md(cx)?;
        Ok(())
    }
}

/// BreadcrumbSeparator renders as ` / `.
impl<L: DataLoader, C> MdRenderSync<L> for BreadcrumbSeparator<C> {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            self.children,
            "Custom browser separator visuals are replaced by a slash in Markdown."
        );
        omit!(
            &super::breadcrumb::CHEVRON_RIGHT_SVG,
            "The separator SVG is replaced by a slash in Markdown."
        );
        md_sync! { " / " }.render_md(cx)
    }
}

/// BreadcrumbEllipsis renders as `...`.
impl<L: DataLoader> MdRenderSync<L> for BreadcrumbEllipsis {
    fn render_md(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        omit!(
            &super::breadcrumb::MORE_HORIZONTAL_SVG,
            "Decorative browser SVG is replaced by the static text representation."
        );
        omit!(
            "More",
            "Browser navigation or action label has no Markdown control."
        );
        md_sync! { "..." }.render_md(cx)
    }
}

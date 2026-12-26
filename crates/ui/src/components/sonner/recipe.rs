// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0

//! Sonner recipe — typed toaster placement and named mount-point slots.
//!
//! Individual toasts are created by the runtime and styled through semantic
//! data attributes in `proa.css`. The server-owned recipe therefore covers
//! the accessible wrapper and the ordered-list mount point.

use proa::shared::attr_value::AttrValue;
use proa::{DataLoader, WebContext, WriteBuf, WriteError};

/// Toast variant determines the runtime icon and color scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastVariant {
    #[default]
    Default,
    Success,
    Error,
    Warning,
    Info,
}

impl ToastVariant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Success => "success",
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// Position of the toaster on the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, proa::ProaVariant)]
#[variant(name = "position", path = "crate::components::_proa::variant_spec")]
pub enum ToastPosition {
    TopLeft,
    TopCenter,
    TopRight,
    #[default]
    BottomRight,
    BottomCenter,
    BottomLeft,
}

impl ToastPosition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopCenter => "top-center",
            Self::TopRight => "top-right",
            Self::BottomRight => "bottom-right",
            Self::BottomCenter => "bottom-center",
            Self::BottomLeft => "bottom-left",
        }
    }

    pub const fn as_y_x(self) -> (&'static str, &'static str) {
        match self {
            Self::TopLeft => ("top", "left"),
            Self::TopCenter => ("top", "center"),
            Self::TopRight => ("top", "right"),
            Self::BottomRight => ("bottom", "right"),
            Self::BottomCenter => ("bottom", "center"),
            Self::BottomLeft => ("bottom", "left"),
        }
    }

    /// CSS is data-attribute-driven, so the axis has no direct utility class.
    pub const fn classes(self) -> &'static str {
        ""
    }
}

/// Optional inputs accepted by [`SonnerRecipe::resolve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SonnerRecipeProps {
    pub position: Option<ToastPosition>,
}

/// Static named slots and defaults for the Toaster mount point.
#[derive(Debug, Clone, Copy)]
pub struct SonnerRecipe {
    pub root: &'static str,
    pub viewport: &'static str,
    position_default: ToastPosition,
}

impl SonnerRecipe {
    pub const fn resolve(&'static self, props: SonnerRecipeProps) -> SonnerStyle {
        let position = match props.position {
            Some(position) => position,
            None => self.position_default,
        };
        SonnerStyle {
            recipe: self,
            position,
        }
    }
}

/// Fully resolved Toaster viewport style and placement.
#[must_use]
#[derive(Debug, Clone, Copy)]
pub struct SonnerStyle {
    recipe: &'static SonnerRecipe,
    position: ToastPosition,
}

impl SonnerStyle {
    pub const fn position(self) -> ToastPosition {
        self.position
    }
}

impl AttrValue for SonnerStyle {
    #[inline(always)]
    fn should_render(&self) -> bool {
        !self.recipe.viewport.is_empty()
    }

    #[inline(always)]
    fn render_attr_value<B: WriteBuf, L: DataLoader>(
        &self,
        cx: &mut WebContext<L, B>,
    ) -> Result<(), WriteError> {
        cx.out.extend_static(self.recipe.viewport.as_bytes())
    }
}

pub const SONNER_RECIPE: SonnerRecipe = SonnerRecipe {
    root: "",
    viewport: "",
    position_default: ToastPosition::BottomRight,
};

pub const fn sonner_recipe() -> &'static SonnerRecipe {
    &SONNER_RECIPE
}

/// CSS variables consumed by the runtime-generated toast stack.
pub const SONNER_THEME_CSS: &str = "[data-sonner-toaster]{--width:356px;--gap:14px;--offset:16px}";

impl crate::components::_proa::variant_spec::ComponentSpec for SonnerRecipe {
    const NAME: &'static str = "Sonner";

    fn base_classes(&self) -> &'static str {
        self.viewport
    }

    fn variant_metadata(&self) -> Vec<crate::components::_proa::variant_spec::VariantMetadata> {
        vec![crate::components::_proa::variant_spec::variant_metadata::<ToastPosition>()]
    }
}

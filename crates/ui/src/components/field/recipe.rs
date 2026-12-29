// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Field recipe — typed root orientation and named compound slots.

use crate::tw_join;
use proa::shared::attr_value::AttrValue;
use proa::{DataLoader, WebContext, WriteBuf, WriteError};

/// Field layout orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldOrientation {
    #[default]
    Vertical,
    Horizontal,
    Responsive,
}

impl FieldOrientation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
            Self::Responsive => "responsive",
        }
    }

    pub const fn classes(self) -> &'static str {
        match self {
            Self::Vertical => FIELD_VERTICAL,
            Self::Horizontal => FIELD_HORIZONTAL,
            Self::Responsive => FIELD_RESPONSIVE,
        }
    }
}

/// Optional author inputs accepted by [`FieldRecipe::resolve`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldRecipeProps {
    pub orientation: Option<FieldOrientation>,
}

/// Named classes for every public and internal styled Field part.
#[derive(Debug, Clone, Copy)]
pub struct FieldRecipe {
    pub root: &'static str,
    pub label: &'static str,
    pub error: &'static str,
    orientation_default: FieldOrientation,
}

impl FieldRecipe {
    pub const fn resolve(&self, props: FieldRecipeProps) -> FieldStyle {
        let orientation = match props.orientation {
            Some(orientation) => orientation,
            None => self.orientation_default,
        };
        FieldStyle {
            root: self.root,
            orientation,
        }
    }
}

/// Fully resolved, zero-allocation Field root style.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldStyle {
    root: &'static str,
    orientation: FieldOrientation,
}

impl FieldStyle {
    pub const fn orientation(self) -> FieldOrientation {
        self.orientation
    }
}

impl AttrValue for FieldStyle {
    #[inline(always)]
    fn should_render(&self) -> bool {
        true
    }

    #[inline(always)]
    fn render_attr_value<B: WriteBuf, L: DataLoader>(
        &self,
        cx: &mut WebContext<L, B>,
    ) -> Result<(), WriteError> {
        cx.out.extend_static(self.root.as_bytes())?;
        cx.out.extend_static(b" ")?;
        cx.out.extend_static(self.orientation.classes().as_bytes())
    }
}

pub const FIELD_ROOT: &str = tw_join!(
    "group/field",
    "flex",
    "gap-2",
    "data-[invalid=true]:[&_[data-slot=field-error]]:block"
);
pub const FIELD_VERTICAL: &str = tw_join!("flex-col", "w-full");
pub const FIELD_HORIZONTAL: &str = tw_join!(
    "flex-row",
    "items-start",
    "[&>[data-slot=label]]:flex-1",
    "[&>[data-slot=label]]:pt-2"
);
pub const FIELD_RESPONSIVE: &str = tw_join!(
    "flex-col",
    "w-full",
    "@md/field-group:flex-row",
    "@md/field-group:items-start",
    "@md/field-group:[&>[data-slot=label]]:flex-1",
    "@md/field-group:[&>[data-slot=label]]:pt-2"
);

pub const FIELD_LABEL: &str = tw_join!(
    "flex",
    "items-center",
    "gap-2",
    "text-sm",
    "leading-none",
    "font-medium",
    "text-foreground",
    "select-none",
    "data-[disabled=true]:pointer-events-none",
    "data-[disabled=true]:opacity-50",
    "data-[checked=true]:rounded-md",
    "data-[checked=true]:bg-accent",
    "data-[checked=true]:border",
    "data-[checked=true]:border-accent"
);
pub const FIELD_ERROR: &str = tw_join!(
    "hidden",
    "text-sm",
    "font-medium",
    "text-destructive",
    "[&_ul]:list-disc",
    "[&_ul]:list-inside"
);

/// Global named-slot Field recipe.
pub const FIELD_RECIPE: FieldRecipe = FieldRecipe {
    root: FIELD_ROOT,
    label: FIELD_LABEL,
    error: FIELD_ERROR,
    orientation_default: FieldOrientation::Vertical,
};



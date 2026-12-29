// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0 AND MIT
// Changed for knightsaber: parts that the panel does not use were removed.

//! Theme configuration for Proa UI
//!
//! Similar to Panda CSS tokens, this module provides a centralized source of truth
//! for all primitive design values: colors, spacing, border radii, typography, etc.
//!
//! These tokens are **primitive values**, not component-specific implementations.
//! Component recipes compose these tokens to create their styling.
//!

/// Background color utilities - compose bg-{color} classes from color tokens
pub mod bg {
    // shadcn semantic colors
    pub const PRIMARY: &str = "bg-primary";
    pub const SECONDARY: &str = "bg-secondary";
    pub const DESTRUCTIVE: &str = "bg-destructive";
}

/// Text color utilities - compose text-{color} classes from color tokens
pub mod text {
    pub const WHITE: &str = "text-white";

    // shadcn semantic colors
    pub const PRIMARY_FOREGROUND: &str = "text-primary-foreground";
    pub const SECONDARY_FOREGROUND: &str = "text-secondary-foreground";
}

/// Hover background utilities - compose hover:bg-{color} classes
pub mod hover_bg {
    // shadcn semantic colors
    pub const PRIMARY_90: &str = "hover:bg-primary/90";
    pub const SECONDARY_80: &str = "hover:bg-secondary/80";
    pub const DESTRUCTIVE_80: &str = "hover:bg-destructive/80";
}

/// Border radius utilities - compose rounded-* classes from radius tokens
pub mod rounded {
    pub const NONE: &str = "rounded-none"; // Radii::NONE
    pub const SM: &str = "rounded-xs"; // Radii::SM
    pub const MD: &str = "rounded-md"; // Radii::MD
    pub const LG: &str = "rounded-lg"; // Radii::LG
    pub const FULL: &str = "rounded-full"; // Radii::FULL
}

/// Font size utilities - control font-size and line-height
pub mod font_size {
    pub const TEXT_SM: &str = "text-sm"; // 0.875rem (14px)
}

/// Font weight utilities - control font-weight
pub mod font_weight {
    pub const FONT_MEDIUM: &str = "font-medium"; // 500
}

/// Spacing utilities - padding classes
pub mod padding {
    pub const PX_3: &str = "px-3";
    pub const PX_4: &str = "px-4";
    pub const PX_6: &str = "px-6";
    pub const PY_2: &str = "py-2";
}

/// Height utilities
pub mod height {
    pub const H_8: &str = "h-8";
    pub const H_9: &str = "h-9";
    pub const H_10: &str = "h-10";
}

/// Transition utilities
pub mod transition {
    pub const TRANSITION_ALL: &str = "transition-all";
}

/// Focus-visible utilities (shadcn style)
pub mod focus_visible {
    pub const OUTLINE_NONE: &str = "outline-hidden";
    pub const BORDER_RING: &str = "focus-visible:border-ring";
    pub const RING_RING: &str = "focus-visible:ring-ring/50";
    pub const RING_3: &str = "focus-visible:ring-[3px]";
}

/// State utilities
pub mod state {
    pub const CURSOR_POINTER: &str = "cursor-pointer";
    pub const DISABLED_OPACITY_50: &str = "disabled:opacity-50";
    pub const DISABLED_POINTER_EVENTS_NONE: &str = "disabled:pointer-events-none";
}

/// Aria-invalid utilities (shadcn style)
pub mod aria_invalid {
    pub const RING_DESTRUCTIVE: &str = "aria-invalid:ring-destructive/20";
    pub const RING_DESTRUCTIVE_DARK: &str = "dark:aria-invalid:ring-destructive/40";
    pub const BORDER_DESTRUCTIVE: &str = "aria-invalid:border-destructive";
}

/// Additional shadcn utilities
pub mod shadcn_utils {
    pub const WHITESPACE_NOWRAP: &str = "whitespace-nowrap";
    pub const SHRINK_0: &str = "shrink-0";
    pub const GAP_1_5: &str = "gap-1.5";
    pub const GAP_2: &str = "gap-2";
    pub const ITEMS_CENTER: &str = "items-center";
    pub const JUSTIFY_CENTER: &str = "justify-center";
    pub const INLINE_FLEX: &str = "inline-flex";

    // SVG styling
    pub const SVG_POINTER_EVENTS_NONE: &str = "[&_svg]:pointer-events-none";
    pub const SVG_SIZE_4: &str = "[&_svg:not([class*='size-'])]:size-4";
    pub const SVG_SHRINK_0: &str = "[&_svg]:shrink-0";
}

/// Helper macro to build Tailwind class strings from tokens with spaces
///
/// Like `const_format::concatcp!()` but automatically adds spaces between arguments.
/// Perfect for composing multiple Tailwind utility classes.
///
/// # Example
/// ```ignore
/// use crate::tw_join;
/// const CLASSES: &str = tw_join!(bg::PRIMARY, text::WHITE, hover_bg::PRIMARY_90);
/// // Expands to: concatcp!(bg::PRIMARY, " ", text::WHITE, " ", hover_bg::PRIMARY_90)
/// ```
#[macro_export]
macro_rules! tw_join {
    ($first:expr $(, $rest:expr)* $(,)?) => {
        const_format::concatcp!($first $(, " ", $rest)*)
    };
}

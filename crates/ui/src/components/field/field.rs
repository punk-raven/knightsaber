// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0 AND MIT
// Changed for knightsaber: parts that the panel does not use were removed.

//! Field component implementation
//!
//! Composable form field components for building accessible forms.
//! Based on shadcn/ui Field component.
use super::recipe::{FieldOrientation, FieldRecipeProps, FIELD_RECIPE};
use super::FIELD_ANATOMY;
use proa::html_sync;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};
/// Field component - wrapper for form field with label, input, and helpers
///
/// # Example
///
/// ```ignore
/// use crate::components::{Field, FieldOrientation};
///
/// html_sync! {
///     {Field {
///         orientation: FieldOrientation::Vertical,
///         invalid: false,
///         children: Some(html_sync! {
///             // FieldLabel, Input, FieldDescription, FieldError
///         }),
///         ..Default::default()
///     }}
/// }
/// ```
pub struct Field<C = ()> {
    /// Layout orientation
    pub orientation: FieldOrientation,
    /// Whether the field is in invalid state
    pub invalid: bool,
    /// Additional classes
    pub class: Option<&'static str>,
    /// Children content
    pub children: Option<C>,
}
impl<C> Default for Field<C> {
    fn default() -> Self {
        Self {
            orientation: FieldOrientation::Vertical,
            invalid: false,
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Field<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = FIELD_RECIPE.resolve(FieldRecipeProps {
            orientation: Some(self.orientation),
        });
        let state = crate::components::_proa::FormControlState {
            invalid: self.invalid,
        };
        html_sync! {
            <div
                data-field
                data-scope={FIELD_ANATOMY.scope()}
                data-part="root"
                data-slot="field"
                role="group"
                data-orientation={style.orientation().as_str()}
                data-invalid={state.data_invalid()}
                aria-invalid={state.aria_invalid()}
                class={proa::text!("{} {}", style, self.class)}
            >
                {self.children}
            </div>
        }
        .render(cx)
    }
}
/// FieldLabel component - accessible label for form controls
///
/// # Example
///
/// ```ignore
/// use crate::components::FieldLabel;
///
/// html_sync! {
///     {FieldLabel {
///         for_id: Some("email"),
///         disabled: false,
///         checked: false,
///         children: Some("Email"),
///         ..Default::default()
///     }}
/// }
/// ```
pub struct FieldLabel<C = ()> {
    /// ID of the form element this label is for
    pub for_id: Option<&'static str>,
    /// Whether the associated control is disabled
    pub disabled: bool,
    /// Whether the associated control is checked (for checkbox/radio)
    pub checked: bool,
    /// Additional classes
    pub class: Option<&'static str>,
    /// Children content
    pub children: Option<C>,
}
impl<C> Default for FieldLabel<C> {
    fn default() -> Self {
        Self {
            for_id: None,
            disabled: false,
            checked: false,
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for FieldLabel<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let disabled_attr = if self.disabled { Some("true") } else { None };
        let checked_attr = if self.checked { Some("true") } else { None };
        html_sync! {
            <label
                data-scope={FIELD_ANATOMY.scope()}
                data-part="label"
                data-slot="label"
                for={self.for_id}
                data-disabled={disabled_attr}
                data-checked={checked_attr}
                class={proa::text!("{} {}", FIELD_RECIPE.label, self.class)}
            >
                {self.children}
            </label>
        }
        .render(cx)
    }
}
/// FieldError component - accessible error message container
///
/// Hidden by default, shown when parent Field has `data-invalid="true"`.
///
/// # Example
///
/// ```ignore
/// use crate::components::FieldError;
///
/// html_sync! {
///     {FieldError {
///         children: Some("This field is required"),
///         ..Default::default()
///     }}
/// }
/// ```
pub struct FieldError<C = ()> {
    /// Additional classes
    pub class: Option<&'static str>,
    /// Children content (single error message or list)
    pub children: Option<C>,
}
impl<C> Default for FieldError<C> {
    fn default() -> Self {
        Self {
            class: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for FieldError<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div
                data-scope={FIELD_ANATOMY.scope()}
                data-part="error"
                data-slot="field-error"
                role="alert"
                class={proa::text!("{} {}", FIELD_RECIPE.error, self.class)}
            >
                {self.children}
            </div>
        }
        .render(cx)
    }
}

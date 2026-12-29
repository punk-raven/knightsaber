// SPDX-FileCopyrightText: 2026 Proa Labs, Inc.
// SPDX-License-Identifier: Apache-2.0
// Changed for knightsaber: parts that the panel does not use were removed.

//! Button component implementation
use super::recipe::{
    ButtonColor, ButtonRadius, ButtonRecipeProps, ButtonSize, ButtonVariant, BUTTON_RECIPE,
};
use proa::html_sync;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError};

/// Stable DOM contract for Button across Rust and generated render targets.
pub const BUTTON_ANATOMY: crate::components::_proa::Anatomy = crate::components::_proa::Anatomy::new("button", &["root"]);

/// Button type for form behavior
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonType {
    Button,
    Submit,
    Reset,
}
impl ButtonType {
    pub const fn as_str(&self) -> &'static str {
        match self {
            ButtonType::Button => "button",
            ButtonType::Submit => "submit",
            ButtonType::Reset => "reset",
        }
    }
}
/// Type-safe Button component using ButtonRecipe.
///
/// Generic over the children type `C`, which can be any type implementing
/// `WebRenderSync<L>`. This allows using `html_sync! { ... }` directly as children.
///
/// The button supports four independent styling dimensions:
/// - **size**: Sm, Md, Lg, Icon (controls height and padding)
/// - **color**: Primary, Secondary, Destructive (semantic color meaning)
/// - **variant**: Solid, Outline, Ghost (visual style)
/// - **radius**: None, Sm, Md, Lg, Full (border radius)
///
/// # Example
///
/// ```ignore
/// use crate::components::{Button, ButtonColor, ButtonVariant, ButtonSize};
/// use proa::html_sync;
///
/// html_sync! {
///     <div>
///         {Button {
///             color: Some(ButtonColor::Destructive),
///             variant: Some(ButtonVariant::Outline),
///             size: Some(ButtonSize::Lg),
///             children: Some(html_sync!{ "Delete" }),
///             ..Button::default()
///         }}
///     </div>
/// }.render(cx);
/// ```
pub struct Button<C = ()> {
    pub size: Option<ButtonSize>,
    pub color: Option<ButtonColor>,
    pub variant: Option<ButtonVariant>,
    pub radius: Option<ButtonRadius>,
    pub disabled: bool,
    pub button_type: ButtonType,
    pub class: Option<&'static str>,
    pub id: Option<&'static str>,
    pub children: Option<C>,
}
impl<C> Default for Button<C>
where
    C: Default,
{
    fn default() -> Self {
        Self {
            size: None,
            color: None,
            variant: None,
            radius: None,
            disabled: false,
            button_type: ButtonType::Button,
            class: None,
            id: None,
            children: None,
        }
    }
}
impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Button<C> {
    #[inline(always)]
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = BUTTON_RECIPE.resolve(ButtonRecipeProps {
            size: self.size,
            color: self.color,
            variant: self.variant,
            radius: self.radius,
        });
        html_sync! {
            <button
                data-button
                data-scope={BUTTON_ANATOMY.scope()}
                data-part="root"
                data-slot="button"
                data-size={style.size().as_str()}
                data-color={style.color().as_str()}
                data-variant={style.variant().as_str()}
                data-radius={style.radius().as_str()}
                type={self.button_type.as_str()}
                class={proa::text!("{} {}", style, self.class)}
                id={self.id}
                disabled={self.disabled}
            >
                {self.children}
            </button>
        }
        .render(cx)
    }
}

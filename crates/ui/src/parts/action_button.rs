use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::{
    BUTTON_ANATOMY, BUTTON_RECIPE, ButtonColor, ButtonRecipeProps, ButtonSize, ButtonVariant,
};

/// Sends its form together with a value of its own, which tells the server what was chosen.
/// Proa's `Button` has neither `name` nor `value`; everything else looks the same.
#[derive(Debug, Clone, Copy)]
pub struct ActionButton<'a, C = ()> {
    pub name: &'a str,
    pub value: &'a str,
    pub size: Option<ButtonSize>,
    pub color: Option<ButtonColor>,
    pub variant: Option<ButtonVariant>,
    /// For a button that stays pressed. `None` for every other one.
    pub pressed: Option<bool>,
    pub children: C,
}

impl<'a, C> ActionButton<'a, C> {
    /// The quiet look, for one of several choices.
    pub const fn new(name: &'a str, value: &'a str, children: C) -> Self {
        Self {
            name,
            value,
            size: None,
            color: Some(ButtonColor::Secondary),
            variant: Some(ButtonVariant::Outline),
            pressed: None,
            children,
        }
    }
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for ActionButton<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = BUTTON_RECIPE.resolve(ButtonRecipeProps {
            size: self.size,
            color: self.color,
            variant: self.variant,
            radius: None,
        });
        let pressed = self.pressed.map(|is| if is { "true" } else { "false" });
        html_sync! {
            <button
                data-button
                data-scope={BUTTON_ANATOMY.scope()}
                data-part="root"
                data-slot="button"
                data-size={style.size().as_str()}
                data-color={style.color().as_str()}
                data-variant={style.variant().as_str()}
                type="submit"
                class={style}
                name={self.name}
                value={self.value}
                aria-pressed={pressed}
            >
                {self.children}
            </button>
        }
        .render(cx)
    }
}

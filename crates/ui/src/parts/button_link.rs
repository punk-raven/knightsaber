use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::{
    BUTTON_ANATOMY, BUTTON_RECIPE, ButtonColor, ButtonRecipeProps, ButtonSize, ButtonVariant,
};

/// A link that looks like Proa's `Button`, which has no `href`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ButtonLink<'a, C = ()> {
    pub href: &'a str,
    /// Keeps the focus on it when a script takes over another page.
    pub id: Option<&'a str>,
    pub size: Option<ButtonSize>,
    pub color: Option<ButtonColor>,
    pub variant: Option<ButtonVariant>,
    /// Names the link when its text alone does not, as in a table with many "View log" links.
    pub aria_label: Option<&'a str>,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for ButtonLink<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let style = BUTTON_RECIPE.resolve(ButtonRecipeProps {
            size: self.size,
            color: self.color,
            variant: self.variant,
            radius: None,
        });
        html_sync! {
            <a
                id={self.id}
                data-button
                data-scope={BUTTON_ANATOMY.scope()}
                data-part="root"
                data-slot="button"
                data-size={style.size().as_str()}
                data-color={style.color().as_str()}
                data-variant={style.variant().as_str()}
                href={self.href}
                class={style}
                aria-label={self.aria_label}
            >
                {self.children}
            </a>
        }
        .render(cx)
    }
}

use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::SWITCH_ANATOMY;

/// A switch that sends its form when it is pressed. Proa's `Switch` needs a script for that.
#[derive(Debug, Clone, Copy)]
pub struct SwitchButton<'a> {
    pub is_on: bool,
    /// The id of the form that it sends, which can stand elsewhere on the page.
    pub form: Option<&'a str>,
    pub name: &'a str,
    pub value: &'a str,
    pub aria_label: &'a str,
    /// For something that cannot be switched.
    pub disabled: bool,
}

impl<L: DataLoader> WebRenderSync<L> for SwitchButton<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = SWITCH_ANATOMY.scope();
        let (checked, state) = if self.is_on {
            ("true", "checked")
        } else {
            ("false", "unchecked")
        };
        html_sync! {
            <button
                type="submit"
                form={self.form}
                role="switch"
                aria-checked={checked}
                aria-label={self.aria_label}
                disabled={self.disabled}
                name={self.name}
                value={self.value}
                data-switch
                data-scope={scope}
                data-part="root"
                data-state={state}
            >
                <span data-switch-thumb data-scope={scope} data-part="thumb" data-state={state}></span>
            </button>
        }
        .render(cx)
    }
}

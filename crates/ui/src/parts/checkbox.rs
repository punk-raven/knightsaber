use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;

pub const CHECKBOX_ANATOMY: Anatomy = Anatomy::new("checkbox", &["root", "input", "label"]);

/// A native checkbox with its text, which can be clicked as well. Sent as `name=on` when ticked.
#[derive(Debug, Clone, Copy)]
pub struct Checkbox<'a, C> {
    pub name: &'a str,
    pub checked: bool,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Checkbox<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = CHECKBOX_ANATOMY.scope();
        html_sync! {
            <label data-scope={scope} data-part="root">
                <input
                    type="checkbox"
                    data-scope={scope}
                    data-part="input"
                    name={self.name}
                    value="on"
                    checked={self.checked}
                />
                <span data-scope={scope} data-part="label">{self.children}</span>
            </label>
        }
        .render(cx)
    }
}

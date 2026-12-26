use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

/// The small mark in front of a state.
#[derive(Debug, Clone, Copy)]
pub struct Dot;

impl<L: DataLoader> WebRenderSync<L> for Dot {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <span class="pb-dot"></span>
        }
        .render(cx)
    }
}

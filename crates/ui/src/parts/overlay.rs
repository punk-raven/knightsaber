use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;

pub const OVERLAY_ANATOMY: Anatomy = Anatomy::new("overlay", &["root", "content"]);

/// A dialog that is a page of its own, so that it needs no script. What is behind it should be
/// `inert`. The link in it with `data-close` leaves it, which the Escape key does too.
#[derive(Debug, Clone, Copy)]
pub struct Overlay<'a, C> {
    /// The id of the title inside.
    pub labelled_by: &'a str,
    /// For a question before something is deleted. It is smaller and red.
    pub is_danger: bool,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Overlay<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = OVERLAY_ANATOMY.scope();
        let tone = if self.is_danger { "danger" } else { "plain" };
        html_sync! {
            <div data-scope={scope} data-part="root">
                <section
                    data-scope={scope}
                    data-part="content"
                    data-tone={tone}
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby={self.labelled_by}
                >
                    {self.children}
                </section>
            </div>
        }
        .render(cx)
    }
}

use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;
use crate::icons::SEARCH;

pub const EMPTY_STATE_ANATOMY: Anatomy =
    Anatomy::new("empty-state", &["root", "icon", "title", "description"]);

/// Says why a list is empty and what to do about it.
#[derive(Debug, Clone, Copy, Default)]
pub struct EmptyState<'a> {
    pub title: &'a str,
    pub description: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for EmptyState<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = EMPTY_STATE_ANATOMY.scope();
        html_sync! {
            <div data-scope={scope} data-part="root">
                <div data-scope={scope} data-part="icon">{StaticRaw(SEARCH)}</div>
                <p data-scope={scope} data-part="title">{self.title}</p>
                <p data-scope={scope} data-part="description">{self.description}</p>
            </div>
        }
        .render(cx)
    }
}

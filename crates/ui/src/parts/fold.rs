use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;
use crate::icons::CHEVRON;

pub const FOLD_ANATOMY: Anatomy = Anatomy::new("fold", &["root", "trigger", "content"]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldLook {
    /// A box of its own on the page.
    Box,
    /// Only a line of text, for details inside of something else.
    Line,
    /// A small button, with the content below everything that stands on its line. Its parent has to
    /// be a flex box that wraps.
    Button,
}

impl FoldLook {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Line => "line",
            Self::Button => "button",
        }
    }
}

/// Opens and closes what is under its title. A native element, so it needs no script, and the
/// browser opens it when a search on the page finds something inside.
#[derive(Debug, Clone, Copy)]
pub struct Fold<'a, T, C> {
    pub id: Option<&'a str>,
    pub look: FoldLook,
    pub title: T,
    pub children: C,
}

impl<L: DataLoader, T: WebRenderSync<L>, C: WebRenderSync<L>> WebRenderSync<L> for Fold<'_, T, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = FOLD_ANATOMY.scope();
        let is_button = self.look == FoldLook::Button;
        html_sync! {
            <details data-scope={scope} data-part="root" data-look={self.look.as_str()} id={self.id}>
                <summary
                    data-scope={scope}
                    data-part="trigger"
                    data-button={is_button.then_some("")}
                    data-size={is_button.then_some("sm")}
                >
                    {StaticRaw(CHEVRON)}
                    {self.title}
                </summary>
                <div data-scope={scope} data-part="content">{self.children}</div>
            </details>
        }
        .render(cx)
    }
}

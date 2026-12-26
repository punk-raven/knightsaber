use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

/// Two letters that stand for a provider beside its name.
#[derive(Debug, Clone, Copy)]
pub struct LetterTile<'a> {
    pub letters: &'a str,
    pub tone: TileTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileTone {
    On,
    Off,
    Bad,
}

impl TileTone {
    const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Bad => "bad",
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for LetterTile<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <span class="pb-tile" data-tone={self.tone.as_str()} aria-hidden="true">{self.letters}</span>
        }
        .render(cx)
    }
}

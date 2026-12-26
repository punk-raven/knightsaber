use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;

pub const STAT_TILE_ANATOMY: Anatomy = Anatomy::new("stat-tile", &["root", "label", "value"]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatTone {
    #[default]
    Plain,
    Bad,
}

impl StatTone {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Bad => "bad",
        }
    }
}

/// One number with its name, such as Runs, Tokens, Cost or Failed. Belongs in a `<dl>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatTile<'a> {
    pub label: &'a str,
    pub value: &'a str,
    /// Stands small behind the value, such as the limit that it has.
    pub note: Option<&'a str>,
    pub tone: StatTone,
}

impl<L: DataLoader> WebRenderSync<L> for StatTile<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = STAT_TILE_ANATOMY.scope();
        html_sync! {
            <div data-scope={scope} data-part="root" data-tone={self.tone.as_str()}>
                <dt data-scope={scope} data-part="label">{self.label}</dt>
                <dd data-scope={scope} data-part="value">
                    {self.value}
                    {if let Some(note) = self.note {
                        html_sync! { <small>" " {note}</small> }.render(cx)?;
                    }}
                </dd>
            </div>
        }
        .render(cx)
    }
}

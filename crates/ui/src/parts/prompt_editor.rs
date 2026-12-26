use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::TextArea;
use crate::components::Anatomy;

pub const PROMPT_EDITOR_ANATOMY: Anatomy = Anatomy::new(
    "prompt-editor",
    &["root", "bar", "label", "modes", "mode", "view"],
);

/// A text area for Markdown with Write and Preview. The preview is the HTML that `preview_url`
/// answers to a POST with the text in `text`; the server must escape raw HTML in it.
#[derive(Debug, Clone, Copy, Default)]
pub struct PromptEditor<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub label: &'a str,
    pub value: &'a str,
    pub preview_url: &'a str,
    pub invalid: bool,
    pub described_by: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for PromptEditor<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = PROMPT_EDITOR_ANATOMY.scope();
        html_sync! {
            <div data-scope={scope} data-part="root" data-preview-url={self.preview_url}>
                <div data-scope={scope} data-part="bar">
                    <label data-scope={scope} data-part="label" for={self.id}>{self.label}</label>
                    <div data-scope={scope} data-part="modes" role="group" aria-label="Prompt view">
                        <button
                            type="button"
                            data-scope={scope}
                            data-part="mode"
                            data-mode="write"
                            aria-pressed="true"
                        >
                            "Write"
                        </button>
                        <button
                            type="button"
                            data-scope={scope}
                            data-part="mode"
                            data-mode="preview"
                            aria-pressed="false"
                        >
                            "Preview"
                        </button>
                    </div>
                </div>
                {TextArea {
                    id: Some(self.id),
                    name: Some(self.name),
                    value: self.value,
                    invalid: self.invalid,
                    described_by: self.described_by,
                    ..TextArea::default()
                }}
                <div
                    data-scope={scope}
                    data-part="view"
                    role="region"
                    aria-label="Preview"
                    aria-live="polite"
                    tabindex="0"
                    hidden
                ></div>
            </div>
        }
        .render(cx)
    }
}

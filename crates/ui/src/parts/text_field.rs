use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::flag;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextKind {
    #[default]
    Plain,
    /// The name of a model or something else that no browser should correct or fill in.
    Code,
    /// The password of this server. The cursor starts here.
    Password,
    /// A key for another service. No password manager should offer or keep it.
    Secret,
}

/// One line of text.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextField<'a> {
    pub kind: TextKind,
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub value: Option<&'a str>,
    pub placeholder: Option<&'a str>,
    pub max_length: Option<u32>,
    pub required: bool,
    pub autofocus: bool,
    pub disabled: bool,
    pub invalid: bool,
    pub aria_label: Option<&'a str>,
    pub described_by: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for TextField<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let is_password = self.kind == TextKind::Password;
        let is_hidden = is_password || self.kind == TextKind::Secret;
        let is_code = matches!(self.kind, TextKind::Code | TextKind::Secret);
        let max_length = self.max_length.map(|length| length.to_string());
        html_sync! {
            <input
                type={if is_hidden { "password" } else { "text" }}
                id={self.id}
                name={self.name}
                value={self.value}
                placeholder={self.placeholder}
                maxlength={max_length.as_deref()}
                autocomplete={match self.kind {
                    TextKind::Plain => None,
                    TextKind::Code | TextKind::Secret => Some("off"),
                    TextKind::Password => Some("current-password"),
                }}
                autocapitalize={is_code.then_some("none")}
                spellcheck={is_code.then_some("false")}
                autofocus={is_password || self.autofocus}
                disabled={self.disabled}
                required={self.required}
                aria-label={self.aria_label}
                aria-describedby={self.described_by}
                aria-invalid={flag(self.invalid)}
                data-input
                data-slot="input"
            />
        }
        .render(cx)
    }
}

/// Several lines of text.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextArea<'a> {
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub value: &'a str,
    pub placeholder: Option<&'a str>,
    pub required: bool,
    pub disabled: bool,
    pub invalid: bool,
    pub aria_label: Option<&'a str>,
    pub described_by: Option<&'a str>,
}

impl<L: DataLoader> WebRenderSync<L> for TextArea<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <textarea
                id={self.id}
                name={self.name}
                placeholder={self.placeholder}
                disabled={self.disabled}
                required={self.required}
                aria-label={self.aria_label}
                aria-describedby={self.described_by}
                aria-invalid={flag(self.invalid)}
                data-textarea
                data-slot="textarea"
            >
                {self.value}
            </textarea>
        }
        .render(cx)
    }
}

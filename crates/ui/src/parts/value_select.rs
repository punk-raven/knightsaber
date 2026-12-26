use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::flag;

#[derive(Debug, Clone, Copy, Default)]
pub struct ValueOption<'a> {
    pub value: &'a str,
    pub label: &'a str,
    pub disabled: bool,
}

/// Options under one heading, or without a heading when `label` is `None`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValueGroup<'a> {
    pub label: Option<&'a str>,
    pub options: &'a [ValueOption<'a>],
}

/// The browser's own dropdown in our look, with options that are only known at run time.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValueSelect<'a> {
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub groups: &'a [ValueGroup<'a>],
    /// Stays selected even if no option has it any more. Otherwise the browser would silently
    /// pick the first option, and saving the form would change the setting.
    pub value: Option<&'a str>,
    pub placeholder: Option<&'a str>,
    pub disabled: bool,
    pub required: bool,
    pub invalid: bool,
    pub aria_label: Option<&'a str>,
    pub described_by: Option<&'a str>,
}

struct Choice<'a> {
    option: ValueOption<'a>,
    selected: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Choice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <option
                value={self.option.value}
                disabled={self.option.disabled}
                selected={self.selected}
            >
                {self.option.label}
            </option>
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for ValueSelect<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let mut options = self.groups.iter().flat_map(|group| group.options);
        let gone = self
            .value
            .filter(|value| !options.any(|option| option.value == *value));
        html_sync! {
            <select
                id={self.id}
                name={self.name}
                disabled={self.disabled}
                required={self.required}
                aria-label={self.aria_label}
                aria-describedby={self.described_by}
                aria-invalid={flag(self.invalid)}
                data-select
                data-slot="select"
            >
                {if let Some(placeholder) = self.placeholder {
                    html_sync! {
                        <option value="" disabled selected={self.value.is_none()}>
                            {placeholder}
                        </option>
                    }.render(cx)?;
                }}
                {if let Some(value) = gone {
                    html_sync! {
                        <option value={value} selected>
                            {value} " (gone)"
                        </option>
                    }.render(cx)?;
                }}
                {for group in self.groups {
                    let choices = group.options.iter().map(|option| Choice {
                        option: *option,
                        selected: self.value == Some(option.value),
                    });
                    if let Some(label) = group.label {
                        html_sync! {
                            <optgroup label={label}>
                                {for choice in choices { choice.render(cx)?; }}
                            </optgroup>
                        }.render(cx)?;
                    } else {
                        for choice in choices { choice.render(cx)?; }
                    }
                }}
            </select>
        }
        .render(cx)
    }
}

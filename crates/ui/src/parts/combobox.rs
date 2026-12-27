use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::flag;
use crate::components::Anatomy;
use crate::icons::CHEVRON;

pub const COMBOBOX_ANATOMY: Anatomy = Anatomy::new(
    "combobox",
    &[
        "root", "control", "input", "arrow", "popup", "list", "option", "note", "empty", "status",
    ],
);

#[derive(Debug, Clone, Copy, Default)]
pub struct ComboboxOption<'a> {
    pub value: &'a str,
    pub label: &'a str,
    /// Stands next to the label and is searched too.
    pub note: Option<&'a str>,
}

/// One choice from a long list, with a field to search it. It is a plain dropdown that `parts.js`
/// puts the field in front of, so forms and pages without a script see only the dropdown.
#[derive(Debug, Clone, Copy)]
pub struct Combobox<'a> {
    /// Also starts the id of the list.
    pub id: &'a str,
    pub name: &'a str,
    pub options: &'a [ComboboxOption<'a>],
    pub value: &'a str,
    /// Told when nothing matches what was typed.
    pub empty: &'a str,
    pub autofocus: bool,
    pub invalid: bool,
    pub aria_label: Option<&'a str>,
    pub described_by: Option<&'a str>,
}

impl Default for Combobox<'_> {
    fn default() -> Self {
        Self {
            id: "combobox",
            name: "combobox",
            options: &[],
            value: "",
            empty: "Nothing matches",
            autofocus: false,
            invalid: false,
            aria_label: None,
            described_by: None,
        }
    }
}

struct Choice<'a> {
    option: &'a ComboboxOption<'a>,
    selected: bool,
}

impl<L: DataLoader> WebRenderSync<L> for Choice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ComboboxOption { value, label, note } = *self.option;
        html_sync! {
            <option value={value} data-label={label} data-note={note} selected={self.selected}>
                {label}
                {if let Some(note) = note {
                    html_sync! { " - " {note} }.render(cx)?;
                }}
            </option>
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for Combobox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = COMBOBOX_ANATOMY.scope();
        let list = proa::text!("{}-list", self.id);
        html_sync! {
            <div data-scope={scope} data-part="root">
                <select
                    id={self.id}
                    name={self.name}
                    autofocus={self.autofocus}
                    aria-label={self.aria_label}
                    aria-describedby={self.described_by}
                    aria-invalid={flag(self.invalid)}
                    data-select
                    data-slot="select"
                >
                    {for option in self.options {
                        Choice { option, selected: option.value == self.value }.render(cx)?;
                    }}
                </select>
                <template>
                    <div data-scope={scope} data-part="control">
                        <input
                            type="text"
                            data-scope={scope}
                            data-part="input"
                            data-input
                            data-slot="input"
                            role="combobox"
                            aria-label={self.aria_label}
                            aria-describedby={self.described_by}
                            aria-invalid={flag(self.invalid)}
                            aria-autocomplete="list"
                            aria-expanded="false"
                            aria-controls={list}
                            autocomplete="off"
                            autocapitalize="none"
                            spellcheck="false"
                        />
                        <span data-scope={scope} data-part="arrow">{StaticRaw(CHEVRON)}</span>
                    </div>
                    <div data-scope={scope} data-part="popup" popover="manual">
                        <ul data-scope={scope} data-part="list" role="listbox" id={proa::text!("{}-list", self.id)}></ul>
                        <p data-scope={scope} data-part="empty" hidden>{self.empty}</p>
                    </div>
                    <span data-scope={scope} data-part="status" role="status"></span>
                </template>
            </div>
        }
        .render(cx)
    }
}

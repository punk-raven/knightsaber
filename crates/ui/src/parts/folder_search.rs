use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::flag;
use crate::components::Anatomy;

pub const FOLDER_SEARCH_ANATOMY: Anatomy = Anatomy::new(
    "folder-search",
    &[
        "root",
        "control",
        "chips",
        "chip",
        "chip-text",
        "chip-remove",
        "input",
        "popup",
        "list",
        "option",
        "empty",
        "status",
    ],
);

const CROSS: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg>"#;

/// Search with several picks. Each pick is a chip with a hidden input, so a plain form sends them
/// all under `name`. `parts.js` adds the suggestion list; without it the browser's own suggestions
/// still work and one typed pattern is sent.
#[derive(Debug, Clone, Copy)]
pub struct FolderSearch<'a, S> {
    /// Also starts the ids of the list and the suggestions.
    pub id: &'a str,
    pub name: &'a str,
    pub picked: &'a [S],
    pub folders: &'a [S],
    pub placeholder: &'a str,
    /// What is searched, for one and for many of them.
    pub noun: (&'a str, &'a str),
    pub invalid: bool,
}

impl<S> Default for FolderSearch<'_, S> {
    fn default() -> Self {
        Self {
            id: "folders",
            name: "folders",
            picked: &[],
            folders: &[],
            placeholder: "Search folders…",
            noun: ("folder", "folders"),
            invalid: false,
        }
    }
}

struct Chip<'a> {
    name: &'a str,
    pattern: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Chip<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = FOLDER_SEARCH_ANATOMY.scope();
        html_sync! {
            <li data-scope={scope} data-part="chip">
                <span data-scope={scope} data-part="chip-text">{self.pattern}</span>
                <input
                    type="hidden"
                    name={self.name}
                    value={self.pattern}
                />
                <button
                    type="button"
                    data-scope={scope}
                    data-part="chip-remove"
                    aria-label={proa::text!("Remove {}", self.pattern)}
                >
                    {StaticRaw(CROSS)}
                </button>
            </li>
        }
        .render(cx)
    }
}

impl<L: DataLoader, S: AsRef<str>> WebRenderSync<L> for FolderSearch<'_, S> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = FOLDER_SEARCH_ANATOMY.scope();
        let (one, many) = self.noun;
        html_sync! {
            <div
                data-scope={scope}
                data-part="root"
                data-noun={one}
                data-invalid={flag(self.invalid)}
            >
                <div data-scope={scope} data-part="control">
                    <ul data-scope={scope} data-part="chips" aria-label={proa::text!("Picked {}", many)}>
                        {for pattern in self.picked {
                            Chip {
                                name: self.name,
                                pattern: pattern.as_ref(),
                            }
                            .render(cx)?;
                        }}
                    </ul>
                    <input
                        type="text"
                        data-scope={scope}
                        data-part="input"
                        id={self.id}
                        name={self.name}
                        aria-invalid={flag(self.invalid)}
                        list={proa::text!("{}-suggestions", self.id)}
                        placeholder={self.placeholder}
                        autocomplete="off"
                        autocapitalize="none"
                        spellcheck="false"
                    />
                </div>
                <div data-scope={scope} data-part="popup" hidden>
                    <ul
                        data-scope={scope}
                        data-part="list"
                        role="listbox"
                        id={proa::text!("{}-list", self.id)}
                        aria-label={many}
                    ></ul>
                    <p data-scope={scope} data-part="empty" hidden>"No " {one} " with this name"</p>
                </div>
                <span data-scope={scope} data-part="status" role="status"></span>
                <datalist id={proa::text!("{}-suggestions", self.id)}>
                    {for folder in self.folders {
                        html_sync! {
                            <option value={folder.as_ref()}></option>
                        }.render(cx)?;
                    }}
                </datalist>
                <template>{Chip { name: self.name, pattern: "" }}</template>
            </div>
        }
        .render(cx)
    }
}

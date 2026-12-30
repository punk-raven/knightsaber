//! What a browser does and looks for. These are fixed steps and no code, so that a model cannot
//! write anything that runs.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) const MAX_TEXT_CHARS: usize = 200;
const KEYS: [&str; 10] = [
    "Enter",
    "Escape",
    "Tab",
    "Space",
    "Backspace",
    "Delete",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
];

/// What an element is for someone who uses a screen reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Button,
    Link,
    Heading,
    Tab,
    MenuItem,
    Checkbox,
    Radio,
    Switch,
    Option,
    TextBox,
    ComboBox,
    Dialog,
    Alert,
    Status,
    Row,
    Cell,
    Img,
}

impl Role {
    /// As it stands in the outline of a page.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Link => "link",
            Self::Heading => "heading",
            Self::Tab => "tab",
            Self::MenuItem => "menuitem",
            Self::Checkbox => "checkbox",
            Self::Radio => "radio",
            Self::Switch => "switch",
            Self::Option => "option",
            Self::TextBox => "textbox",
            Self::ComboBox => "combobox",
            Self::Dialog => "dialog",
            Self::Alert => "alert",
            Self::Status => "status",
            Self::Row => "row",
            Self::Cell => "cell",
            Self::Img => "img",
        }
    }

    const fn word(self) -> &'static str {
        match self {
            Self::MenuItem => "menu item",
            Self::TextBox => "text field",
            Self::ComboBox => "selection",
            Self::Img => "picture",
            _ => self.name(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    Open { path: String },
    Click { role: Role, name: String },
    Fill { label: String, text: String },
    Choose { label: String, option: String },
    Tick { label: String, on: bool },
    Press { key: String },
}

impl Step {
    /// Whether the runner may do this. It never leaves the app.
    pub(crate) fn is_allowed(&self) -> bool {
        match self {
            Self::Open { path } => is_path(path),
            Self::Click { name, .. } => is_name(name),
            Self::Fill { label, text } => is_name(label) && is_short(text),
            Self::Choose { label, option } => is_name(label) && is_name(option),
            Self::Tick { label, .. } => is_name(label),
            Self::Press { key } => KEYS.contains(&key.as_str()),
        }
    }
}

impl fmt::Display for Step {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path } => write!(formatter, "Open {path}"),
            Self::Click { role, name } => {
                write!(formatter, "Click the {} \"{name}\"", role.word())
            }
            Self::Fill { label, text } => write!(formatter, "Enter \"{text}\" in \"{label}\""),
            Self::Choose { label, option } => {
                write!(formatter, "Choose \"{option}\" in \"{label}\"")
            }
            Self::Tick { label, on: true } => write!(formatter, "Tick \"{label}\""),
            Self::Tick { label, on: false } => write!(formatter, "Untick \"{label}\""),
            Self::Press { key } => write!(formatter, "Press {key}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Check {
    Text {
        text: String,
    },
    NoText {
        text: String,
    },
    Element {
        role: Role,
        name: String,
    },
    NoElement {
        role: Role,
        name: String,
    },
    Field {
        label: String,
        value: String,
    },
    Address {
        path: String,
    },
    /// A file that the steps have downloaded. The name is a part of its name, or empty for any.
    File {
        name: String,
        text: String,
    },
}

impl Check {
    pub(crate) fn is_allowed(&self) -> bool {
        match self {
            Self::Text { text } | Self::NoText { text } => is_name(text),
            Self::Element { name, .. } | Self::NoElement { name, .. } => is_name(name),
            Self::Field { label, value } => is_name(label) && is_short(value),
            Self::Address { path } => is_path(path),
            Self::File { name, text } => is_short(name) && is_name(text),
        }
    }

    /// Every other check holds when nothing happens at all.
    pub(crate) fn needs_a_page(&self) -> bool {
        matches!(
            self,
            Self::Text { .. } | Self::Element { .. } | Self::Field { .. } | Self::File { .. }
        )
    }

    /// What a page looks like that does not fulfil it.
    #[must_use]
    pub fn when_missing(&self) -> String {
        match self {
            Self::Text { text } => format!("\"{text}\" is not there"),
            Self::NoText { text } => format!("\"{text}\" is still there"),
            Self::Element { role, name } => format!("No {} \"{name}\"", role.word()),
            Self::NoElement { role, name } => {
                format!("The {} \"{name}\" is still there", role.word())
            }
            Self::Field { label, value } => format!("\"{label}\" does not hold \"{value}\""),
            Self::Address { path } => format!("The page is not {path}"),
            Self::File { name, text } if name.is_empty() => {
                format!("No downloaded file holds \"{text}\"")
            }
            Self::File { name, text } => {
                format!("No downloaded file \"{name}\" holds \"{text}\"")
            }
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { text } => write!(formatter, "The page shows \"{text}\""),
            Self::NoText { text } => write!(formatter, "The page does not show \"{text}\""),
            Self::Element { role, name } => {
                write!(formatter, "There is a {} \"{name}\"", role.word())
            }
            Self::NoElement { role, name } => {
                write!(formatter, "There is no {} \"{name}\"", role.word())
            }
            Self::Field { label, value } => write!(formatter, "\"{label}\" holds \"{value}\""),
            Self::Address { path } => write!(formatter, "The page is {path}"),
            Self::File { name, text } if name.is_empty() => {
                write!(formatter, "A downloaded file holds \"{text}\"")
            }
            Self::File { name, text } => {
                write!(formatter, "The downloaded file \"{name}\" holds \"{text}\"")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Something that the pull request says it changes.
    Claim,
    /// Something that worked before and has to go on working.
    Flow,
    /// What an admin wants to be tried with every matching pull request.
    Own,
}

/// Ties an item to the own proof of an admin that it was planned for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Own {
    pub id: i64,
    /// What must happen, in the words of the admin.
    pub expected: String,
}

/// One thing to try in both versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Given by the program, such as `c1`. It is part of file names.
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub steps: Vec<Step>,
    pub checks: Vec<Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Own>,
}

impl Item {
    /// What the test is about, for a model.
    pub(crate) fn topic(&self) -> String {
        match &self.own {
            Some(own) => format!("{}. This must happen: {}", self.title, own.expected),
            None => self.title.clone(),
        }
    }
}

/// Of an address on the page, without its host.
pub(crate) const MAX_PATH_BYTES: usize = 500;

pub(crate) fn is_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', ' '])
        && !path.contains(char::is_control)
        && path.len() <= MAX_PATH_BYTES
}

fn is_name(text: &str) -> bool {
    !text.trim().is_empty() && is_short(text)
}

fn is_short(text: &str) -> bool {
    text.chars().count() <= MAX_TEXT_CHARS && !text.contains(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_cannot_leave_the_app() {
        let open = |path: &str| Step::Open { path: path.into() }.is_allowed();
        assert!(open("/invoices?search=a#top"));
        for outside in [
            "https://evil.test",
            "//evil.test",
            "/\\evil.test",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "",
            "/a\nb",
        ] {
            assert!(!open(outside), "{outside}");
        }
        let press = |key: &str| Step::Press { key: key.into() }.is_allowed();
        assert!(press("Enter") && !press("Control+O"));
    }

    #[test]
    fn a_step_reads_like_an_instruction() {
        let step = Step::Click {
            role: Role::Button,
            name: "Save".into(),
        };
        assert_eq!(step.to_string(), "Click the button \"Save\"");
        assert_eq!(
            serde_json::to_string(&step).unwrap(),
            r#"{"do":"click","role":"button","name":"Save"}"#
        );
    }
}

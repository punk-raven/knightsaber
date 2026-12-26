use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::Anatomy;

pub const TWO_PART_CHOICE_ANATOMY: Anatomy =
    Anatomy::new("two-part-choice", &["root", "option", "input", "mark"]);

#[derive(Debug, Clone, Copy, Default)]
pub struct ChoiceOption<'a> {
    pub value: &'a str,
    pub label: &'a str,
    /// Shows a green dot, which means that something is live.
    pub marked: bool,
}

/// Exactly two answers next to each other, such as Silent and Live. Native radio buttons, so it
/// is sent with a form, works with arrow keys and needs no script.
#[derive(Debug, Clone, Copy, Default)]
pub struct TwoPartChoice<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub value: &'a str,
    pub options: [ChoiceOption<'a>; 2],
    pub disabled: bool,
}

impl<L: DataLoader> WebRenderSync<L> for TwoPartChoice<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = TWO_PART_CHOICE_ANATOMY.scope();
        html_sync! {
            <fieldset
                data-scope={scope}
                data-part="root"
                role="radiogroup"
                aria-label={self.label}
                disabled={self.disabled}
            >
                {for option in self.options {
                    html_sync! {
                        <label data-scope={scope} data-part="option">
                            <input
                                type="radio"
                                data-scope={scope}
                                data-part="input"
                                name={self.name}
                                value={option.value}
                                checked={option.value == self.value}
                            />
                            {option.marked.then(|| html_sync! {
                                <span data-scope={scope} data-part="mark"></span>
                            })}
                            {option.label}
                        </label>
                    }.render(cx)?;
                }}
            </fieldset>
        }
        .render(cx)
    }
}

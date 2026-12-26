use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::NUMBER_FIELD_ANATOMY;
use crate::icons::{MINUS, PLUS};

/// An amount in US dollars between two buttons, for a setting that is saved as soon as it changes.
/// It behaves like [`NumberField`](super::NumberField), which has more room for units.
#[derive(Debug, Clone, Copy)]
pub struct AmountStepper<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// Names the amount for a screen reader.
    pub label: &'a str,
    /// The amount as the person will see it, such as `10.00`.
    pub value: &'a str,
    pub min: f64,
    pub max: f64,
    pub autofocus: bool,
}

impl<L: DataLoader> WebRenderSync<L> for AmountStepper<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = NUMBER_FIELD_ANATOMY.scope();
        let (min, max) = (self.min.to_string(), self.max.to_string());
        let label = format!("{}, US dollars", self.label);
        let step = |by, name, icon| Step {
            by,
            label: format!("{name}: {}", self.label),
            icon,
            input: self.id,
        };
        html_sync! {
            <div data-scope={scope} data-part="root" data-look="stepper">
                {step("-1", "Less", MINUS)}
                <input
                    type="number"
                    step="any"
                    min={min}
                    max={max}
                    inputmode="decimal"
                    autocomplete="off"
                    data-scope={scope}
                    data-part="input"
                    id={self.id}
                    name={self.name}
                    value={self.value}
                    aria-label={label}
                    autofocus={self.autofocus}
                    required
                />
                {step("1", "More", PLUS)}
            </div>
        }
        .render(cx)
    }
}

struct Step<'a> {
    by: &'static str,
    label: String,
    icon: &'static str,
    input: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Step<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <button
                type="button"
                data-scope={NUMBER_FIELD_ANATOMY.scope()}
                data-part="step"
                data-step={self.by}
                aria-label={self.label}
                aria-controls={self.input}
            >
                {StaticRaw(self.icon)}
            </button>
        }
        .render(cx)
    }
}

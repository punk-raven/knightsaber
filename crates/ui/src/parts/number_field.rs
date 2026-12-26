use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::flag;
use crate::components::Anatomy;
use crate::icons::{MINUS, PLUS};

pub const NUMBER_FIELD_ANATOMY: Anatomy = Anatomy::new(
    "number-field",
    &["root", "unit", "input", "suffix", "steps", "step"],
);

/// An amount of money with a unit in front and buttons for whole steps. The browser checks the
/// limits, and the server still has to check what it receives.
#[derive(Debug, Clone, Copy)]
pub struct NumberField<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// The amount as the person will see it, such as `10.00`.
    pub value: &'a str,
    pub unit: &'a str,
    pub suffix: Option<&'a str>,
    pub min: f64,
    pub max: f64,
    pub required: bool,
    pub disabled: bool,
    pub invalid: bool,
    pub described_by: Option<&'a str>,
}

impl Default for NumberField<'_> {
    fn default() -> Self {
        Self {
            id: "amount",
            name: "amount",
            value: "",
            unit: "$",
            suffix: Some("USD"),
            min: 0.0,
            max: f64::INFINITY,
            required: false,
            disabled: false,
            invalid: false,
            described_by: None,
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for NumberField<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = NUMBER_FIELD_ANATOMY.scope();
        let min = self.min.to_string();
        // No limit has no attribute.
        let max = self.max.is_finite().then(|| self.max.to_string());
        html_sync! {
            <div
                data-scope={scope}
                data-part="root"
                data-disabled={flag(self.disabled)}
                data-invalid={flag(self.invalid)}
            >
                <span data-scope={scope} data-part="unit" aria-hidden="true">{self.unit}</span>
                <input
                    type="number"
                    step="any"
                    min={min.as_str()}
                    max={max.as_deref()}
                    inputmode="decimal"
                    autocomplete="off"
                    data-scope={scope}
                    data-part="input"
                    id={self.id}
                    name={self.name}
                    value={self.value}
                    aria-invalid={flag(self.invalid)}
                    aria-describedby={self.described_by}
                    required={self.required}
                    disabled={self.disabled}
                />
                {if let Some(suffix) = self.suffix {
                    html_sync! {
                        <span data-scope={scope} data-part="suffix">{suffix}</span>
                    }.render(cx)?;
                }}
                <div data-scope={scope} data-part="steps">
                    <button
                        type="button"
                        data-scope={scope}
                        data-part="step"
                        data-step="-1"
                        aria-label="Decrease"
                        aria-controls={self.id}
                        disabled={self.disabled}
                    >
                        {StaticRaw(MINUS)}
                    </button>
                    <button
                        type="button"
                        data-scope={scope}
                        data-part="step"
                        data-step="1"
                        aria-label="Increase"
                        aria-controls={self.id}
                        disabled={self.disabled}
                    >
                        {StaticRaw(PLUS)}
                    </button>
                </div>
            </div>
        }
        .render(cx)
    }
}

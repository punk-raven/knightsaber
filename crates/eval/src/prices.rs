use knightsaber_engine::StepUsage;
use knightsaber_llm::{Price, Usage};

/// The list price of each step's model, where it is known.
#[derive(Debug, Clone, Default)]
pub struct StepPrices {
    pub finder: Option<Price>,
    pub verifier: Option<Price>,
    pub summarizer: Option<Price>,
}

impl StepPrices {
    /// Adds what the providers did not report. Each step must have used a single model.
    #[must_use]
    pub fn fill_in(&self, usage: StepUsage) -> Usage {
        let mut total = Usage::default();
        for (price, mut step) in [
            (&self.finder, usage.finder),
            (&self.verifier, usage.verifier),
            (&self.summarizer, usage.summarizer),
        ] {
            if let Some(price) = price
                && step.unpriced_calls > 0
            {
                step.cost_usd = price.cost_of(&step);
                step.unpriced_calls = 0;
            }
            total += step;
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_steps_without_a_reported_price_are_filled_in() {
        let usage = |cost_usd, unpriced_calls| Usage {
            input_tokens: 100_000,
            output_tokens: 10_000,
            cost_usd,
            unpriced_calls,
            ..Usage::default()
        };
        let prices = StepPrices {
            finder: Price::of("claude-sonnet-5-6"),
            verifier: Price::of("claude-sonnet-5-6"),
            summarizer: Price::of("unknown"),
        };
        let total = prices.fill_in(StepUsage {
            finder: usage(0.0, 3),
            verifier: usage(0.5, 0),
            summarizer: usage(0.0, 1),
        });
        assert!((total.cost_usd - 0.8).abs() < 1e-9, "{total:?}");
        assert_eq!(total.unpriced_calls, 1);
        assert_eq!(total.input_tokens, 300_000);
    }
}

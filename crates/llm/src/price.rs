use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::client::Usage;

/// Prices in dollars per million tokens. A price of zero means that the model is free.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Price {
    #[serde(flatten)]
    pub rates: Rates,
    /// What long prompts cost, from the shortest to the longest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<Tier>,
    /// What everything is multiplied by at the busy hours of DeepSeek.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_peak: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    /// Without it, input from the cache counts like any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tier {
    /// Counts for a whole request with more input tokens than this.
    pub above: u64,
    #[serde(flatten)]
    pub rates: Rates,
}

/// Input and output price as listed in December 2026, without the vendor in the name and with
/// dashes for dots. Only for command line tools, which have no price catalog. The higher prices for
/// prompts over 100,000 tokens are left out, because no prompt gets that long. Gemini 3.8 Flash has
/// its price from January 2027.
const LIST_PRICES: [(&str, f64, f64); 26] = [
    ("claude-fable-5-2", 8.0, 40.0),
    ("claude-haiku-5-5", 0.1, 0.5),
    ("claude-opus-5-5", 4.0, 20.0),
    ("claude-opus-5-6", 4.0, 20.0),
    ("claude-sonnet-5-5", 2.0, 10.0),
    ("claude-sonnet-5-6", 2.0, 10.0),
    ("gemini-3-5-flash-lite", 0.3, 2.5),
    ("gemini-3-8-flash", 1.5, 7.5),
    ("gemini-4-argon", 4.0, 20.0),
    ("gemini-4-carbon", 4.0, 20.0),
    ("gemini-4-neon", 3.0, 15.0),
    ("gemini-helium", 1.5, 7.5),
    ("glm-5-4", 1.4, 4.4),
    ("gpt-5-4-pro", 30.0, 180.0),
    ("gpt-5-5-pro", 30.0, 180.0),
    ("gpt-5-6-cyber", 12.5, 75.0),
    ("gpt-6-astra", 10.0, 50.0),
    ("gpt-6-luna", 0.1, 0.5),
    ("gpt-6-sol", 2.0, 10.0),
    ("gpt-6-1-sol", 2.0, 10.0),
    ("gpt-6-1-terra", 1.0, 5.0),
    ("gpt-6-2-astra", 8.0, 40.0),
    ("gpt-6-2-cyber", 40.0, 200.0),
    ("gpt-6-2-sol", 2.0, 10.0),
    ("gpt-6-3-astra", 8.0, 40.0),
    ("kimi-k3-2-flash", 0.3, 1.2),
];

impl Price {
    /// Counts for a model whose price is not known. Only a few special models cost more.
    pub const CAUTIOUS: Self = Self::flat(10.0, 50.0);

    #[must_use]
    pub const fn flat(input: f64, output: f64) -> Self {
        Self {
            rates: Rates {
                input,
                output,
                cache_read: None,
                cache_write: None,
            },
            tiers: Vec::new(),
            at_peak: None,
        }
    }

    /// The price of a known model, whoever serves it.
    #[must_use]
    pub fn of(model: &str) -> Option<Self> {
        let name = model.rsplit('/').next().unwrap_or(model).replace('.', "-");
        LIST_PRICES
            .iter()
            .find(|(listed, ..)| *listed == name)
            .map(|&(_, input, output)| Self::flat(input, output))
    }

    #[must_use]
    pub fn is_free(&self) -> bool {
        self.rates.input == 0.0 && self.rates.output == 0.0
    }

    /// Whether every number is one that can be counted with.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let tiers = self.tiers.iter().map(|tier| tier.rates);
        let rates = std::iter::once(self.rates).chain(tiers);
        rates
            .flat_map(|rates| {
                let cache = [rates.cache_read, rates.cache_write];
                [Some(rates.input), Some(rates.output)]
                    .into_iter()
                    .chain(cache)
            })
            .flatten()
            .chain(self.at_peak)
            .all(|usd| usd.is_finite() && usd >= 0.0)
    }

    /// What a call costs now.
    #[must_use]
    pub fn cost_of(&self, usage: &Usage) -> f64 {
        self.cost_at(usage, SystemTime::now())
    }

    fn cost_at(&self, usage: &Usage, time: SystemTime) -> f64 {
        let rates = self.rates_for(usage.input_tokens);
        let cached = usage.cached_tokens.min(usage.input_tokens);
        let written = usage.cache_write_tokens.min(usage.input_tokens - cached);
        let fresh = usage.input_tokens - cached - written;
        // Token counts are far below the range where `f64` loses whole numbers.
        let usd = [
            (fresh, rates.input),
            (cached, rates.cache_read.unwrap_or(rates.input)),
            (written, rates.cache_write.unwrap_or(rates.input)),
            (usage.output_tokens, rates.output),
        ];
        let usd: f64 = usd.iter().map(|(tokens, rate)| *tokens as f64 * rate).sum();
        let factor = self.at_peak.filter(|_| is_peak(time)).unwrap_or(1.0);
        usd * factor / 1e6
    }

    /// The highest amount that a call of this size can cost, at any time of the day.
    #[must_use]
    pub fn most_for(&self, input_tokens: u64, output_tokens: u64) -> f64 {
        let rates = self.rates_for(input_tokens);
        let input = rates.input.max(rates.cache_write.unwrap_or_default());
        let usd = input_tokens as f64 * input + output_tokens as f64 * rates.output;
        usd * self.at_peak.unwrap_or(1.0) / 1e6
    }

    fn rates_for(&self, input_tokens: u64) -> Rates {
        let reached = self.tiers.iter().filter(|tier| input_tokens > tier.above);
        let highest = reached.max_by_key(|tier| tier.above);
        highest.map_or(self.rates, |tier| tier.rates)
    }
}

/// The busy hours of DeepSeek: 01:00 to 04:00 and 06:00 to 10:00 UTC from Monday to Friday. It leaves
/// out Chinese holidays, which count here, so that an estimate is never too low.
fn is_peak(time: SystemTime) -> bool {
    const HOUR: u64 = 60 * 60;
    let since = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let hours = since.as_secs() / HOUR;
    // The first of January 1970 was a Thursday.
    let weekday = (hours / 24 + 3) % 7;
    weekday < 5 && matches!(hours % 24, 1..4 | 6..10)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input_tokens: u64, cached_tokens: u64, cache_write_tokens: u64, output: u64) -> Usage {
        Usage {
            input_tokens,
            cached_tokens,
            cache_write_tokens,
            output_tokens: output,
            ..Usage::default()
        }
    }

    fn astra() -> Price {
        let rates = |input, output, read, write| Rates {
            input,
            output,
            cache_read: Some(read),
            cache_write: Some(write),
        };
        Price {
            rates: rates(8.0, 40.0, 0.4, 10.0),
            tiers: vec![Tier {
                above: 272_000,
                rates: rates(16.0, 60.0, 0.8, 20.0),
            }],
            at_peak: None,
        }
    }

    #[test]
    fn a_model_has_the_same_price_with_every_provider() {
        let direct = Price::of("claude-sonnet-5-6");
        assert!(direct.is_some());
        assert_eq!(Price::of("anthropic/claude-sonnet-5.6"), direct);
        assert_eq!(Price::of("vendor/unheard-of"), None);
        for (name, ..) in LIST_PRICES {
            assert!(Price::of(name).is_some(), "{name} can never be found");
        }
    }

    #[test]
    fn the_cache_and_long_prompts_have_their_own_prices() {
        let close = |found: f64, expected: f64| {
            assert!(
                (found - expected).abs() < 1e-9,
                "{found} instead of {expected}"
            );
        };
        let price = astra();
        close(price.cost_of(&usage(100_000, 0, 0, 10_000)), 1.2);
        // 50,000 fresh, 40,000 cached and 10,000 written.
        close(price.cost_of(&usage(100_000, 40_000, 10_000, 0)), 0.516);
        close(price.cost_of(&usage(272_000, 0, 0, 0)), 2.176);
        close(price.cost_of(&usage(300_000, 0, 0, 10_000)), 5.4);
        close(price.most_for(100_000, 10_000), 1.4);
        close(price.most_for(300_000, 0), 6.0);
        // Without a price of its own, the cache is not free.
        close(
            Price::flat(2.0, 0.0).cost_of(&usage(1_000_000, 1_000_000, 0, 0)),
            2.0,
        );
        // Odd counts never lead to less than nothing.
        assert!(price.cost_of(&usage(10, 20, 30, 0)) > 0.0);
    }

    #[test]
    fn busy_hours_cost_more_and_are_always_planned_for() {
        let price = Price {
            at_peak: Some(2.0),
            ..Price::flat(1.0, 1.0)
        };
        let million = usage(1_000_000, 0, 0, 0);
        // Midnight on Monday, 5 January 1970.
        let monday = UNIX_EPOCH + Duration::from_secs(4 * 24 * 60 * 60);
        let cost = |day: u64, hour: u64| {
            price.cost_at(
                &million,
                monday + Duration::from_secs((day * 24 + hour) * 3600),
            )
        };
        for (day, hour, expected) in [
            (0, 0, 1.0),
            (0, 1, 2.0),
            (0, 3, 2.0),
            (0, 4, 1.0),
            (0, 6, 2.0),
            (4, 9, 2.0),
            (4, 10, 1.0),
            (5, 2, 1.0),
            (6, 7, 1.0),
            (7, 7, 2.0),
        ] {
            assert_eq!(cost(day, hour), expected, "day {day}, {hour}:00");
        }
        assert_eq!(price.most_for(1_000_000, 0), 2.0);
    }

    #[test]
    fn a_price_survives_being_stored() {
        for price in [astra(), Price::flat(0.0, 0.0)] {
            let stored = serde_json::to_string(&price).unwrap();
            assert_eq!(serde_json::from_str::<Price>(&stored).unwrap(), price);
        }
        assert!(astra().is_valid());
        assert!(!Price::flat(-1.0, 1.0).is_valid());
        assert!(!Price::flat(f64::NAN, 1.0).is_valid());
        assert!(Price::flat(0.0, 0.0).is_free());
    }
}

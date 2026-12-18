//! Exact catalog-supplied model pricing. No token-to-dollar fallback is used.
//!
//! OpenRouter exposes `pricing.prompt` and `pricing.completion` in USD per token.
//! Explicit per-million price fields are also supported with their units preserved.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decimal {
    units: u128,
    scale: u32,
}

impl Decimal {
    fn parse(value: &Value) -> Option<Self> {
        let text = match value {
            Value::String(text) => text.trim().to_string(),
            Value::Number(number) => number.to_string(),
            _ => return None,
        };
        if text.is_empty() || text.starts_with('-') {
            return None;
        }
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
            None => (text.as_str(), 0),
        };
        let mut digits = String::new();
        let mut fractional = 0i64;
        let mut after_point = false;
        for ch in mantissa.chars() {
            match ch {
                '0'..='9' => {
                    digits.push(ch);
                    fractional += i64::from(after_point);
                }
                '.' if !after_point => after_point = true,
                _ => return None,
            }
        }
        if digits.is_empty() {
            return None;
        }
        let significant = digits.trim_start_matches('0');
        if significant.is_empty() {
            return Some(Self { units: 0, scale: 0 });
        }
        let mut units = significant.parse::<u128>().ok()?;
        let mut scale = fractional - i64::from(exponent);
        if scale < 0 {
            let places = u32::try_from(-scale).ok()?;
            units = units.checked_mul(10u128.checked_pow(places)?)?;
            scale = 0;
        }
        if scale > 38 {
            return None;
        }
        Some(Self { units, scale: scale as u32 })
    }

    fn per_million(self) -> Option<Self> {
        let scale = self.scale.checked_add(6)?;
        (scale <= 38).then_some(Self { units: self.units, scale })
    }

    fn multiply(self, count: usize) -> Option<Self> {
        Some(Self { units: self.units.checked_mul(count as u128)?, scale: self.scale })
    }

    fn add(self, other: Self) -> Option<Self> {
        let scale = self.scale.max(other.scale);
        let left = self.units.checked_mul(10u128.checked_pow(scale - self.scale)?)?;
        let right = other.units.checked_mul(10u128.checked_pow(scale - other.scale)?)?;
        Some(Self { units: left.checked_add(right)?, scale })
    }

    fn dollars(self) -> String {
        let digits = self.units.to_string();
        if self.scale == 0 {
            return format!("${digits}.00");
        }
        let scale = self.scale as usize;
        let padded = if digits.len() <= scale {
            format!("{}{}", "0".repeat(scale + 1 - digits.len()), digits)
        } else {
            digits
        };
        let split = padded.len() - scale;
        let fraction = padded[split..].trim_end_matches('0');
        let fraction = if fraction.len() >= 2 {
            fraction.to_string()
        } else {
            format!("{fraction:0<2}")
        };
        format!("${}.{}", &padded[..split], fraction)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRound {
    pub model: String,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
}

fn entry<'a>(catalog: &'a Value, model: &str) -> Option<&'a Value> {
    let entries = catalog.get("data").or_else(|| catalog.get("models"))?;
    match entries {
        Value::Array(entries) => entries.iter().find(|entry| entry["id"].as_str() == Some(model)),
        Value::Object(entries) => entries.get(model),
        _ => None,
    }
}

fn price(container: &Value, keys: &[&str], million_keys: &[&str]) -> Option<Decimal> {
    for key in keys {
        if let Some(value) = container.get(key).filter(|value| !value.is_null()) {
            return Decimal::parse(value);
        }
    }
    for key in million_keys {
        if let Some(value) = container.get(key).filter(|value| !value.is_null()) {
            return Decimal::parse(value).and_then(Decimal::per_million);
        }
    }
    None
}

fn model_price(catalog: &Value, model: &str) -> Option<(Decimal, Decimal)> {
    let entry = entry(catalog, model)?;
    let container = entry.get("pricing").or_else(|| entry.get("prices")).unwrap_or(entry);
    let input = price(container, &[
        "prompt", "input", "prompt_price", "input_price", "prompt_price_per_token",
        "input_price_per_token", "prompt_cost_per_token", "input_cost_per_token",
    ], &[
        "prompt_price_per_million", "input_price_per_million", "prompt_price_per_1m",
        "input_price_per_1m", "prompt_per_million", "input_per_million",
    ])?;
    let output = price(container, &[
        "completion", "output", "completion_price", "output_price", "completion_price_per_token",
        "output_price_per_token", "completion_cost_per_token", "output_cost_per_token",
    ], &[
        "completion_price_per_million", "output_price_per_million", "completion_price_per_1m",
        "output_price_per_1m", "completion_per_million", "output_per_million",
    ])?;
    Some((input, output))
}

/// Calculate the exact USD cost of every provider round in one turn. Any missing
/// usage or incomplete/malformed price invalidates the whole cost.
pub fn calculate_cost(rounds: &[UsageRound], catalog: &Value) -> Option<String> {
    if rounds.is_empty() {
        return None;
    }
    let mut total = Decimal { units: 0, scale: 0 };
    for round in rounds {
        let (input, output) = model_price(catalog, &round.model)?;
        total = total.add(input.multiply(round.prompt_tokens)?)?;
        total = total.add(output.multiply(round.completion_tokens)?)?;
    }
    Some(total.dollars())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round(model: &str, input: usize, output: usize) -> UsageRound {
        UsageRound { model: model.into(), prompt_tokens: input, completion_tokens: output }
    }

    #[test]
    fn openrouter_prices_are_per_token_and_exact() {
        let catalog = json!({"data": [{
            "id": "vendor/model",
            "pricing": {"prompt": "0.000001", "completion": "0.000002"}
        }]});
        assert_eq!(
            calculate_cost(&[round("vendor/model", 321, 79)], &catalog).as_deref(),
            Some("$0.000479")
        );
    }

    #[test]
    fn per_million_prices_and_scientific_notation_keep_their_units() {
        let catalog = json!({"data": [{
            "id": "vendor/model",
            "pricing": {"input_price_per_million": "1.5", "output_price_per_million": 2.5e0}
        }]});
        assert_eq!(
            calculate_cost(&[round("vendor/model", 500_000, 250_000)], &catalog).as_deref(),
            Some("$1.375")
        );
        let catalog = json!({"data": [{
            "id": "vendor/model", "pricing": {"prompt": 1e-7, "completion": "2e-7"}
        }]});
        assert_eq!(
            calculate_cost(&[round("vendor/model", 10, 5)], &catalog).as_deref(),
            Some("$0.000002")
        );
    }

    #[test]
    fn tiny_amounts_are_not_rounded_to_cents() {
        let catalog = json!({"data": [{
            "id": "vendor/model", "pricing": {"prompt": "0.000000123", "completion": "0"}
        }]});
        assert_eq!(
            calculate_cost(&[round("vendor/model", 1, 0)], &catalog).as_deref(),
            Some("$0.000000123")
        );
    }

    #[test]
    fn missing_malformed_negative_and_one_sided_prices_stay_quiet() {
        let rounds = [round("vendor/model", 10, 5)];
        for catalog in [
            json!({"data": [{"id": "vendor/model"}]}),
            json!({"data": [{"id": "vendor/model", "pricing": {"prompt": "0.1"}}]}),
            json!({"data": [{"id": "vendor/model", "pricing": {"prompt": "bad", "completion": "0.2"}}]}),
            json!({"data": [{"id": "vendor/model", "pricing": {"prompt": "-0.1", "completion": "0.2"}}]}),
            json!({"data": [{"id": "other", "pricing": {"prompt": "0.1", "completion": "0.2"}}]}),
        ] {
            assert_eq!(calculate_cost(&rounds, &catalog), None, "{catalog}");
        }
        assert_eq!(calculate_cost(&[], &json!({"data": []})), None);
    }

    #[test]
    fn every_round_needs_a_complete_price() {
        let catalog = json!({"data": [
            {"id": "priced", "pricing": {"prompt": "0.1", "completion": "0.2"}},
            {"id": "unpriced"}
        ]});
        let rounds = [round("priced", 10, 5), round("unpriced", 2, 1)];
        assert_eq!(calculate_cost(&rounds, &catalog), None);
    }

    #[test]
    fn an_explicit_zero_price_is_known_not_missing() {
        let catalog = json!({"data": [{
            "id": "free", "pricing": {"prompt": "0", "completion": "0"}
        }]});
        assert_eq!(
            calculate_cost(&[round("free", 10, 5)], &catalog).as_deref(),
            Some("$0.00")
        );
    }
}

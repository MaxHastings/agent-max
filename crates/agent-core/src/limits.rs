//! A provider catalog and one measured bytes/token ratio per model, in memory only.
use crate::{http, settings::Settings};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

#[derive(Default)]
pub struct Limits {
    catalog: Arc<OnceLock<Value>>,
    measured: HashMap<String, (usize, usize)>,
    pub enabled: bool,
    ignore_workspace_override: bool,
}

fn capacity(data: &Value, model: &str) -> Option<usize> {
    let entry = data["data"].as_array()?.iter().find(|m| m["id"] == model)?;
    [
        "context_length",
        "max_model_len",
        "context_window",
        "max_context_length",
    ]
    .iter()
    .filter_map(|key| entry[*key].as_u64())
    .filter(|n| *n > 0)
    .min()
    .map(|n| n as usize)
}

impl Limits {
    #[cfg(test)]
    pub fn enabled_for_test() -> Self {
        Self { enabled: true, ..Default::default() }
    }

    pub fn discover(&mut self, settings: &Settings) {
        *self = Self {
            enabled: true,
            ..Default::default()
        };
        let Some(url) = settings.base_url() else {
            return;
        };
        let Ok(endpoint) = http::Endpoint::parse(url) else {
            return;
        };
        let key = settings.api_key().map(str::to_owned);
        if let Some(data) = http::models(endpoint, key) {
            let _ = self.catalog.set(data);
        }
    }

    pub fn discover_director(&mut self, settings: &Settings) {
        self.discover(settings);
        self.ignore_workspace_override = true;
    }

    pub fn tokens(&self, model: &str) -> Option<usize> {
        (!self.ignore_workspace_override).then(crate::settings::context_tokens).flatten()
            .or_else(|| self.catalog.get().and_then(|data| capacity(data, model)))
    }

    /// Exact cost for all provider rounds in a completed turn, or `None` when any
    /// round has missing usage or incomplete catalog pricing.
    pub fn turn_cost(&self, rounds: &[crate::pricing::UsageRound]) -> Option<String> {
        self.catalog.get().and_then(|data| crate::pricing::calculate_cost(rounds, data))
    }

    pub fn record(&mut self, model: &str, bytes: usize, tokens: usize) {
        if tokens > 0 {
            self.measured.insert(model.into(), (bytes, tokens));
        }
    }
    pub fn budget(&self, model: &str, fallback: usize) -> usize {
        let Some(limit) = self.tokens(model) else {
            return fallback;
        };
        let (bytes, tokens) = self.measured.get(model).copied().unwrap_or((4, 1));
        // Reserve a quarter for generation and tool schemas. Cap image-heavy ratios.
        let estimated =
            (limit - limit / 4).saturating_mul(bytes.min(tokens.saturating_mul(4))) / tokens;
        if std::env::var_os(crate::context::BUDGET_VARIABLE).is_some() {
            estimated.min(fallback)
        } else {
            estimated
        }
    }
}

#[test]
fn match_model_and_calibrate_without_crossing_models() {
    let mut limits = Limits::default();
    let data = serde_json::json!({"data":[{"id":"other","context_length":8192},{"id":"local","max_model_len":65536}]});
    assert_eq!(capacity(&data, "local"), Some(65536));
    assert_eq!(capacity(&data, "missing"), None);
    limits.catalog.set(data).unwrap();
    limits.record("local", 12000, 6000);
    assert_eq!(limits.budget("local", 196608), 98304);
    assert_eq!(limits.budget("other", 196608), 24576);
}

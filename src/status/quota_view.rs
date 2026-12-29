use super::labels;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowView {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves: Option<String>,
    pub freshness: String,
    pub remaining_percent: Option<f64>,
    pub observed_at_ms: Option<u64>,
    pub resets_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetView {
    pub alias: String,
    pub provider: String,
    pub list: String,
    pub position: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_ordinal: Option<usize>,
    pub freshness: String,
    pub observed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for_usage: Option<bool>,
    #[serde(default)]
    pub windows: Vec<WindowView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaView {
    pub freshness: String,
    pub observed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub targets: Vec<TargetView>,
}

fn freshness(label: &str) -> &str {
    match label {
        "fresh" | "stale" | "unavailable" | "inapplicable" => label,
        _ => "unknown",
    }
}

impl WindowView {
    pub fn sanitize(&mut self) {
        self.serves = self
            .serves
            .take()
            .filter(|label| matches!(label.as_str(), "claude" | "chatgpt"));
        self.kind = labels::window(&self.kind).into();
        self.freshness = freshness(&self.freshness).into();
        self.remaining_percent = self.remaining_percent.filter(|n| (0.0..=100.0).contains(n));
    }
}

impl QuotaView {
    pub fn sanitize(&mut self) {
        self.freshness = freshness(&self.freshness).into();
        self.truncated |= self.targets.len() > 32;
        self.targets.truncate(32);
        for t in &mut self.targets {
            t.alias = labels::tier(&t.alias).into();
            t.provider = labels::provider(&t.provider).into();
            if !matches!(t.list.as_str(), "main" | "saving") {
                t.list = "unknown".into();
            }
            t.freshness = freshness(&t.freshness).into();
            self.truncated |= t.windows.len() > 8;
            t.windows.truncate(8);
            for w in &mut t.windows {
                w.sanitize();
            }
        }
        if self.truncated {
            self.freshness = "unavailable".into();
            self.observed_at_ms = None;
        }
    }
}

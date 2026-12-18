use std::ffi::OsStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_OBSERVATION_AGE_MS: u64 = 10_000;
pub const PREVIEW_ENV: &str = "RPROXY_MENU_BAR_PREVIEW";
const FIXTURE_NOW_MS: u64 = 1_800_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    Running,
    Stopped,
    Unknown,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Stale,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaFreshness {
    Fresh,
    Stale,
    Unavailable,
    Inapplicable,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Route {
    pub alias: String,
    pub provider: String,
    pub model: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
struct Quota {
    freshness: QuotaFreshness,
    observed_at_ms: u64,
}

#[derive(Debug)]
pub struct Snapshot {
    observed_at_ms: u64,
    service: ServiceState,
    recent_routes: Vec<Route>,
    quota: Option<Quota>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusError {
    InvalidData,
    UnsupportedVersion,
}

#[derive(Deserialize)]
struct WireStatus {
    schema_version: u64,
    observed_at_ms: u64,
    service: WireService,
    #[serde(default)]
    recent_routes: Value,
    #[serde(default)]
    quota: Value,
}

#[derive(Deserialize)]
struct WireService {
    state: String,
}

pub fn parse_status(bytes: &[u8]) -> Result<Snapshot, StatusError> {
    let wire: WireStatus = serde_json::from_slice(bytes).map_err(|_| StatusError::InvalidData)?;
    if wire.schema_version != 1 {
        return Err(StatusError::UnsupportedVersion);
    }
    let service = match wire.service.state.as_str() {
        "running" => ServiceState::Running,
        "stopped" => ServiceState::Stopped,
        _ => ServiceState::Unknown,
    };
    let recent_routes = match wire.recent_routes {
        Value::Array(entries) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect(),
        _ => Vec::new(),
    };
    Ok(Snapshot {
        service,
        observed_at_ms: wire.observed_at_ms,
        recent_routes,
        quota: serde_json::from_value(wire.quota).ok(),
    })
}

#[derive(Debug, Serialize)]
pub struct QuotaView {
    pub freshness: QuotaFreshness,
    pub observed_at_ms: u64,
    pub current: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct StatusView {
    pub service: ServiceState,
    pub freshness: Freshness,
    pub age_ms: Option<u64>,
    pub last_known: bool,
    pub observed_at_ms: Option<u64>,
    pub recent_routes: Vec<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<QuotaView>,
}

#[derive(Default)]
pub struct StatusState {
    latest: Option<Snapshot>,
    current: bool,
}

impl StatusState {
    pub fn update(&mut self, snapshot: Option<Snapshot>) {
        self.current = snapshot.is_some();
        if let Some(snapshot) = snapshot {
            self.latest = Some(snapshot);
        }
    }

    pub fn view(&self, now_ms: u64) -> StatusView {
        let Some(snapshot) = &self.latest else {
            return StatusView::default();
        };
        let age_ms = now_ms.checked_sub(snapshot.observed_at_ms);
        let freshness = match age_ms {
            Some(age) if age <= MAX_OBSERVATION_AGE_MS => Freshness::Fresh,
            Some(_) => Freshness::Stale,
            None => Freshness::Unknown,
        };
        StatusView {
            service: if self.current {
                snapshot.service
            } else {
                ServiceState::Unavailable
            },
            freshness,
            age_ms,
            last_known: !self.current,
            observed_at_ms: Some(snapshot.observed_at_ms),
            recent_routes: snapshot.recent_routes.clone(),
            quota: snapshot.quota.as_ref().map(|quota| QuotaView {
                freshness: quota.freshness,
                observed_at_ms: quota.observed_at_ms,
                current: self.current
                    && freshness == Freshness::Fresh
                    && quota.observed_at_ms <= now_ms,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    Running,
    Stale,
    Offline,
}

impl Preview {
    pub fn parse(value: &OsStr) -> Result<Self, &'static str> {
        match value.to_str() {
            Some("running") => Ok(Self::Running),
            Some("stale") => Ok(Self::Stale),
            Some("offline") => Ok(Self::Offline),
            _ => Err("Set RPROXY_MENU_BAR_PREVIEW to running, stale or offline."),
        }
    }

    pub fn now_ms(self) -> u64 {
        FIXTURE_NOW_MS
    }

    pub fn snapshot(self) -> Option<Snapshot> {
        let fixture: &[u8] = match self {
            Self::Running => include_bytes!("../fixtures/running.json"),
            Self::Stale => include_bytes!("../fixtures/stale.json"),
            Self::Offline => include_bytes!("../fixtures/offline.json"),
        };
        parse_status(fixture).ok()
    }
}

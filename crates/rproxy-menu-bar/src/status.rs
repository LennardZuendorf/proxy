use std::ffi::OsStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[path = "../../../src/status/dashboard.rs"]
mod dashboard;
#[path = "../../../src/status/labels.rs"]
mod labels;
#[path = "../../../src/status/quota_view.rs"]
mod quota_view;

pub(crate) const MAX_STATUS_BYTES: usize = 256 * 1024;
pub const MAX_OBSERVATION_AGE_MS: u64 = 10_000;
pub const PREVIEW_ENV: &str = "RPROXY_MENU_BAR_PREVIEW";
const FIXTURE_NOW_MS: u64 = 1_800_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    Running,
    Starting,
    Recovering,
    Failed,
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
    pub at_ms: Option<u64>,
}

impl Route {
    fn parse(entry: Value) -> Option<Self> {
        let mut row: Self = serde_json::from_value(entry).ok()?;
        row.alias = labels::tier(&row.alias).into();
        row.provider = labels::provider(&row.provider).into();
        row.model = labels::model(&row.model).into();
        row.reason = labels::reason(&row.reason).into();
        Some(row)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    StartupFailed,
    UnexpectedExit,
    RestartLimit,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Failure {
    pub code: FailureCode,
    pub at_ms: Option<u64>,
}

#[derive(Debug)]
pub struct Snapshot {
    observed_at_ms: u64,
    service: ServiceState,
    can_start: bool,
    last_failure: Option<Failure>,
    recent_routes: Option<Vec<Route>>,
    quota: Option<quota_view::QuotaView>,
    dashboard: Option<dashboard::Dashboard>,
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
    #[serde(default)]
    dashboard: Value,
}

#[derive(Deserialize)]
struct WireService {
    state: String,
    #[serde(default)]
    can_start: Value,
    #[serde(default)]
    last_failure: Value,
}

pub fn parse_status(bytes: &[u8]) -> Result<Snapshot, StatusError> {
    if bytes.len() > MAX_STATUS_BYTES {
        return Err(StatusError::InvalidData);
    }
    // Serde also accepts positional arrays for structs. Only named service
    // fields in a v1 object may enable controls.
    let document: Value = serde_json::from_slice(bytes).map_err(|_| StatusError::InvalidData)?;
    if !document.get("service").is_some_and(Value::is_object) {
        return Err(StatusError::InvalidData);
    }
    let wire: WireStatus =
        serde_json::from_value(document).map_err(|_| StatusError::InvalidData)?;
    if wire.schema_version != 1 {
        return Err(StatusError::UnsupportedVersion);
    }
    let service = match wire.service.state.as_str() {
        "running" => ServiceState::Running,
        "starting" => ServiceState::Starting,
        "recovering" => ServiceState::Recovering,
        "failed" => ServiceState::Failed,
        "stopped" => ServiceState::Stopped,
        _ => ServiceState::Unknown,
    };
    let recent_routes = match wire.recent_routes {
        Value::Array(entries) => {
            let empty = entries.is_empty();
            let rows: Vec<_> = entries
                .into_iter()
                .filter_map(Route::parse)
                .take(20)
                .collect();
            (empty || !rows.is_empty()).then_some(rows)
        }
        _ => None,
    };
    let mut quota = serde_json::from_value::<quota_view::QuotaView>(wire.quota).ok();
    if let Some(quota) = &mut quota {
        quota.sanitize();
        // Older v1 snapshots can omit expiry. Even an unavailable summary
        // may include fresh windows whose readings expire during a poll.
        let mut limit = |freshness: &str, sample: Option<u64>, reset: Option<u64>| {
            if freshness != "fresh" {
                return;
            }
            // Missing or future samples were already invalid at observation.
            let deadline = sample
                .filter(|&at| at <= wire.observed_at_ms)
                .map_or(wire.observed_at_ms, |at| at.saturating_add(120_001));
            let deadline = reset.map_or(deadline, |at| at.min(deadline));
            quota.expires_at_ms = Some(quota.expires_at_ms.unwrap_or(deadline).min(deadline));
        };
        limit(&quota.freshness, quota.observed_at_ms, None);
        for target in &quota.targets {
            limit(&target.freshness, target.observed_at_ms, None);
            for window in &target.windows {
                limit(
                    &window.freshness,
                    window.observed_at_ms,
                    window.resets_at_ms,
                );
            }
        }
    }
    let dashboard = serde_json::from_value::<dashboard::Dashboard>(wire.dashboard)
        .ok()
        .map(|mut dashboard| {
            dashboard.sanitize();
            dashboard
        });
    Ok(Snapshot {
        service,
        can_start: wire.service.can_start == Value::Bool(true),
        observed_at_ms: wire.observed_at_ms,
        recent_routes,
        last_failure: serde_json::from_value(wire.service.last_failure).ok(),
        quota,
        dashboard,
    })
}

#[derive(Debug, Serialize)]
pub struct QuotaView {
    pub freshness: QuotaFreshness,
    pub observed_at_ms: Option<u64>,
    pub expires_at_ms: Option<u64>,
    pub current: bool,
    pub truncated: bool,
    pub targets: Vec<quota_view::TargetView>,
}

impl QuotaView {
    fn new(quota: &quota_view::QuotaView, now: u64, live: bool) -> Self {
        let freshness = match quota.freshness.as_str() {
            "fresh" => QuotaFreshness::Fresh,
            "stale" => QuotaFreshness::Stale,
            "unavailable" => QuotaFreshness::Unavailable,
            "inapplicable" => QuotaFreshness::Inapplicable,
            _ => QuotaFreshness::Unknown,
        };
        let current = live
            && quota.expires_at_ms.is_none_or(|at| now < at)
            && quota.observed_at_ms.is_none_or(|at| at <= now)
            && (freshness != QuotaFreshness::Fresh || quota.observed_at_ms.is_some());
        let mut targets = quota.targets.clone();
        if !current {
            for target in &mut targets {
                target.waiting_for_usage = None;
                target.blocked = None;
            }
        }
        Self {
            freshness,
            observed_at_ms: quota.observed_at_ms,
            expires_at_ms: quota.expires_at_ms,
            current,
            truncated: quota.truncated,
            targets,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct StatusView {
    pub service: ServiceState,
    #[serde(skip)]
    pub(crate) can_start: bool,
    pub freshness: Freshness,
    pub age_ms: Option<u64>,
    pub last_known: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_service: Option<ServiceState>,
    pub observed_at_ms: Option<u64>,
    pub last_failure: Option<Failure>,
    pub history_available: bool,
    pub recent_routes: Vec<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<QuotaView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<dashboard::Dashboard>,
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
        let live = self.current
            && freshness == Freshness::Fresh
            && snapshot.service == ServiceState::Running;
        let mut dashboard = snapshot.dashboard.clone();
        if let Some(dashboard) = &mut dashboard {
            for provider in &mut dashboard.providers {
                for connection in &mut provider.connections {
                    if !live || connection.resets_at_ms.is_some_and(|at| now_ms >= at) {
                        connection.blocked = None;
                        connection.resets_at_ms = None;
                    }
                    expire_reading(
                        &mut connection.freshness,
                        connection.observed_at_ms,
                        None,
                        now_ms,
                        live,
                    );
                    for window in &mut connection.windows {
                        expire_reading(
                            &mut window.freshness,
                            window.observed_at_ms,
                            window.resets_at_ms,
                            now_ms,
                            live,
                        );
                    }
                }
            }
            if !live {
                for profile in &mut dashboard.profiles {
                    for route in &mut profile.routes {
                        route.next = None;
                        route.next_position = None;
                        route.forecast_stale = false;
                        route.forecast_reason = None;
                        route.reserve = None;
                    }
                }
            }
        }
        StatusView {
            can_start: snapshot.can_start,
            service: if self.current {
                snapshot.service
            } else {
                ServiceState::Unavailable
            },
            freshness,
            age_ms,
            last_known: !self.current,
            last_service: (!self.current).then_some(snapshot.service),
            observed_at_ms: Some(snapshot.observed_at_ms),
            last_failure: snapshot.last_failure,
            history_available: snapshot.recent_routes.is_some(),
            recent_routes: snapshot.recent_routes.clone().unwrap_or_default(),
            quota: snapshot
                .quota
                .as_ref()
                .map(|quota| QuotaView::new(quota, now_ms, live)),
            dashboard,
        }
    }
}

fn expire_reading(
    freshness: &mut String,
    sample: Option<u64>,
    reset: Option<u64>,
    now: u64,
    live: bool,
) {
    let sample_valid = sample.is_some_and(|at| now >= at && now - at <= 120_000);
    if freshness == "fresh" && (!live || !sample_valid || reset.is_some_and(|at| now >= at)) {
        *freshness = "stale".into();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    Running,
    Starting,
    Recovering,
    Failed,
    Stale,
    Offline,
}

impl Preview {
    pub fn parse(value: &OsStr) -> Result<Self, &'static str> {
        match value.to_str() {
            Some("running") => Ok(Self::Running),
            Some("starting") => Ok(Self::Starting),
            Some("recovering") => Ok(Self::Recovering),
            Some("failed") => Ok(Self::Failed),
            Some("stale") => Ok(Self::Stale),
            Some("offline") => Ok(Self::Offline),
            _ => Err(
                "Set RPROXY_MENU_BAR_PREVIEW to running, starting, recovering, failed, stale or offline.",
            ),
        }
    }

    pub fn now_ms(self) -> u64 {
        FIXTURE_NOW_MS
    }

    pub fn snapshot(self) -> Option<Snapshot> {
        let fixture: &[u8] = match self {
            Self::Running => include_bytes!("../fixtures/running.json"),
            Self::Starting => include_bytes!("../fixtures/starting.json"),
            Self::Recovering => include_bytes!("../fixtures/recovering.json"),
            Self::Failed => include_bytes!("../fixtures/failed.json"),
            Self::Stale => include_bytes!("../fixtures/stale.json"),
            Self::Offline => include_bytes!("../fixtures/offline.json"),
        };
        parse_status(fixture).ok()
    }
}

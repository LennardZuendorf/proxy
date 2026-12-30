use super::{labels, quota_view::WindowView};
use serde::{Deserialize, Serialize};

pub const PROFILES: [&str; 4] = ["default", "mixed", "claude-only", "chatgpt-only"];
pub const TIERS: [&str; 4] = ["genius", "smart", "responsive", "efficient"];
pub const MAX_CONNECTIONS: usize = 16;
pub const MAX_WINDOWS: usize = 8;
pub const MAX_TARGETS: usize = 8;
pub const MAX_PROFILES: usize = 8;
pub const MAX_ROUTES: usize = 8;
pub const MAX_PROVIDERS: usize = 6;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Dashboard {
    pub providers: Vec<Provider>,
    pub profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Provider {
    pub provider: String,
    pub connections: Vec<Connection>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Connection {
    pub freshness: String,
    pub observed_at_ms: Option<u64>,
    pub windows: Vec<WindowView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<String>,
    #[serde(default, skip_serializing_if = "Plans::is_empty")]
    pub plans: Plans,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub meridian_required: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Plans {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt: Option<String>,
}

impl Plans {
    fn is_empty(&self) -> bool {
        self.claude.is_none() && self.chatgpt.is_none()
    }

    fn sanitize(&mut self) {
        self.claude = self.claude.take().filter(|plan| {
            matches!(
                plan.as_str(),
                "Free" | "Pro" | "Max" | "Max 5x" | "Max 20x" | "Team" | "Enterprise" | "API"
            )
        });
        self.chatgpt = self.chatgpt.take().filter(|plan| {
            matches!(
                plan.as_str(),
                "Free"
                    | "Go"
                    | "Plus"
                    | "Pro"
                    | "Pro Lite"
                    | "Pro (legacy)"
                    | "Team"
                    | "Business"
                    | "Enterprise"
                    | "API"
            )
        });
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    pub name: String,
    pub routes: Vec<Route>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Route {
    pub tier: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_source: Option<PolicySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forecast_reason: Option<ForecastReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<ReserveSummary>,
    pub next: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_position: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forecast_stale: bool,
    pub targets: Vec<Target>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicySource {
    Default,
    Provider,
    Connection,
    Profile,
    Route,
    Target,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForecastReason {
    Healthy,
    ReserveProtected,
    Tight,
    QuotaUnknown,
    Ordered,
    Pinned,
    Weighted,
    Exhausted,
    Unavailable,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReserveSummary {
    pub provider: String,
    pub window: String,
    pub floor_percent: f64,
    pub projected_percent: f64,
    pub source: PolicySource,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Target {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

pub fn effort(value: &str) -> Option<&str> {
    matches!(
        value,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "persistent"
    )
    .then_some(value)
}

impl Target {
    fn sanitize(&mut self) {
        self.provider = labels::provider(&self.provider).into();
        self.model = labels::model(&self.model).into();
        self.effort = self.effort.as_deref().and_then(effort).map(str::to_owned);
    }
}

impl Dashboard {
    pub fn sanitize(&mut self) {
        self.truncated |=
            self.providers.len() > MAX_PROVIDERS || self.profiles.len() > MAX_PROFILES;
        self.providers.truncate(MAX_PROVIDERS);
        for provider in &mut self.providers {
            provider.provider = labels::provider(&provider.provider).into();
            self.truncated |= provider.connections.len() > MAX_CONNECTIONS;
            provider.connections.truncate(MAX_CONNECTIONS);
            for connection in &mut provider.connections {
                connection
                    .serves
                    .retain(|provider| matches!(provider.as_str(), "claude" | "chatgpt"));
                connection.serves.sort_unstable();
                connection.serves.dedup();
                connection.plans.sanitize();
                connection.freshness = match connection.freshness.as_str() {
                    state @ ("fresh" | "stale" | "unavailable" | "inapplicable") => state.into(),
                    _ => "unknown".into(),
                };
                self.truncated |= connection.windows.len() > MAX_WINDOWS;
                connection.windows.truncate(MAX_WINDOWS);
                for window in &mut connection.windows {
                    window.sanitize();
                }
            }
        }
        self.profiles.retain(|profile| {
            PROFILES.contains(&profile.name.as_str())
                || profile.name == "custom"
                    && profile
                        .ordinal
                        .is_some_and(|n| (1..=MAX_PROFILES).contains(&n))
        });
        self.profiles.truncate(MAX_PROFILES);
        for profile in &mut self.profiles {
            if profile.name != "custom" {
                profile.ordinal = None;
            }
            self.truncated |= profile.routes.len() > MAX_ROUTES;
            profile.routes.retain(|route| {
                TIERS.contains(&route.tier.as_str())
                    || route.tier == "custom"
                        && route.ordinal.is_some_and(|n| (1..=MAX_ROUTES).contains(&n))
            });
            profile.routes.truncate(MAX_ROUTES);
            for route in &mut profile.routes {
                if route.tier != "custom" {
                    route.ordinal = None;
                }
                route.mode = match route.mode.as_str() {
                    mode @ ("default" | "intelligent" | "pinned" | "saving" | "spread") => {
                        mode.into()
                    }
                    _ => "unknown".into(),
                };
                route.preset = route.preset.take().filter(|preset| {
                    matches!(
                        preset.as_str(),
                        "balanced" | "pace_allowance" | "exhaust_in_order"
                    )
                });
                if route.preset.is_none() {
                    route.preset_source = None;
                }
                route.reserve = route.reserve.take().and_then(|mut reserve| {
                    if !(0.0..=100.0).contains(&reserve.floor_percent)
                        || !reserve.projected_percent.is_finite()
                    {
                        return None;
                    }
                    reserve.provider = labels::provider(&reserve.provider).into();
                    reserve.window = labels::window(&reserve.window).into();
                    reserve.projected_percent = reserve.projected_percent.clamp(0.0, 100.0);
                    Some(reserve)
                });
                if let Some(target) = &mut route.next {
                    target.sanitize();
                }
                self.truncated |= route.targets.len() > MAX_TARGETS;
                route.targets.truncate(MAX_TARGETS);
                if route.next.is_none() {
                    route.next_position = None;
                }
                for target in &mut route.targets {
                    target.sanitize();
                }
            }
        }
    }
}

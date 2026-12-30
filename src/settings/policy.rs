use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

macro_rules! policy_words {
    ($name:ident { $($variant:ident => $word:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $word)] $variant),+
        }

        impl $name {
            pub const WORDS: &[&str] = &[$($word),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $word),+ }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str(self.as_str())
            }
        }
    };
}

policy_words!(ModelProvider {
    Claude => "claude",
    Chatgpt => "chatgpt",
    OllamaCloud => "ollama-cloud",
    OpencodeGo => "opencode-go",
    Openrouter => "openrouter",
});
policy_words!(ReserveWindow {
    FiveHour => "five_hour",
    Weekly => "weekly",
    WeeklyFamily => "weekly_family",
    Monthly => "monthly",
    Budget => "budget",
    Other => "other",
});
policy_words!(Preset {
    Balanced => "balanced",
    PaceAllowance => "pace_allowance",
    ExhaustInOrder => "exhaust_in_order",
});
policy_words!(Strategy { QuotaRanked => "quota_ranked", Ordered => "ordered" });
policy_words!(ReserveBehavior { Soft => "soft", Protect => "protect", Ignore => "ignore" });
policy_words!(SwitchTrigger {
    ConfirmedExhaustion => "confirmed_exhaustion",
    RateLimited => "rate_limited",
    RetryableOutage => "retryable_outage",
});
policy_words!(Uncertainty {
    Allow => "allow",
    FallbackOnly => "fallback_only",
    Exclude => "exclude",
});

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReserveRule {
    Fixed {
        percent: f64,
    },
    PerDayRemaining {
        percent_per_day: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_percent: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_percent: Option<f64>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowancePolicy {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reserves: BTreeMap<ReserveWindow, ReserveRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_quota: Option<Uncertainty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_quota: Option<Uncertainty>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_behavior: Option<ReserveBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_on: Option<Vec<SwitchTrigger>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, skip_serializing_if = "super::is_default")]
    pub selection: SelectionPatch,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_overrides: BTreeMap<ModelProvider, AllowancePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connection_overrides: BTreeMap<String, AllowancePolicy>,
}

impl AllowancePolicy {
    pub(super) fn validate(&self, path: &str) -> std::io::Result<()> {
        for (window, rule) in &self.reserves {
            let path = format!("{path}.reserves.{}", window.as_str());
            let check = |field, percent| {
                if super::percentage(percent) {
                    Ok(())
                } else {
                    Err(super::invalid(format!(
                        "{path}.{field}: must be from 0 to 100"
                    )))
                }
            };
            match *rule {
                ReserveRule::Fixed { percent } => check("percent", percent)?,
                ReserveRule::PerDayRemaining {
                    percent_per_day,
                    min_percent,
                    max_percent,
                } => {
                    check("percent_per_day", percent_per_day)?;
                    if let Some(min) = min_percent {
                        check("min_percent", min)?;
                    }
                    if let Some(max) = max_percent {
                        check("max_percent", max)?;
                    }
                    if let (Some(min), Some(max)) = (min_percent, max_percent)
                        && min > max
                    {
                        return Err(super::invalid(format!(
                            "{path}.min_percent: must not exceed max_percent"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

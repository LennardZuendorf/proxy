use crate::settings::{
    AllowancePolicy, PolicyValues, Preset, ReserveBehavior, ReserveRule, ReserveWindow, RouteMode,
    SelectionPatch, Settings, Strategy, SwitchTrigger, Uncertainty,
};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PolicyScope {
    Default,
    Provider,
    Connection,
    Profile,
    Route,
    Target,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Source {
    pub scope: PolicyScope,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
}

impl Source {
    pub(crate) fn new(scope: PolicyScope, path: String) -> Self {
        Self {
            scope,
            path,
            preset: None,
        }
    }

    pub(crate) fn at(&self, field: &str) -> Self {
        Self::new(self.scope, format!("{}/{field}", self.path))
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Sourced<T> {
    pub value: T,
    pub source: Source,
}

impl<T> Sourced<T> {
    pub fn new(value: T, source: Source) -> Self {
        Self { value, source }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Selection {
    pub strategy: Sourced<Strategy>,
    pub reserve_behavior: Sourced<ReserveBehavior>,
    pub switch_on: Sourced<Vec<SwitchTrigger>>,
}

impl Selection {
    fn preset(preset: Preset, source: Source) -> Self {
        use SwitchTrigger::{ConfirmedExhaustion, RateLimited, RetryableOutage};
        let (strategy, behavior) = match preset {
            Preset::Balanced => (Strategy::QuotaRanked, ReserveBehavior::Soft),
            Preset::PaceAllowance => (Strategy::QuotaRanked, ReserveBehavior::Protect),
            Preset::ExhaustInOrder => (Strategy::Ordered, ReserveBehavior::Ignore),
        };
        let mut switches = vec![ConfirmedExhaustion];
        if preset != Preset::ExhaustInOrder {
            switches.extend([RateLimited, RetryableOutage]);
        }
        Self {
            strategy: Sourced::new(strategy, source.clone()),
            reserve_behavior: Sourced::new(behavior, source.clone()),
            switch_on: Sourced::new(switches, source),
        }
    }

    fn apply(&mut self, patch: &SelectionPatch, at: &Source) {
        if let Some(strategy) = patch.strategy {
            self.strategy = Sourced::new(strategy, at.at("strategy"));
        }
        if let Some(reserve_behavior) = patch.reserve_behavior {
            self.reserve_behavior = Sourced::new(reserve_behavior, at.at("reserve_behavior"));
        }
        if let Some(switch_on) = &patch.switch_on {
            self.switch_on = Sourced::new(switch_on.clone(), at.at("switch_on"));
        }
    }
}

#[derive(Debug)]
pub(crate) struct TargetRules {
    pub reserves: BTreeMap<ReserveWindow, Sourced<ReserveRule>>,
    pub unknown: Sourced<Uncertainty>,
    pub stale: Sourced<Uncertainty>,
    pub numeric_reserve_source: Source,
    pub estimate_source: Source,
}

impl TargetRules {
    fn new(
        route_path: &Source,
        index: usize,
        target_reserve: bool,
        baseline: &PolicyValues,
    ) -> Self {
        Self {
            reserves: BTreeMap::new(),
            unknown: Sourced::new(
                Uncertainty::Allow,
                Source::new(PolicyScope::Default, "defaults/unknown_quota".into()),
            ),
            stale: Sourced::new(
                Uncertainty::FallbackOnly,
                Source::new(PolicyScope::Default, "defaults/stale_quota".into()),
            ),
            numeric_reserve_source: if target_reserve {
                Source::new(
                    PolicyScope::Target,
                    format!("{}/targets/{index}/reserve", route_path.path),
                )
            } else if baseline.intelligent_reserve != PolicyValues::default().intelligent_reserve {
                route_path.at("policy/intelligent_reserve")
            } else {
                Source::new(PolicyScope::Default, "defaults/intelligent_reserve".into())
            },
            estimate_source: route_path.at("policy"),
        }
    }

    fn apply(&mut self, policy: &AllowancePolicy, at: &Source) -> bool {
        for (&window, rule) in &policy.reserves {
            self.reserves.insert(
                window,
                Sourced::new(*rule, at.at(&format!("reserves/{}", window.as_str()))),
            );
        }
        if let Some(unknown) = policy.unknown_quota {
            self.unknown = Sourced::new(unknown, at.at("unknown_quota"));
        }
        if let Some(stale) = policy.stale_quota {
            self.stale = Sourced::new(stale, at.at("stale_quota"));
        }
        !policy.reserves.is_empty()
            || policy.unknown_quota.is_some()
            || policy.stale_quota.is_some()
    }
}

/// One policy resolution for a request or a preview. Targets retain their original
/// index so later capability checks cannot shift a quota rule to another target.
#[derive(Debug, Serialize)]
pub(crate) struct Effective {
    pub scope: &'static str,
    pub routing_profile: Option<String>,
    pub preset: Preset,
    pub preset_source: Source,
    pub selection: Selection,
    #[serde(skip)]
    pub targets: Vec<TargetRules>,
}

impl Effective {
    pub(crate) fn resolve(settings: &Settings, alias: &str, mode: RouteMode) -> Option<Self> {
        if mode != RouteMode::Intelligent || settings.version != 2 {
            return None;
        }
        let route = settings.routes.get(alias)?;
        let route_path = Source::new(PolicyScope::Route, format!("/routes/{}", segment(alias)));
        let profile_id = route.routing_profile.as_deref();
        let profile = profile_id.and_then(|id| settings.routing_profiles.get(id));
        let profile_path = profile_id.map(|id| {
            Source::new(
                PolicyScope::Profile,
                format!("/routing_profiles/{}", segment(id)),
            )
        });
        let (preset, mut preset_source) = if let Some(preset) = route.preset {
            (preset, route_path.at("preset"))
        } else if let Some((profile, at)) = profile.zip(profile_path.as_ref())
            && let Some(preset) = profile.preset
        {
            (preset, at.at("preset"))
        } else {
            (
                Preset::Balanced,
                Source::new(PolicyScope::Default, "presets/balanced".into()),
            )
        };
        preset_source.preset = Some(preset);
        let mut selection = Selection::preset(preset, preset_source.clone());
        let mut active = route.preset.is_some() || route.selection != SelectionPatch::default();
        if let Some((profile, at)) = profile.zip(profile_path.as_ref()) {
            active |= profile.preset.is_some() || profile.selection != SelectionPatch::default();
            if route.preset.is_none() {
                selection.apply(&profile.selection, &at.at("selection"));
            }
        }
        selection.apply(&route.selection, &route_path.at("selection"));
        let targets = route
            .targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                let mut rules =
                    TargetRules::new(&route_path, index, target.reserve.is_some(), &route.policy);
                let Some(connection) = settings.connections.get(&target.connection) else {
                    return rules;
                };
                let provider = connection.logical_provider(&target.model);
                let provider_key = provider.as_str();
                let connection_key = segment(&target.connection);
                let provider_path = Source::new(
                    PolicyScope::Provider,
                    format!("/provider_policies/{provider_key}"),
                );
                let connection_path = Source::new(
                    PolicyScope::Connection,
                    format!("/connections/{connection_key}/quota_policy"),
                );
                let policies = [
                    (
                        settings.provider_policies.get(&provider),
                        Some(provider_path),
                    ),
                    (Some(&connection.quota_policy), Some(connection_path)),
                    (
                        profile.and_then(|p| p.provider_overrides.get(&provider)),
                        profile_path
                            .as_ref()
                            .map(|p| p.at(&format!("provider_overrides/{provider_key}"))),
                    ),
                    (
                        profile.and_then(|p| p.connection_overrides.get(&target.connection)),
                        profile_path
                            .as_ref()
                            .map(|p| p.at(&format!("connection_overrides/{connection_key}"))),
                    ),
                    (
                        route.provider_overrides.get(&provider),
                        Some(route_path.at(&format!("provider_overrides/{provider_key}"))),
                    ),
                    (
                        route.connection_overrides.get(&target.connection),
                        Some(route_path.at(&format!("connection_overrides/{connection_key}"))),
                    ),
                ];
                for (policy, at) in policies {
                    if let Some((policy, at)) = policy.zip(at) {
                        active |= rules.apply(policy, &at);
                    }
                }
                rules
            })
            .collect();
        active.then_some(Self {
            scope: "new_identified_session",
            routing_profile: profile_id.map(str::to_owned),
            preset,
            preset_source,
            selection,
            targets,
        })
    }
}

fn segment(id: &str) -> String {
    id.replace('~', "~0").replace('/', "~1")
}

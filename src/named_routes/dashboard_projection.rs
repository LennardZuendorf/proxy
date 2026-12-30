use super::{
    ConnectionProvider, Prepared, Requirements, Settings, connection_usage, mode_name, prepare,
    preview_with_policy,
};
use crate::{
    Proxy,
    hosted::Protocol,
    meridian_usage::CREDITS,
    quota::Freshness,
    route_policy::{Classification, resolved::PolicyScope},
    settings::{Connection, Strategy},
    status::{dashboard, labels, provider_name, quota_view::WindowView, usage},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::SystemTime,
};

pub(crate) fn dashboard(
    proxy: &Proxy,
    settings: &Settings,
    now: SystemTime,
) -> dashboard::Dashboard {
    let mut truncated = false;
    let providers = provider_groups(proxy, settings, now, &mut truncated);
    let profiles = profiles(proxy, settings, &mut truncated);
    dashboard::Dashboard {
        providers,
        profiles,
        truncated,
    }
}

fn provider_groups(
    proxy: &Proxy,
    settings: &Settings,
    now: SystemTime,
    truncated: &mut bool,
) -> Vec<dashboard::Provider> {
    let mut groups = BTreeMap::<&str, Vec<dashboard::Connection>>::new();
    let mut known_seats = HashSet::new();
    let mut legacy_chatgpt = false;
    let mut legacy_chatgpt_used = false;
    for (name, connection) in &settings.connections {
        let models = settings
            .routes
            .values()
            .flat_map(|route| route.all_targets())
            .filter(|target| target.connection == *name)
            .map(|target| target.model.as_str());
        match connection.provider {
            ConnectionProvider::Chatgpt => {
                legacy_chatgpt = true;
                legacy_chatgpt_used |= models.into_iter().next().is_some();
            }
            ConnectionProvider::Meridian => {
                let mut providers: BTreeSet<_> = models
                    .map(|model| connection.logical_provider(model).as_str())
                    .collect();
                if let Some(provider) = connection.model_provider {
                    providers.insert(provider.as_str());
                }
                if providers.is_empty() {
                    groups.entry("meridian").or_default().push(unavailable());
                }
                for provider in providers {
                    let chatgpt = provider == "chatgpt";
                    let mut row = unavailable();
                    row.serves.push(provider.into());
                    if let Ok(reading) = proxy
                        .providers
                        .dashboard_native_windows(connection, chatgpt, now)
                    {
                        let observation = reading.observation;
                        row.windows = display_windows(
                            observation
                                .buckets
                                .iter()
                                .filter(|bucket| bucket.id != CREDITS)
                                .map(|bucket| (bucket, Some(provider))),
                            now,
                            truncated,
                        );
                        row.observed_at_ms = observed_at(&row.windows);
                        // The account identity is verified by the snapshot that supplied these windows.
                        // Never serialize it or join rows on their percentages, names or reset times.
                        if row.observed_at_ms.is_some()
                            && !known_seats.insert((provider, reading.account))
                        {
                            continue;
                        }
                        row.freshness = match observation.freshness {
                            Freshness::Fresh
                                if row.windows.iter().any(|w| w.freshness == "stale") =>
                            {
                                "stale"
                            }
                            Freshness::Fresh if row.observed_at_ms.is_some() => "fresh",
                            Freshness::Stale if row.observed_at_ms.is_some() => "stale",
                            Freshness::Inapplicable => "inapplicable",
                            _ => "unavailable",
                        }
                        .into();
                        let slot = if chatgpt {
                            &mut row.plans.chatgpt
                        } else {
                            &mut row.plans.claude
                        };
                        *slot = reading.plan.map(str::to_owned);
                    }
                    groups.entry(provider).or_default().push(row);
                }
            }
            provider => {
                let cached = connection_usage(proxy, settings, name, connection, now);
                let mut row = unavailable();
                row.windows = display_windows(
                    cached
                        .buckets
                        .iter()
                        .map(|(bucket, serves)| (bucket, *serves)),
                    now,
                    truncated,
                );
                row.observed_at_ms = observed_at(&row.windows);
                row.freshness = match cached.state {
                    _ if row.observed_at_ms.is_none() => "unavailable",
                    "stale" => "stale",
                    "unknown" => "unavailable",
                    _ if row.windows.iter().any(|window| window.freshness == "stale") => "stale",
                    _ => "fresh",
                }
                .into();
                row.blocked = (cached.state == "exhausted").then_some(true);
                row.resets_at_ms = cached
                    .reset
                    .and_then(|reset| reset.as_millis().try_into().ok());
                groups.entry(provider_name(provider)).or_default().push(row);
            }
        }
    }
    if legacy_chatgpt && (legacy_chatgpt_used || !groups.contains_key("chatgpt")) {
        groups
            .entry("chatgpt")
            .or_default()
            .push(dashboard::Connection {
                meridian_required: true,
                ..unavailable()
            });
    }
    groups
        .into_iter()
        .map(|(provider, mut connections)| {
            *truncated |= connections.len() > dashboard::MAX_CONNECTIONS;
            connections.truncate(dashboard::MAX_CONNECTIONS);
            dashboard::Provider {
                provider: provider.into(),
                connections,
            }
        })
        .collect()
}

fn unavailable() -> dashboard::Connection {
    dashboard::Connection {
        freshness: "unavailable".into(),
        observed_at_ms: None,
        windows: vec![],
        serves: vec![],
        plans: dashboard::Plans::default(),
        blocked: None,
        resets_at_ms: None,
        meridian_required: false,
    }
}

fn display_windows<'a>(
    buckets: impl Iterator<Item = (&'a crate::quota::QuotaBucket, Option<&'a str>)>,
    now: SystemTime,
    truncated: &mut bool,
) -> Vec<WindowView> {
    let mut windows: Vec<_> = buckets
        .take(dashboard::MAX_WINDOWS + 1)
        .map(|(bucket, serves)| {
            let mut window = usage::window(bucket, now).0;
            window.serves = serves.map(str::to_owned);
            window
        })
        .collect();
    *truncated |= windows.len() > dashboard::MAX_WINDOWS;
    windows.truncate(dashboard::MAX_WINDOWS);
    windows
}

fn observed_at(windows: &[WindowView]) -> Option<u64> {
    windows
        .iter()
        .filter_map(|window| window.observed_at_ms)
        .min()
}

fn profiles(proxy: &Proxy, settings: &Settings, truncated: &mut bool) -> Vec<dashboard::Profile> {
    if !settings.routing_profiles.is_empty() {
        *truncated |= settings.routing_profiles.len() > dashboard::MAX_PROFILES;
        return settings
            .routing_profiles
            .keys()
            .take(dashboard::MAX_PROFILES)
            .enumerate()
            .map(|(index, id)| configured_profile(proxy, settings, id, index, truncated))
            .collect();
    }
    let mut inferred: Vec<_> = dashboard::PROFILES
        .into_iter()
        .filter_map(|name| {
            let routes: Vec<_> = dashboard::TIERS
                .into_iter()
                .filter_map(|tier| {
                    let alias = if name == "default" {
                        tier.into()
                    } else {
                        format!("{name}-{tier}")
                    };
                    project_route(proxy, settings, &alias, tier, None, truncated)
                })
                .collect();
            (!routes.is_empty()).then_some(dashboard::Profile {
                name: name.into(),
                routes,
                ordinal: None,
            })
        })
        .collect();
    if inferred.iter().any(|profile| profile.name != "default") {
        inferred.retain(|profile| profile.name != "default");
    }
    inferred
}

fn configured_profile(
    proxy: &Proxy,
    settings: &Settings,
    id: &str,
    index: usize,
    truncated: &mut bool,
) -> dashboard::Profile {
    let mut aliases: Vec<_> = settings
        .routes
        .iter()
        .filter(|(_, route)| {
            route.routing_profile.as_deref() == Some(id) && !route.targets.is_empty()
        })
        .map(|(alias, _)| alias.as_str())
        .collect();
    aliases.sort_by_key(|alias| {
        let tier = tier_alias(alias, id);
        let order = dashboard::TIERS
            .iter()
            .position(|candidate| *candidate == tier)
            .unwrap_or(dashboard::TIERS.len());
        (order, *alias != tier)
    });
    *truncated |= aliases.len() > dashboard::MAX_ROUTES;
    let mut shown_tiers = HashSet::new();
    let mut custom = 0;
    let routes = aliases
        .into_iter()
        .take(dashboard::MAX_ROUTES)
        .filter_map(|alias| {
            let tier = tier_alias(alias, id);
            let (tier, ordinal) = if dashboard::TIERS.contains(&tier) && shown_tiers.insert(tier) {
                (tier, None)
            } else {
                custom += 1;
                ("custom", Some(custom))
            };
            project_route(proxy, settings, alias, tier, ordinal, truncated)
        })
        .collect();
    let public = dashboard::PROFILES.contains(&id);
    dashboard::Profile {
        name: if public { id } else { "custom" }.into(),
        ordinal: (!public).then_some(index + 1),
        routes,
    }
}

fn tier_alias<'a>(alias: &'a str, profile: &str) -> &'a str {
    alias
        .strip_prefix(profile)
        .and_then(|tail| tail.strip_prefix('-'))
        .unwrap_or(alias)
}

fn target_view(connection: &Connection, model: &str, effort: Option<&str>) -> dashboard::Target {
    dashboard::Target {
        provider: connection.logical_provider(model).as_str().into(),
        model: labels::model(model).into(),
        effort: effort.and_then(dashboard::effort).map(str::to_owned),
    }
}

fn project_route(
    proxy: &Proxy,
    settings: &Settings,
    alias: &str,
    tier: &str,
    ordinal: Option<usize>,
    truncated: &mut bool,
) -> Option<dashboard::Route> {
    let route = settings.routes.get(alias)?;
    if route.targets.is_empty() {
        return None;
    }
    let mode = settings.effective_mode(alias, None);
    let requirements = Requirements {
        protocol: if settings.speaks_messages(alias) {
            Protocol::Messages
        } else {
            Protocol::Responses
        },
        tools: true,
        binding: None,
        body: None,
    };
    let Prepared { items, policy, .. } = prepare(proxy, settings, alias, mode, requirements);
    let (decision, selected, forecast_stale) =
        preview_with_policy(proxy, alias, mode, &items, policy.as_ref());
    let configured = route.for_mode(mode);
    *truncated |= configured.len() > dashboard::MAX_TARGETS;
    let targets: Vec<_> = configured
        .iter()
        .take(dashboard::MAX_TARGETS)
        .filter_map(|spec| {
            let connection = settings.connections.get(&spec.connection)?;
            Some(target_view(connection, &spec.model, spec.effort.as_deref()))
        })
        .collect();
    let next = selected.and_then(|index| {
        let spec = &items[index].spec;
        let connection = settings.connections.get(&spec.connection)?;
        Some(target_view(connection, &spec.model, spec.effort.as_deref()))
    });
    let next_position = selected
        .map(|i| items[i].index)
        .filter(|&i| i < targets.len());
    let protected = decision
        .assessments
        .iter()
        .enumerate()
        .take(selected.unwrap_or(items.len()))
        .find(|(_, assessment)| assessment.reason == "reserve_protected");
    let reserve = protected
        .map(|(index, assessment)| (index, assessment, true))
        .or_else(|| selected.map(|index| (index, &decision.assessments[index], false)))
        .and_then(|(index, assessment, crossed)| {
            let reading = assessment
                .reserve_windows
                .iter()
                .filter(|window| !crossed || window.crossed)
                .filter_map(|window| Some((window, window.floor_percent?)))
                .min_by(|(a, floor_a), (b, floor_b)| {
                    (a.projected_percent - floor_a).total_cmp(&(b.projected_percent - floor_b))
                })?;
            let spec = &items[index].spec;
            let connection = settings.connections.get(&spec.connection)?;
            Some(dashboard::ReserveSummary {
                provider: connection.logical_provider(&spec.model).as_str().into(),
                window: reading.0.window.as_str().into(),
                floor_percent: reading.1,
                projected_percent: reading.0.projected_percent,
                source: policy_source(reading.0.rule.source.scope),
            })
        });
    let forecast_reason = policy.as_ref().map(|policy| {
        use dashboard::ForecastReason;
        if protected.is_some() {
            return ForecastReason::ReserveProtected;
        }
        let Some(index) = selected else {
            return if !items.is_empty()
                && decision
                    .assessments
                    .iter()
                    .all(|a| a.class == Classification::Exhausted)
            {
                ForecastReason::Exhausted
            } else {
                ForecastReason::Unavailable
            };
        };
        match decision.assessments[index].class {
            Classification::Healthy if policy.selection.strategy.value == Strategy::Ordered => {
                ForecastReason::Ordered
            }
            Classification::Healthy => ForecastReason::Healthy,
            Classification::Unknown => ForecastReason::QuotaUnknown,
            Classification::Tight => ForecastReason::Tight,
            _ => ForecastReason::Unknown,
        }
    });
    Some(dashboard::Route {
        tier: tier.into(),
        mode: mode_name(mode).into(),
        ordinal,
        next,
        next_position,
        forecast_stale,
        targets,
        preset: policy.as_ref().map(|p| p.preset.as_str().into()),
        preset_source: policy
            .as_ref()
            .map(|p| policy_source(p.preset_source.scope)),
        forecast_reason,
        reserve,
    })
}

fn policy_source(scope: PolicyScope) -> dashboard::PolicySource {
    use dashboard::PolicySource::*;
    match scope {
        PolicyScope::Default => Default,
        PolicyScope::Provider => Provider,
        PolicyScope::Connection => Connection,
        PolicyScope::Profile => Profile,
        PolicyScope::Route => Route,
        PolicyScope::Target => Target,
    }
}

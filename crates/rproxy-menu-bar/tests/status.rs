use rproxy_menu_bar::status::{
    Freshness, Preview, QuotaFreshness, ServiceState, StatusState, parse_status,
};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000_000;

fn snapshot_with(service: &str, observed_at_ms: u64) -> Value {
    json!({
        "schema_version": 1,
        "observed_at_ms": observed_at_ms,
        "service": { "state": service, "extra": 1 },
        "extra": { "ignored": true }
    })
}

fn project(input: Value, now: u64) -> rproxy_menu_bar::status::StatusView {
    let mut state = StatusState::default();
    state.update(parse_status(&serde_json::to_vec(&input).unwrap()).ok());
    state.view(now)
}

#[test]
fn status_optional_fields_degrade_independently() {
    let mut input = snapshot_with("running", NOW);
    input["recent_routes"] = json!([
        {"alias":"smart","provider":"p","model":"m","reason":"fallback", "extra": 3},
        {"alias":"broken","provider":"p","model":"m"},
        {"alias":"efficient","provider":"p","model":"m","reason":"primary"}
    ]);
    input["quota"] = json!({"freshness": "future-enum", "observed_at_ms": NOW});
    let view = project(input.clone(), NOW);
    assert_eq!(view.service, ServiceState::Running);
    assert_eq!(
        view.recent_routes
            .iter()
            .map(|route| route.alias.as_str())
            .collect::<Vec<_>>(),
        ["smart", "efficient"]
    );
    assert_eq!(view.quota.unwrap().freshness, QuotaFreshness::Unknown);

    input["recent_routes"] = json!({"alias": "wrong shape"});
    input["quota"] = json!({"freshness":"fresh","observed_at_ms":"wrong type"});
    let malformed = project(input, NOW);
    assert!(malformed.recent_routes.is_empty());
    assert!(malformed.quota.is_none());

    let absent = project(snapshot_with("future-state", NOW), NOW);
    assert_eq!(absent.service, ServiceState::Unknown);
    assert!(absent.recent_routes.is_empty());
    assert!(serde_json::to_value(absent).unwrap().get("quota").is_none());
}

#[test]
fn status_invalid_required_fields_are_unavailable() {
    let array = json!([1, NOW, {"state":"failed", "can_start":true}]);
    assert!(parse_status(&serde_json::to_vec(&array).unwrap()).is_err());
    for (field, invalid) in [
        ("service", json!(["failed", true])),
        ("schema_version", json!(2)),
        ("observed_at_ms", json!(-1)),
        ("service", json!({"state": 1})),
    ] {
        let mut input = snapshot_with("running", NOW);
        input[field] = invalid;
        assert!(parse_status(&serde_json::to_vec(&input).unwrap()).is_err());
        assert_eq!(project(input, NOW).service, ServiceState::Unavailable);
    }
}

#[test]
fn dashboard_retains_configuration_and_expires_live_data() {
    let mut input = snapshot_with("running", NOW);
    input["dashboard"] = json!({
        "providers": [{
            "provider": "meridian",
            "connections": [{
                "freshness": "fresh",
                "observed_at_ms": NOW,
                "plans": {"claude": "Max 5x", "chatgpt": "private-value"},
                "blocked": true,
                "resets_at_ms": NOW + 100,
                "windows": [{
                    "kind": "weekly",
                    "serves": "claude",
                    "freshness": "fresh",
                    "remaining_percent": 23,
                    "observed_at_ms": NOW,
                    "resets_at_ms": NOW + 100
                }]
            }]
        }],
        "profiles": [{
            "name": "mixed",
            "routes": [{
                "tier": "smart", "mode": "intelligent",
                "preset": "pace_allowance", "preset_source": "profile",
                "forecast_reason": "reserve_protected",
                "reserve": {"provider": "claude", "window": "weekly", "floor_percent": 20,
                            "projected_percent": 15, "source": "route"},
                "next": {"provider": "meridian", "model": "claude-opus-5-5", "effort": "high"},
                "forecast_stale": true,
                "next_position": 9,
                "targets": [{"provider": "meridian", "model": "claude-opus-5-5", "effort": "private-value"}]
            }]
        }]
    });

    let dashboard_at = |now| serde_json::to_value(project(input.clone(), now)).unwrap();
    let live = dashboard_at(NOW);
    let connection = &live["dashboard"]["providers"][0]["connections"][0];
    let route = &live["dashboard"]["profiles"][0]["routes"][0];
    assert_eq!(connection["plans"], json!({"claude": "Max 5x"}));
    assert_eq!(connection["blocked"], true);
    assert_eq!(route["forecast_stale"], true);
    assert_eq!(route["next_position"], 9);
    assert_eq!(route["preset_source"], "profile");
    assert_eq!(route["forecast_reason"], "reserve_protected");
    assert_eq!(route["reserve"]["source"], "route");
    assert_eq!(
        live.pointer("/dashboard/profiles/0/routes/0/next/effort")
            .unwrap(),
        "high"
    );
    assert!(
        live.pointer("/dashboard/profiles/0/routes/0/targets/0/effort")
            .is_none()
    );
    assert_eq!(
        live.pointer("/dashboard/providers/0/connections/0/windows/0/serves")
            .unwrap(),
        "claude"
    );
    assert_eq!(
        live.pointer("/dashboard/profiles/0/routes/0/next/model")
            .unwrap(),
        "claude-opus-5-5"
    );
    let expired = dashboard_at(NOW + 100);
    assert!(
        expired["dashboard"]["providers"][0]["connections"][0]
            .get("blocked")
            .is_none()
    );
    assert_eq!(
        expired
            .pointer("/dashboard/providers/0/connections/0/windows/0/freshness")
            .unwrap(),
        "stale"
    );
    let stale = dashboard_at(NOW + 10_001);
    let stale_route = &stale["dashboard"]["profiles"][0]["routes"][0];
    assert_eq!(stale_route["preset"], "pace_allowance");
    assert!(stale_route.get("forecast_reason").is_none());
    assert!(stale_route.get("reserve").is_none());
    assert!(
        stale["dashboard"]["profiles"][0]["routes"][0]
            .get("next_position")
            .is_none()
    );
    assert!(
        stale
            .pointer("/dashboard/profiles/0/routes/0/next")
            .unwrap()
            .is_null()
    );
    assert_eq!(
        stale
            .pointer("/dashboard/profiles/0/routes/0/targets/0/model")
            .unwrap(),
        "claude-opus-5-5"
    );
}

#[test]
fn dashboard_drops_private_policy_paths_and_keeps_numbered_profiles() {
    let mut input = snapshot_with("running", NOW);
    input["dashboard"] = json!({
        "providers": [],
        "profiles": [
            {"name": "private-profile-title", "ordinal": 1, "routes": []},
            {"name": "custom", "ordinal": 2, "routes": [
                {"tier": "private-route-name", "ordinal": 1,
                 "mode": "intelligent", "next": null, "targets": []},
                {"tier": "custom", "ordinal": 2, "mode": "intelligent", "next": null, "targets": [],
                 "preset": "private-preset-name", "preset_source": "/private/source",
                 "forecast_reason": "/private/reason",
                 "reserve": {"provider": "private-provider", "window": "private-window",
                             "floor_percent": 20, "projected_percent": 15, "source": "/private/override"}}
            ]}
        ]
    });
    let view = serde_json::to_value(project(input, NOW)).unwrap();
    let profiles = view["dashboard"]["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["ordinal"], 2);
    let routes = profiles[0]["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0]["ordinal"], 2);
    assert!(routes[0].get("preset").is_none());
    assert!(routes[0].get("preset_source").is_none());
    assert_eq!(routes[0]["forecast_reason"], "unknown");
    assert_eq!(routes[0]["reserve"]["source"], "unknown");
    assert!(!view.to_string().contains("private"));
}

#[test]
fn status_age_boundaries_and_last_known() {
    let mut input = snapshot_with("running", NOW);
    input["quota"] = json!({"freshness":"fresh","observed_at_ms":NOW});
    let mut state = StatusState::default();
    state.update(Some(
        parse_status(&serde_json::to_vec(&input).unwrap()).unwrap(),
    ));
    assert_eq!(state.view(NOW - 1).freshness, Freshness::Unknown);
    assert_eq!(state.view(NOW - 1).age_ms, None);
    assert!(!state.view(NOW - 1).quota.unwrap().current);
    assert_eq!(state.view(NOW + 10_000).freshness, Freshness::Fresh);
    assert_eq!(state.view(NOW + 10_000).last_service, None);
    assert!(state.view(NOW + 10_000).quota.unwrap().current);
    assert_eq!(state.view(NOW + 10_001).freshness, Freshness::Stale);
    assert!(!state.view(NOW + 10_001).quota.unwrap().current);

    state.update(None);
    let view = state.view(NOW);
    assert_eq!(view.service, ServiceState::Unavailable);
    assert_eq!(view.last_service, Some(ServiceState::Running));
    assert_eq!(view.observed_at_ms, Some(NOW));
    assert!(view.last_known);
    assert!(!view.quota.unwrap().current);
}

#[test]
fn status_previews_use_the_fixture_clock() {
    for (preview, service, freshness) in [
        (Preview::Running, ServiceState::Running, Freshness::Fresh),
        (Preview::Stale, ServiceState::Running, Freshness::Stale),
        (
            Preview::Offline,
            ServiceState::Unavailable,
            Freshness::Unknown,
        ),
    ] {
        let mut state = StatusState::default();
        state.update(preview.snapshot());
        let view = state.view(preview.now_ms());
        assert_eq!(view.service, service);
        assert_eq!(view.freshness, freshness);
        assert_eq!(view.recent_routes.is_empty(), preview == Preview::Offline);
        assert_eq!(view.quota.is_none(), preview == Preview::Offline);
    }
    assert!(Preview::parse("invalid".as_ref()).is_err());
}

#[test]
fn legacy_usage_ages_independently_and_history_can_be_missing() {
    let mut input = snapshot_with("running", NOW);
    input["quota"] = json!({"freshness":"fresh","observed_at_ms":NOW-120_000});
    let view = serde_json::to_value(project(input.clone(), NOW)).unwrap();
    assert_eq!(view["history_available"], false);
    assert_eq!(view["quota"]["current"], true);
    input["recent_routes"] = json!([]);
    let view = serde_json::to_value(project(input.clone(), NOW + 1)).unwrap();
    assert_eq!(view["history_available"], true);
    assert_eq!(view["quota"]["current"], false);
    input["quota"]["observed_at_ms"] = json!(NOW + 10);
    assert!(!project(input, NOW).quota.unwrap().current);
}

#[test]
fn parser_enforces_the_frame_cap() {
    let mut value = serde_json::to_vec(&snapshot_with("running", NOW)).unwrap();
    value.resize(256 * 1024, b' ');
    assert!(parse_status(&value).is_ok());
    value.push(b'\n');
    assert!(parse_status(&value).is_err());
}

#[test]
fn simulated_recovery_retains_failure_and_covers_terminal_state() {
    let mut state = StatusState::default();
    for (name, service, failure) in [
        ("starting", ServiceState::Starting, None),
        ("running", ServiceState::Running, Some("unexpected_exit")),
        (
            "recovering",
            ServiceState::Recovering,
            Some("unexpected_exit"),
        ),
        ("running", ServiceState::Running, Some("unexpected_exit")),
        (
            "recovering",
            ServiceState::Recovering,
            Some("unexpected_exit"),
        ),
        ("failed", ServiceState::Failed, Some("restart_limit")),
    ] {
        let preview = Preview::parse(name.as_ref()).unwrap();
        state.update(preview.snapshot());
        let view = state.view(preview.now_ms());
        assert_eq!(view.service, service);
        assert_eq!(view.freshness, Freshness::Fresh);
        let value = serde_json::to_value(view).unwrap();
        assert_eq!(value["last_failure"]["code"].as_str(), failure);
    }
}

#[test]
fn last_known_usage_drops_current_block_and_waiting_flags() {
    let mut state = StatusState::default();
    state.update(Preview::Running.snapshot());
    let current = state.view(NOW);
    let quota = current.quota.unwrap();
    assert!(quota.current);
    assert_eq!(quota.targets[1].waiting_for_usage, Some(true));
    assert_eq!(quota.targets[0].blocked, Some(false));
    state.update(None);
    let failed = state.view(NOW);
    assert_eq!(failed.service, ServiceState::Unavailable);
    assert!(failed.last_known && failed.history_available);
    let previous = failed.quota.unwrap();
    assert!(!previous.current);
    assert_eq!(previous.targets[1].waiting_for_usage, None);
    assert_eq!(previous.targets[0].blocked, None);
}

#[test]
fn mixed_quota_expires_at_the_first_fresh_sample_or_reset() {
    let mut input = snapshot_with("running", NOW);
    input["quota"] = json!({
        "freshness": "unavailable", "observed_at_ms": null,
        "targets": [
            {"alias":"smart", "provider":"meridian", "list":"main", "position":1,
             "freshness":"stale", "observed_at_ms":NOW-200_000, "waiting_for_usage":true,
             "windows":[
                 {"kind":"weekly","freshness":"stale","observed_at_ms":NOW-200_000,"resets_at_ms":NOW-1},
                 {"kind":"five_hour","freshness":"fresh","observed_at_ms":NOW,"resets_at_ms":NOW+50}
             ]},
            {"alias":"smart", "provider":"chatgpt", "list":"main", "position":2,
             "freshness":"fresh", "observed_at_ms":NOW-119_900, "blocked":true}
        ]
    });
    let quota = project(input.clone(), NOW + 49).quota.unwrap();
    assert!(quota.current);
    assert_eq!(quota.expires_at_ms, Some(NOW + 50));
    assert_eq!(quota.targets[0].waiting_for_usage, Some(true));
    let quota = project(input.clone(), NOW + 50).quota.unwrap();
    assert!(!quota.current);
    assert_eq!(quota.targets[0].waiting_for_usage, None);
    assert_eq!(quota.targets[1].blocked, None);

    input["quota"]["targets"][0]["windows"][1]["resets_at_ms"] = Value::Null;
    let quota = project(input.clone(), NOW + 100).quota.unwrap();
    assert!(quota.current);
    assert_eq!(quota.expires_at_ms, Some(NOW + 101));
    assert!(!project(input.clone(), NOW + 101).quota.unwrap().current);
    input["quota"]["expires_at_ms"] = json!(NOW + 20);
    assert!(!project(input, NOW + 20).quota.unwrap().current);
}

#[test]
fn fresh_details_need_a_valid_observation_even_without_a_summary_time() {
    for timestamp in [Value::Null, json!(NOW + 1), json!(NOW - 120_001)] {
        for window in [false, true] {
            let mut input = snapshot_with("running", NOW);
            input["quota"] = json!({
                "freshness":"unavailable", "expires_at_ms":NOW+5000,
                "targets":[{"alias":"smart","provider":"meridian","list":"main","position":1,
                    "freshness":"fresh","observed_at_ms":NOW,"blocked":true,
                    "windows":[{"kind":"weekly","freshness":"fresh","observed_at_ms":NOW}]}]
            });
            let target = &mut input["quota"]["targets"][0];
            let reading = if window {
                &mut target["windows"][0]
            } else {
                target
            };
            reading["observed_at_ms"] = timestamp.clone();
            let quota = project(input, NOW).quota.unwrap();
            assert!(!quota.current);
            assert_eq!(quota.targets[0].blocked, None);
        }
    }
}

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
        {"alias":"first","provider":"p","model":"m","reason":"fallback", "extra": 3},
        {"alias":"broken","provider":"p","model":"m"},
        {"alias":"last","provider":"p","model":"m","reason":"primary"}
    ]);
    input["quota"] = json!({"freshness": "future-enum", "observed_at_ms": NOW});
    let view = project(input.clone(), NOW);
    assert_eq!(view.service, ServiceState::Running);
    assert_eq!(
        view.recent_routes
            .iter()
            .map(|route| route.alias.as_str())
            .collect::<Vec<_>>(),
        ["first", "last"]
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
    for (field, invalid) in [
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
    assert!(state.view(NOW + 10_000).quota.unwrap().current);
    assert_eq!(state.view(NOW + 10_001).freshness, Freshness::Stale);
    assert!(!state.view(NOW + 10_001).quota.unwrap().current);

    state.update(None);
    let view = state.view(NOW);
    assert_eq!(view.service, ServiceState::Unavailable);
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

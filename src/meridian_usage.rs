//! Usage of every Claude and ChatGPT profile, from one Meridian read.
use crate::quota::{Freshness, Observation, QuotaBucket, Scope, Units, Window};
use axum::http::HeaderValue;
use serde_json::Value;
use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The bucket of a ChatGPT seat whose plan is used up although no window says so.
const CREDITS: &str = "credits";

/// When Meridian lets a seat with a used-up plan go on with purchased credits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreditsPolicy {
    Never,
    /// Only once no other seat has plan usage left.
    Reserve,
    /// At once: the seat keeps its place before seats with plan usage left.
    Immediately,
}

#[derive(Clone, Debug)]
pub struct ProfileUsage {
    /// May hold an e-mail address, so it goes only into the profile header.
    pub id: String,
    pub chatgpt: bool,
    /// Meridian says that the plan of the seat is used up.
    pub plan_spent: bool,
    pub credits: CreditsPolicy,
    pub observation: Observation,
}

impl ProfileUsage {
    /// Whether Meridian can send this model to the profile.
    pub fn serves(&self, model: &str) -> bool {
        self.chatgpt == crate::settings::is_gpt(model)
    }

    /// The usage that limits this model now. `None` if the profile does not serve it.
    pub fn snapshot(&self, model: &str, now: SystemTime) -> Option<Observation> {
        // Another family's window says nothing about this model, not even by its age.
        let limits = |bucket: &QuotaBucket| crate::route_policy::applicable(&bucket.scope, model);
        self.serves(model).then(|| self.windows(now, limits))
    }

    /// The usage in these windows now, and whether the plan is used up without them.
    pub fn windows(&self, now: SystemTime, keep: impl Fn(&QuotaBucket) -> bool) -> Observation {
        let mut seen = self.observation.clone();
        seen.buckets.retain(keep);
        seen.age(now);
        if seen.buckets.is_empty()
            || (seen.buckets.iter()).any(|b| b.freshness == Freshness::Unavailable)
        {
            seen.freshness = Freshness::Unavailable;
        }
        if self.plan_spent && !spent(&seen) {
            seen.buckets.push(credits(now));
        }
        seen
    }

    /// Whether a request may cost credits now, because the plan has nothing left.
    pub fn spends(&self, now: SystemTime) -> bool {
        self.credits != CreditsPolicy::Never && self.used_up(now)
    }

    /// Whether the plan has nothing left, as far as is known.
    pub fn used_up(&self, now: SystemTime) -> bool {
        let mut seen = self.observation.clone();
        seen.age(now);
        self.plan_spent || spent(&seen)
    }
}

/// Whether a window of the whole account is used up.
fn spent(seen: &Observation) -> bool {
    seen.buckets.iter().any(|bucket| {
        bucket.scope == Scope::Account
            && bucket.freshness == Freshness::Fresh
            && bucket.remaining_percent == Some(0.0)
    })
}

/// A used-up plan, whatever its windows say.
pub fn credits(now: SystemTime) -> QuotaBucket {
    QuotaBucket {
        id: CREDITS.into(),
        scope: Scope::Account,
        window: Window::Unknown,
        duration: None,
        units: Units::Percent,
        remaining_percent: Some(0.0),
        observed_at: now,
        reset_at: None,
        freshness: Freshness::Fresh,
    }
}

/// Read `GET /v1/usage/quota/all`. An entry without a usable reading stays listed,
/// because the number of profiles decides which one serves a request.
pub fn parse(value: &Value, now: SystemTime) -> Result<Vec<ProfileUsage>, &'static str> {
    let entries = value
        .get("profiles")
        .and_then(Value::as_array)
        .ok_or("Missing profiles")?;
    let mut seen = HashSet::new();
    entries
        .iter()
        .map(|entry| {
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && seen.insert(*id))
                // An ID that no header can carry could not be pinned.
                .filter(|id| HeaderValue::from_str(id).is_ok())
                .ok_or("Invalid profile")?;
            let chatgpt = entry.get("type").and_then(Value::as_str) == Some("chatgpt");
            let says = |name| {
                !matches!(
                    entry.get(name),
                    None | Some(Value::Null | Value::Bool(false))
                )
            };
            Ok(ProfileUsage {
                id: id.to_owned(),
                chatgpt,
                plan_spent: chatgpt && (says("planSpent") || says("servingOnCredits")),
                credits: match entry.get("creditsPolicy").and_then(Value::as_str) {
                    _ if !chatgpt => CreditsPolicy::Never,
                    Some("never") => CreditsPolicy::Never,
                    Some("reserve") => CreditsPolicy::Reserve,
                    // A Meridian that does not say may do the same as `immediately`.
                    _ => CreditsPolicy::Immediately,
                },
                observation: observation(entry, now),
            })
        })
        .collect()
}

fn observation(entry: &Value, now: SystemTime) -> Observation {
    read(entry, now).unwrap_or(Observation {
        buckets: vec![],
        freshness: Freshness::Unavailable,
        observed_at: now,
    })
}

fn read(entry: &Value, now: SystemTime) -> Option<Observation> {
    let absent = |name: &str| entry.get(name).is_none_or(Value::is_null);
    if !absent("error") || !(absent("stale") || entry["stale"] == false) {
        return None;
    }
    let observed_at = time(entry.get("fetchedAt")?).filter(|at| *at <= now)?;
    let mut freshness = Freshness::Fresh;
    let mut buckets = vec![];
    for window in entry.get("windows")?.as_array()? {
        let Some(id) = window.get("type").and_then(Value::as_str) else {
            freshness = Freshness::Unavailable;
            continue;
        };
        if let Some((kind, scope, length)) = kind(id) {
            buckets.push(bucket(id, kind, scope, length, window, observed_at));
        }
    }
    (!buckets.is_empty()).then_some(Observation {
        buckets,
        freshness,
        observed_at,
    })
}

/// What a window type limits. `None` for a type that limits no model rproxy sends.
fn kind(id: &str) -> Option<(Window, Scope, Duration)> {
    let week = Duration::from_secs(7 * 86400);
    match id {
        "five_hour" => Some((
            Window::FiveHour,
            Scope::Account,
            Duration::from_secs(5 * 3600),
        )),
        "seven_day" => Some((Window::Weekly, Scope::Account, week)),
        // These limit products, not models.
        "seven_day_oauth_apps" | "seven_day_cowork" | "seven_day_omelette" => None,
        _ => {
            let family = id.strip_prefix("seven_day_").filter(|f| !f.is_empty())?;
            Some((Window::Weekly, Scope::Family(family.to_owned()), week))
        }
    }
}

/// Meridian passes on what Claude reports, which can be somewhat over the limit. More
/// than this is no share.
const MOST_USED: f64 = 2.0;

fn bucket(
    id: &str,
    window: Window,
    scope: Scope,
    length: Duration,
    value: &Value,
    observed_at: SystemTime,
) -> QuotaBucket {
    // A window without a reset has not started, and counts as reported.
    let reset = match value.get("resetsAt") {
        None | Some(Value::Null) => Some(None),
        Some(at) => time(at).map(Some),
    };
    let used = value
        .get("utilization")
        .and_then(Value::as_f64)
        .filter(|used| (0.0..=MOST_USED).contains(used) && reset.is_some());
    QuotaBucket {
        id: id.to_owned(),
        scope,
        window,
        duration: Some(length),
        units: Units::Percent,
        remaining_percent: used.map(|used| (1.0 - used).max(0.0) * 100.0),
        observed_at,
        reset_at: reset.flatten(),
        freshness: if used.is_some() {
            Freshness::Fresh
        } else {
            Freshness::Unavailable
        },
    }
}

fn time(value: &Value) -> Option<SystemTime> {
    UNIX_EPOCH.checked_add(Duration::from_millis(value.as_u64()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_798_113_600_000;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(NOW)
    }
    fn entry(windows: Value) -> Value {
        json!({"id": "work", "isActive": true, "type": "claude-max", "windows": windows,
            "fetchedAt": NOW - 1000, "stale": false, "error": null, "failure": null})
    }
    fn read(entry: Value) -> ProfileUsage {
        let body = json!({"profiles": [entry], "asOf": NOW});
        parse(&body, now()).unwrap().remove(0)
    }
    /// The class of a target on this profile, by the policy that routes use.
    fn healthy(profile: &ProfileUsage, model: &str) -> bool {
        profile.snapshot(model, now()).is_some_and(|snapshot| {
            snapshot.freshness == Freshness::Fresh
                && !snapshot.buckets.is_empty()
                && snapshot
                    .buckets
                    .iter()
                    .all(|b| b.remaining_percent.is_some_and(|p| p > 0.0))
        })
    }

    #[test]
    fn meridian_windows() {
        let later = NOW + 3_600_000;
        let profile = read(entry(json!([
            {"type": "five_hour", "utilization": 0.25, "resetsAt": later},
            {"type": "seven_day", "utilization": 0, "resetsAt": null},
            {"type": "seven_day_opus", "utilization": 1, "resetsAt": later},
            {"type": "seven_day_oauth_apps", "utilization": 1, "resetsAt": later},
            {"type": "seven_day_cowork", "utilization": 1, "resetsAt": later},
            {"type": "thirty_day", "utilization": 1, "resetsAt": later},
        ])));
        let seen = &profile.observation;
        assert_eq!(seen.freshness, Freshness::Fresh);
        let rows: Vec<_> = seen
            .buckets
            .iter()
            .map(|b| {
                (
                    b.id.as_str(),
                    b.window,
                    b.scope.clone(),
                    b.remaining_percent,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("five_hour", Window::FiveHour, Scope::Account, Some(75.0)),
                ("seven_day", Window::Weekly, Scope::Account, Some(100.0)),
                (
                    "seven_day_opus",
                    Window::Weekly,
                    Scope::Family("opus".into()),
                    Some(0.0)
                ),
            ]
        );
        assert_eq!(
            seen.buckets[0].reset_at,
            Some(UNIX_EPOCH + Duration::from_millis(later))
        );
        // A window without a reset has not started, which is a reading.
        assert_eq!(
            (seen.buckets[1].reset_at, seen.buckets[1].freshness),
            (None, Freshness::Fresh)
        );
        // `auto` has the account's windows, and no family's.
        assert!(healthy(&profile, "claude-sonnet-5-6") && healthy(&profile, "auto"));
        assert!(!healthy(&profile, "claude-opus-5-6"));

        let windows = json!([{"type": "five_hour", "utilization": 0.25, "resetsAt": later}]);
        for (field, value) in [
            ("stale", json!(true)),
            ("error", json!("not_oauth")),
            ("windows", json!([])),
            (
                "windows",
                json!([{"type": "thirty_day", "utilization": 0, "resetsAt": null}]),
            ),
            ("fetchedAt", Value::Null),
        ] {
            let mut entry = entry(windows.clone());
            entry[field] = value;
            let seen = read(entry).observation;
            assert_eq!(seen.freshness, Freshness::Unavailable, "{field}");
            assert!(seen.buckets.is_empty(), "{field}");
        }
    }

    #[test]
    fn use_beyond_the_limit_leaves_nothing() {
        for used in [1.0, 1.004, 1.5, 2.0] {
            let profile = read(entry(json!([
                {"type": "five_hour", "utilization": used, "resetsAt": null},
            ])));
            let seen = &profile.observation.buckets[0];
            assert_eq!(
                (seen.remaining_percent, seen.freshness),
                (Some(0.0), Freshness::Fresh),
                "{used}"
            );
        }
    }

    #[test]
    fn a_passed_reset_spoils_only_the_models_it_limits() {
        let profile = read(entry(json!([
            {"type": "five_hour", "utilization": 0.25, "resetsAt": NOW + 3_600_000},
            {"type": "seven_day_opus", "utilization": 0.25, "resetsAt": NOW - 1},
        ])));
        assert!(healthy(&profile, "claude-sonnet-5-6"));
        assert!(!healthy(&profile, "claude-opus-5-6"));
        let old = now() + Duration::from_secs(120);
        assert_eq!(
            profile.snapshot("auto", old).unwrap().freshness,
            Freshness::Stale
        );
    }

    #[test]
    fn meridian_types() {
        let types = [
            json!("chatgpt"),
            json!("claude-max"),
            json!("api"),
            Value::Null,
        ];
        for (kind, gpt) in types.into_iter().zip([true, false, false, false]) {
            let mut entry =
                entry(json!([{"type": "five_hour", "utilization": 0.5, "resetsAt": null}]));
            entry["type"] = kind;
            entry["servingOnCredits"] = true.into();
            let profile = read(entry);
            assert_eq!(profile.chatgpt, gpt);
            assert_eq!(profile.plan_spent, gpt);
            assert_eq!(profile.credits == CreditsPolicy::Never, !gpt);
            assert_eq!(profile.serves("gpt-6"), gpt);
            assert_eq!(profile.serves("claude-opus-5-6"), !gpt);
            assert_eq!(profile.serves("auto"), !gpt);
        }
        let mut absent = entry(json!([]));
        absent.as_object_mut().unwrap().remove("type");
        assert!(!read(absent).chatgpt);
    }

    #[test]
    fn malformed_usage_is_unknown() {
        for body in [
            json!([]),
            json!({}),
            json!("profiles"),
            json!({"profiles": {}}),
            json!({"profiles": [[]]}),
            json!({"profiles": [{"id": 5}]}),
            json!({"profiles": [{"id": ""}]}),
            json!({"profiles": [entry(json!([])), entry(json!([]))]}),
        ] {
            assert!(parse(&body, now()).is_err(), "{body}");
        }
        for used in [
            json!("25%"),
            json!("NaN"),
            json!(2.1),
            json!(-0.1),
            Value::Null,
            json!([]),
        ] {
            let profile = read(entry(json!([
                {"type": "five_hour", "utilization": used, "resetsAt": null},
                {"type": "seven_day", "utilization": 0.1, "resetsAt": null},
            ])));
            assert!(!healthy(&profile, "claude-opus-5-6"), "{used}");
        }
        for reset in [json!("soon"), json!(-1), json!(1.5)] {
            let profile = read(entry(json!([
                {"type": "five_hour", "utilization": 0.1, "resetsAt": reset},
            ])));
            assert!(!healthy(&profile, "claude-opus-5-6"), "{reset}");
        }
        for windows in [
            json!({}),
            json!("none"),
            json!([5]),
            json!([{"utilization": 0}]),
        ] {
            assert!(!healthy(&read(entry(windows)), "claude-opus-5-6"));
        }
    }
}

//! Usage of every Claude and ChatGPT profile, from one Meridian read.
use crate::quota::{Freshness, Observation, QuotaBucket, Scope, Units, Window};
use axum::http::HeaderValue;
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The bucket of a ChatGPT seat whose plan is used up although no window says so.
pub(crate) const CREDITS: &str = "credits";

#[derive(Default)]
pub(crate) struct ProfilePlans([HashMap<String, Option<&'static str>>; 2]);

impl ProfilePlans {
    pub fn get(&self, id: &str, chatgpt: bool) -> Option<&'static str> {
        self.0[usize::from(chatgpt)].get(id).copied().flatten()
    }
}

/// Plan metadata is optional and cannot establish the identity of a quota reading.
pub(crate) fn profile_plans(value: &Value) -> Option<ProfilePlans> {
    let mut plans = ProfilePlans::default();
    for entry in value.get("profiles")?.as_array()? {
        let Some(id) = entry["id"].as_str().filter(|id| sendable_id(id)) else {
            continue;
        };
        let kind = entry["type"].as_str();
        let chatgpt = match kind {
            Some("chatgpt") => true,
            Some("claude-max" | "api") => false,
            _ => continue,
        };
        let plan = if kind == Some("api") {
            Some("API")
        } else if entry["loggedIn"] == false {
            None
        } else {
            ["planName", "subscriptionType"]
                .into_iter()
                .filter_map(|field| entry[field].as_str())
                .find_map(|name| plan_name(name, chatgpt))
        };
        plans.0[usize::from(chatgpt)]
            .entry(id.to_owned())
            .and_modify(|previous| *previous = None)
            .or_insert(plan);
    }
    Some(plans)
}

fn plan_name(name: &str, chatgpt: bool) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    Some(match (chatgpt, name.as_str()) {
        (false, "max") => "Max",
        (false, "max 5x") => "Max 5x",
        (false, "max 20x") => "Max 20x",
        (_, "pro") => "Pro",
        (_, "team") => "Team",
        (_, "enterprise") => "Enterprise",
        (true, "free") => "Free",
        (true, "go") => "Go",
        (true, "plus") => "Plus",
        (true, "pro lite" | "prolite") => "Pro Lite",
        (true, "pro (legacy)") => "Pro (legacy)",
        (true, "business") => "Business",
        _ => return None,
    })
}

fn sendable_id(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && HeaderValue::from_str(id).is_ok()
}

/// When Meridian lets a seat with a used-up plan go on with purchased credits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CreditsPolicy {
    Never,
    /// Only once no other seat has plan usage left.
    Reserve,
    /// At once: the seat keeps its place before seats with plan usage left.
    Immediately,
}

/// No header can carry the ID, so no request can name the profile.
pub const ODD_ID: &str =
    "Meridian has a profile whose ID rproxy cannot send. Give it a simple name.";
const TWICE: &str = "Meridian lists this profile more than once.";

#[derive(Clone, Debug)]
pub struct ProfileUsage {
    /// May hold an e-mail address, so it goes only into the profile header.
    pub id: String,
    /// Why the profile has no usable reading although Meridian lists it.
    pub problem: Option<&'static str>,
    pub chatgpt: bool,
    /// Meridian says that the plan of the seat is used up.
    pub plan_spent: bool,
    pub credits: CreditsPolicy,
    /// An older report cannot clear a more recent depletion.
    depleted_at: Option<SystemTime>,
    pub observation: Observation,
    /// What is known to be used up on a ChatGPT seat, and until when. Unlike the
    /// observation this does not age: used-up usage does not come back by itself.
    used_up: HashMap<String, Option<SystemTime>>,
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
        if self.plan_spent && !spent(&seen.buckets) {
            seen.buckets.push(credits(now));
        }
        seen
    }

    /// Whether a request may cost credits now, because the plan has nothing left.
    pub fn spends(&self, now: SystemTime, model: &str) -> bool {
        self.credits != CreditsPolicy::Never && self.used_up(now, Some(model))
    }

    /// Keep every depleted window between reads. At dispatch, only the
    /// requested model's windows and the account-wide limits apply.
    pub fn used_up(&self, now: SystemTime, model: Option<&str>) -> bool {
        self.used_up.iter().any(|(id, reset)| {
            reset.is_none_or(|at| at > now)
                && model.is_none_or(|model| {
                    id == CREDITS
                        || kind(id).is_some_and(|(_, scope, _)| {
                            crate::route_policy::applicable(&scope, model)
                        })
                })
        })
    }

    /// The next reset that could change a spending decision, even without a new read.
    pub(crate) fn next_reset(&self, now: SystemTime) -> Option<SystemTime> {
        self.used_up
            .values()
            .flatten()
            .copied()
            .filter(|&at| at > now)
            .min()
    }

    /// Whether both are readings of the same profile.
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id && self.chatgpt == other.chatgpt
    }

    /// Whether every window has a current reading.
    fn complete(&self, now: SystemTime) -> bool {
        let seen = self.windows(now, |_| true);
        seen.freshness == Freshness::Fresh
            && (seen.buckets.iter()).all(|b| b.freshness == Freshness::Fresh)
    }

    /// Take over what an older reading knew to be used up, unless this one shows that
    /// there is usage again. One that failed, is stale or is malformed shows nothing.
    pub fn remember(&mut self, old: &Self, now: SystemTime) {
        let newer = old
            .depleted_at
            .is_none_or(|at| self.observation.observed_at > at);
        let complete = newer && self.complete(now);
        if !newer && old.credits != CreditsPolicy::Never {
            self.credits = self.credits.max(old.credits);
        }
        for (id, reset) in &old.used_up {
            let reported = self.observation.buckets.iter().any(|b| b.id == *id);
            if !(complete && (reported || id == CREDITS)) {
                self.depleted_at = self.depleted_at.max(old.depleted_at);
                self.retain_reset(id.clone(), *reset);
            }
        }
    }

    /// Count a second entry with the same ID. Nothing tells which of them is right, so
    /// the usage is unknown and only the worst of both holds.
    fn absorb(&mut self, other: Self, now: SystemTime) {
        self.problem = self.problem.or(Some(TWICE));
        self.plan_spent |= other.plan_spent;
        self.depleted_at = self.depleted_at.max(other.depleted_at);
        self.credits = self.credits.max(other.credits);
        self.observation = unread(now);
        for (id, reset) in other.used_up {
            self.retain_reset(id, reset);
        }
    }

    fn retain_reset(&mut self, id: String, reset: Option<SystemTime>) {
        let until = self.used_up.entry(id).or_insert(reset);
        *until = until.zip(reset).map(|(a, b)| a.max(b));
    }
}

/// Whether a current window of the whole account is used up.
pub fn spent(buckets: &[QuotaBucket]) -> bool {
    buckets.iter().any(|bucket| {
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

/// Read `GET /v1/usage/quota/all`. An entry without a usable reading or ID stays
/// listed, because the number of profiles decides which one serves a request.
pub fn parse(value: &Value, now: SystemTime) -> Result<Vec<ProfileUsage>, &'static str> {
    let entries = value
        .get("profiles")
        .and_then(Value::as_array)
        .ok_or("Missing profiles")?;
    let mut profiles: Vec<ProfileUsage> = vec![];
    for entry in entries {
        if !entry.is_object() {
            return Err("Invalid profile");
        }
        let profile = profile(entry, now);
        let twin = profiles.iter_mut().find(|p| p.same(&profile));
        match twin.filter(|_| profile.problem.is_none()) {
            Some(twin) => twin.absorb(profile, now),
            None => profiles.push(profile),
        }
    }
    Ok(profiles)
}

fn profile(entry: &Value, now: SystemTime) -> ProfileUsage {
    let text = |name| entry.get(name).and_then(Value::as_str);
    let says = |name| {
        !matches!(
            entry.get(name),
            None | Some(Value::Null | Value::Bool(false))
        )
    };
    let id = text("id").unwrap_or_default();
    let sendable = sendable_id(id);
    let chatgpt = text("type") == Some("chatgpt");
    let on_credits = says("servingOnCredits");
    let plan_spent = chatgpt && (says("planSpent") || on_credits);
    let policy = text("creditsPolicy");
    let mut used_up = HashMap::new();
    if chatgpt {
        if plan_spent {
            used_up.insert(CREDITS.to_owned(), None);
        }
        // Also from a stale entry: a used-up window stays so until it resets.
        for bucket in buckets(entry, now).0 {
            if bucket.remaining_percent == Some(0.0) {
                used_up.insert(bucket.id, bucket.reset_at);
            }
        }
    }
    let fetched = entry
        .get("fetchedAt")
        .and_then(time)
        .filter(|at| *at <= now);
    let no_credits = policy == Some("never")
        && !on_credits
        && sendable
        && !says("stale")
        && !says("failure")
        && !says("error")
        && fetched.is_some_and(|at| {
            now.duration_since(at).unwrap_or_default() <= Duration::from_secs(120)
        });
    ProfileUsage {
        id: id.to_owned(),
        problem: (!sendable).then_some(ODD_ID),
        chatgpt,
        plan_spent,
        credits: match policy {
            _ if !chatgpt => CreditsPolicy::Never,
            Some("never") if no_credits => CreditsPolicy::Never,
            Some("reserve") => CreditsPolicy::Reserve,
            // A Meridian that does not say may do the same as `immediately`.
            _ => CreditsPolicy::Immediately,
        },
        depleted_at: (!used_up.is_empty()).then_some(fetched.unwrap_or(now)),
        observation: read(entry, now).unwrap_or_else(|| unread(fetched.unwrap_or(now))),
        used_up,
    }
}

fn unread(now: SystemTime) -> Observation {
    Observation {
        buckets: vec![],
        freshness: Freshness::Unavailable,
        observed_at: now,
    }
}

fn read(entry: &Value, now: SystemTime) -> Option<Observation> {
    let absent = |name: &str| entry.get(name).is_none_or(Value::is_null);
    if !absent("error") || !absent("failure") || !(absent("stale") || entry["stale"] == false) {
        return None;
    }
    let observed_at = time(entry.get("fetchedAt")?).filter(|at| *at <= now)?;
    let (buckets, mut freshness) = buckets(entry, observed_at);
    // A positive balance on just one meter cannot rule out a depleted plan.
    if entry["type"] == "chatgpt"
        && !["five_hour", "seven_day"]
            .iter()
            .all(|id| buckets.iter().any(|b| b.id == *id))
    {
        freshness = Freshness::Unavailable;
    }
    (!buckets.is_empty()).then_some(Observation {
        buckets,
        freshness,
        observed_at,
    })
}

/// The windows of an entry, whether or not it is current.
fn buckets(entry: &Value, observed_at: SystemTime) -> (Vec<QuotaBucket>, Freshness) {
    let mut freshness = Freshness::Fresh;
    let mut buckets = vec![];
    for window in (entry.get("windows").and_then(Value::as_array)).unwrap_or(&vec![]) {
        let Some(id) = window.get("type").and_then(Value::as_str) else {
            freshness = Freshness::Unavailable;
            continue;
        };
        if let Some((kind, scope, length)) = kind(id) {
            buckets.push(bucket(id, kind, scope, length, window, observed_at));
        }
    }
    (buckets, freshness)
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
    fn plan_labels_require_matching_family_and_an_explicit_plan() {
        let plans = profile_plans(&json!({"profiles": [
            {"id": "shared", "type": "claude-max", "planName": "Max 20x", "subscriptionType": "max"},
            {"id": "shared", "type": "chatgpt", "subscriptionType": "plus"},
            {"id": "api", "type": "api", "planName": "Private plan"},
            {"id": "transport", "type": "claude-max"},
            {"id": "wrong-family", "type": "claude-max", "planName": "Plus"},
            {"id": "private", "type": "chatgpt", "planName": "Private plan"},
            {"id": "duplicate", "type": "chatgpt", "planName": "Pro"},
            {"id": "duplicate", "type": "chatgpt", "planName": "Plus"},
            {"id": "expired", "type": "claude-max", "planName": "Pro", "loggedIn": false}
        ]}))
        .unwrap();

        assert_eq!(plans.get("shared", false), Some("Max 20x"));
        assert_eq!(plans.get("shared", true), Some("Plus"));
        assert_eq!(plans.get("api", false), Some("API"));
        assert_eq!(plans.get("api", true), None);
        assert_eq!(plans.get("transport", false), None);
        assert_eq!(plans.get("wrong-family", false), None);
        assert_eq!(plans.get("private", true), None);
        assert_eq!(plans.get("duplicate", true), None);
        assert_eq!(plans.get("expired", false), None);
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
            json!({"profiles": ["work"]}),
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

    /// A ChatGPT seat with this share used, until `reset`.
    fn seat(used: f64, reset: Value, fields: Value) -> Value {
        let mut entry = entry(
            json!([{"type": "five_hour", "utilization": used, "resetsAt": reset},
                {"type": "seven_day", "utilization": 0.1, "resetsAt": null}]),
        );
        entry["type"] = "chatgpt".into();
        let fields = fields.as_object().unwrap().clone();
        entry.as_object_mut().unwrap().extend(fields);
        entry
    }

    #[test]
    fn odd_ids_count_and_spoil_no_other_profile() {
        let windows = || json!([{"type": "five_hour", "utilization": 0.1, "resetsAt": null}]);
        let with = |id: Value| {
            let mut entry = entry(windows());
            entry["id"] = id;
            entry
        };
        let odd = [
            json!("a\u{7f}"),
            json!("a\nb"),
            json!(""),
            json!(5),
            Value::Null,
        ];
        let mut entries: Vec<_> = odd.into_iter().map(with).collect();
        entries.push(with(json!("home")));
        let profiles = parse(&json!({"profiles": entries}), now()).unwrap();
        assert_eq!(profiles.len(), 6);
        assert!(profiles[..5].iter().all(|p| p.problem == Some(ODD_ID)));
        assert!(profiles[5].problem.is_none() && healthy(&profiles[5], "claude-opus-5-6"));
    }

    #[test]
    fn a_duplicated_id_has_unknown_usage() {
        let spent = seat(1.0, Value::Null, json!({"creditsPolicy": "reserve"}));
        let fresh = seat(0.1, Value::Null, json!({"creditsPolicy": "never"}));
        for twins in [[&spent, &fresh], [&fresh, &spent]] {
            let mut other = entry(json!([
                {"type": "five_hour", "utilization": 0.1, "resetsAt": null},
            ]));
            other["id"] = "home".into();
            let body = json!({"profiles": [twins[0], other, twins[1]]});
            let profiles = parse(&body, now()).unwrap();
            assert_eq!(profiles.len(), 2);
            let seen = profiles[0].snapshot("gpt-6", now()).unwrap();
            assert_eq!(seen.freshness, Freshness::Unavailable);
            // One of them may cost money.
            assert!(profiles[0].problem.is_some() && profiles[0].spends(now(), "gpt-6"));
            assert!(healthy(&profiles[1], "claude-opus-5-6"));
        }
    }

    #[test]
    fn only_a_complete_reading_clears_used_up_usage() {
        let at = |millis: u64| UNIX_EPOCH + Duration::from_millis(NOW + millis);
        let reset = json!(NOW + 3_600_000);
        let reserve = |used, reset: &Value| {
            read(seat(
                used,
                reset.clone(),
                json!({"creditsPolicy": "reserve"}),
            ))
        };
        let after = |old: &ProfileUsage, new: Value| {
            let mut new = read(new);
            new.remember(old, now());
            new
        };
        let by_window = reserve(1.0, &reset);
        let without_reset = reserve(1.0, &Value::Null);
        let by_plan = read(seat(0.1, reset.clone(), json!({"planSpent": true})));
        let on_credits = read(seat(0.1, reset.clone(), json!({"servingOnCredits": true})));
        for old in [&by_window, &without_reset, &by_plan, &on_credits] {
            // The age of the reading does not matter, only the reset if there is one.
            assert!(old.spends(at(3_599_999), "gpt-6"));
            assert_eq!(
                old.spends(at(3_600_000), "gpt-6"),
                !std::ptr::eq(old, &by_window)
            );
            for unread in [
                json!({"stale": true}),
                json!({"error": "fixture"}),
                json!({"fetchedAt": null}),
                json!({"fetchedAt": NOW - 121_000}),
                json!({"windows": null}),
                json!({"windows": [{"type": "five_hour", "utilization": "?", "resetsAt": null}]}),
                json!({"windows": [{"type": "five_hour", "utilization": 0.1, "resetsAt": null}, {}]}),
            ] {
                let seen = after(old, seat(0.1, reset.clone(), unread.clone()));
                assert!(seen.spends(now(), "gpt-6"), "{unread}");
                // What the user sees stays unknown.
                let shown = seen.snapshot("gpt-6", now()).unwrap();
                assert_ne!(shown.freshness, Freshness::Fresh, "{unread}");
                assert!(!spent(&shown.buckets), "{unread}");
                // It holds over several such reads.
                assert!(after(&seen, seat(0.1, reset.clone(), unread)).spends(now(), "gpt-6"));
            }
            for fetched in [NOW - 2000, NOW - 1000] {
                let older = seat(0.1, reset.clone(), json!({"fetchedAt":fetched}));
                assert!(after(old, older).used_up(now(), None));
            }
            assert!(
                !after(old, seat(0.1, reset.clone(), json!({"fetchedAt":NOW})))
                    .used_up(now(), None)
            );
        }
        // Older exhaustion must not shorten the current reset. Otherwise the
        // next refresh would forget the seat before applying a stale balance.
        let earlier = seat(1.0, json!(NOW + 1000), json!({"fetchedAt": NOW - 3000}));
        let retained = after(&by_window, earlier);
        assert!(retained.spends(at(2000), "gpt-6"));
        let healthy = seat(0.1, reset.clone(), json!({"fetchedAt": NOW - 2000}));
        assert!(after(&retained, healthy).spends(at(2000), "gpt-6"));
        // A window that a reading leaves out is not shown to be usable again.
        let week =
            json!({"windows": [{"type": "seven_day", "utilization": 0.1, "resetsAt": null}]});
        assert!(after(&by_window, seat(0.0, Value::Null, week)).spends(now(), "gpt-6"));
        // Stale news of a used-up window is news.
        assert!(read(seat(1.0, reset.clone(), json!({"stale": true}))).spends(now(), "gpt-6"));
    }

    #[test]
    fn a_failed_reading_cannot_reuse_old_no_credit_permission() {
        let never = read(seat(1.0, Value::Null, json!({"creditsPolicy": "never"})));
        for (fields, spends) in [
            (json!({"error": "fixture"}), true),
            (
                json!({"error": "fixture", "creditsPolicy": "reserve"}),
                true,
            ),
            (json!({"error": "fixture", "servingOnCredits": true}), true),
        ] {
            let mut new = read(seat(0.1, Value::Null, fields.clone()));
            new.remember(&never, now());
            assert!(new.used_up(now(), None));
            assert_eq!(new.spends(now(), "gpt-6"), spends, "{fields}");
        }
    }
}

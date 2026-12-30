use crate::quota::QuotaBucket;
use crate::quota::{Freshness, QuotaAccountKey, QuotaSnapshot, Scope, Units, Window};
use crate::session_routes::{Counts, reservation_key};
use crate::settings::{
    PolicyValues, ReserveBehavior, ReserveRule, ReserveWindow, RouteMode, Strategy, Uncertainty,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) mod resolved;
use resolved::{Effective, Sourced, TargetRules};

/// The adapter must independently verify billing controls and identity before constructing this value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BillingEligibility {
    Included,
    PaidAllowed,
    Excluded,
}
#[derive(Clone, Debug)]
pub struct Candidate {
    pub account: QuotaAccountKey,
    /// Implementation-owned opaque generation label used by the session reservation store.
    pub reservation_account: String,
    pub model: String,
    pub billing: BillingEligibility,
    pub policy: PolicyValues,
    /// Share of the turns in `spread` mode.
    pub weight: u32,
    /// Replaces the mode's reserve for this target.
    pub reserve: Option<f64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Classification {
    Healthy,
    Tight,
    Unknown,
    /// The included allowance is gone, and the target may spend money.
    Paid,
    Exhausted,
    Excluded,
}
#[derive(Clone, Debug)]
pub struct Assessment {
    pub class: Classification,
    pub reason: &'static str,
    pub limiting_buckets: Vec<String>,
    /// When the last of the limits that exhaust the target resets. `None` if any
    /// of them has no known reset.
    pub reset_at: Option<SystemTime>,
    pub(crate) fallback_only: bool,
    pub(crate) reserve_windows: Vec<ReserveReading>,
    pub(crate) uncertainty: Option<Sourced<Uncertainty>>,
    pub(crate) quota_freshness: Option<Freshness>,
}
impl Assessment {
    fn exhaust(&mut self) {
        self.class = Classification::Exhausted;
        self.reason = "exhausted";
    }
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ReserveReading {
    pub window: ReserveWindow,
    pub remaining_percent: f64,
    pub reserved_percent: f64,
    pub expected_percent: f64,
    pub expected_source: resolved::Source,
    pub projected_percent: f64,
    pub floor_percent: Option<f64>,
    pub crossed: bool,
    pub reset_at: Option<u64>,
    pub rule: Sourced<ReserveRule>,
}

fn reserve_window(bucket: &QuotaBucket) -> ReserveWindow {
    match (bucket.window, &bucket.scope) {
        (Window::FiveHour, _) => ReserveWindow::FiveHour,
        (Window::Weekly, Scope::Family(_) | Scope::Models(_)) => ReserveWindow::WeeklyFamily,
        (Window::Weekly, _) => ReserveWindow::Weekly,
        (Window::Monthly, _) => ReserveWindow::Monthly,
        (Window::Budget, _) => ReserveWindow::Budget,
        (Window::Unknown, _) => ReserveWindow::Other,
    }
}

fn effective_floor(rule: &ReserveRule, now: SystemTime, reset: Option<SystemTime>) -> Option<f64> {
    match *rule {
        ReserveRule::Fixed { percent } => Some(percent),
        ReserveRule::PerDayRemaining {
            percent_per_day,
            min_percent,
            max_percent,
        } => {
            let remaining = reset?.duration_since(now).ok()?.as_secs_f64();
            Some(
                (percent_per_day * remaining / 86_400.0)
                    .clamp(min_percent.unwrap_or(0.0), max_percent.unwrap_or(100.0)),
            )
        }
    }
}

fn uncertainty_rank(value: Uncertainty) -> u8 {
    match value {
        Uncertainty::Allow => 0,
        Uncertainty::FallbackOnly => 1,
        Uncertainty::Exclude => 2,
    }
}

fn finish_uncertainty(
    result: &mut Assessment,
    active: Option<(&TargetRules, ReserveBehavior)>,
    unknown: bool,
    stale: bool,
) {
    let Some((rules, behavior)) = active else {
        if result.class == Classification::Healthy && (unknown || stale) {
            result.class = Classification::Unknown;
            result.reason = "unknown_quota";
        }
        return;
    };
    if result.class == Classification::Exhausted {
        return;
    }
    if behavior == ReserveBehavior::Protect
        && result.reserve_windows.iter().any(|reading| reading.crossed)
    {
        result.class = Classification::Excluded;
        result.reason = "reserve_protected";
        return;
    }
    let strongest = [
        unknown.then_some(&rules.unknown),
        stale.then_some(&rules.stale),
    ]
    .into_iter()
    .flatten()
    .max_by_key(|rule| uncertainty_rank(rule.value));
    if let Some(rule) = strongest {
        result.uncertainty = Some(rule.clone());
        match rule.value {
            Uncertainty::Exclude => {
                result.class = Classification::Excluded;
                result.reason = if stale && std::ptr::eq(rule, &rules.stale) {
                    "stale_quota_excluded"
                } else {
                    "unknown_quota_excluded"
                };
            }
            Uncertainty::Allow | Uncertainty::FallbackOnly => {
                result.fallback_only = rule.value == Uncertainty::FallbackOnly;
                if result.class == Classification::Healthy {
                    result.class = Classification::Unknown;
                    result.reason = "unknown_quota";
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RouteDecision {
    pub selected: Option<usize>,
    pub assessments: Vec<Assessment>,
    /// In `spread` mode, the targets that take turns, as (index, weight).
    pub pool: Vec<(usize, u32)>,
}
pub(crate) fn applicable(scope: &Scope, model: &str) -> bool {
    match scope {
        Scope::Account => true,
        Scope::Models(models) => models.iter().any(|m| m == model),
        Scope::Family(family) => {
            crate::provider_setup::in_family(model, family)
                || (crate::settings::is_gpt(model)
                    && model
                        .strip_prefix(family)
                        .is_some_and(|suffix| suffix.starts_with('-')))
        }
        Scope::Api => false,
    }
}
/// The share of a window that one new session is expected to use.
pub(crate) fn allowance(policy: &PolicyValues, window: Window) -> Option<f64> {
    match window {
        Window::FiveHour => Some(policy.five_hour),
        Window::Weekly => Some(policy.weekly),
        Window::Monthly => Some(policy.monthly),
        Window::Budget => Some(policy.budget),
        Window::Unknown => policy.other,
    }
}
pub(crate) fn assess(
    c: &Candidate,
    observation: Option<&QuotaSnapshot>,
    counts: &Counts,
    mode: RouteMode,
    now: SystemTime,
) -> Assessment {
    assess_effective(c, observation, counts, mode, now, None)
}

fn assess_effective(
    c: &Candidate,
    observation: Option<&QuotaSnapshot>,
    counts: &Counts,
    mode: RouteMode,
    now: SystemTime,
    active: Option<(&TargetRules, ReserveBehavior)>,
) -> Assessment {
    let mut result = Assessment {
        class: Classification::Healthy,
        reason: "preferred",
        limiting_buckets: vec![],
        reset_at: None,
        fallback_only: false,
        reserve_windows: vec![],
        uncertainty: None,
        quota_freshness: observation.map(|snapshot| snapshot.freshness),
    };
    if c.billing == BillingEligibility::Excluded {
        result.class = Classification::Excluded;
        result.reason = "billing_ineligible";
        return result;
    }
    let Some(s) = observation else {
        finish_uncertainty(&mut result, active, true, false);
        return result;
    };
    // One entry for each block and used-up window that exhausts the target.
    let mut resets: Vec<Option<SystemTime>> = vec![];
    let mut unknown = s.freshness == Freshness::Unavailable;
    let mut stale = s.freshness == Freshness::Stale;
    let mut seen = false;
    let reservation_account = reservation_key(&c.reservation_account, &c.model);
    for bucket in &s.buckets {
        if !applicable(&bucket.scope, &c.model) || bucket.freshness == Freshness::Inapplicable {
            continue;
        }
        seen = true;
        let expired = bucket.freshness == Freshness::Stale
            || bucket.reset_at.is_some_and(|t| t <= now)
            || now.duration_since(bucket.observed_at).unwrap_or_default()
                > Duration::from_secs(120);
        let percent = bucket.remaining_percent.filter(|p| {
            !expired
                && bucket.freshness == Freshness::Fresh
                && bucket.observed_at <= now
                && bucket.units == Units::Percent
                && p.is_finite()
                && (0.0..=100.0).contains(p)
        });
        // A spent budget stays spent, whatever the connection may pay for.
        let spent = percent == Some(0.0)
            && (c.billing != BillingEligibility::PaidAllowed
                || matches!(bucket.window, Window::Budget));
        if spent {
            resets.push(bucket.reset_at);
        }
        let held = resets.len();
        resets.extend(
            s.blocks
                .iter()
                .filter(|b| b.until > now && b.bucket_id.as_ref().is_none_or(|id| id == &bucket.id))
                .map(|b| Some(b.until)),
        );
        if spent || resets.len() > held {
            result.exhaust();
            result.limiting_buckets.push(bucket.id.clone());
            continue;
        }
        let Some(p) = percent else {
            stale |= expired;
            unknown |= !expired;
            continue;
        };
        if p == 0.0 {
            if result.class != Classification::Exhausted {
                result.class = Classification::Paid;
                result.reason = "included_allowance_used";
            }
            result.limiting_buckets.push(bucket.id.clone());
            if active.is_none() {
                continue;
            }
        }
        let Some(allowance) = allowance(&c.policy, bucket.window) else {
            unknown = true;
            continue;
        };
        let reserved = counts
            .get(&(reservation_account.clone(), bucket.id.clone()))
            .copied()
            .unwrap_or(0.0);
        if !reserved.is_finite() || reserved < 0.0 {
            unknown = true;
            continue;
        }
        let baseline = c.reserve.unwrap_or(if mode == RouteMode::Saving {
            c.policy.saving_reserve
        } else {
            c.policy.intelligent_reserve
        });
        let projected = p - reserved - allowance;
        let crossed = if let Some((rules, behavior)) = active {
            let window = reserve_window(bucket);
            let rule = rules.reserves.get(&window).cloned().unwrap_or_else(|| {
                Sourced::new(
                    ReserveRule::Fixed { percent: baseline },
                    rules.numeric_reserve_source.clone(),
                )
            });
            let floor = effective_floor(&rule.value, now, bucket.reset_at);
            let crossed = behavior != ReserveBehavior::Ignore
                && floor.is_some_and(|floor| floor > 0.0 && projected < floor);
            if floor.is_none() && behavior != ReserveBehavior::Ignore {
                unknown = true;
            }
            let estimate_field = match bucket.window {
                Window::FiveHour => "five_hour",
                Window::Weekly => "weekly",
                Window::Monthly => "monthly",
                Window::Budget => "budget",
                Window::Unknown => "other",
            };
            let expected_source =
                if self::allowance(&PolicyValues::default(), bucket.window) == Some(allowance) {
                    resolved::Source::new(
                        resolved::PolicyScope::Default,
                        format!("defaults/{estimate_field}"),
                    )
                } else {
                    rules.estimate_source.at(estimate_field)
                };
            result.reserve_windows.push(ReserveReading {
                window,
                remaining_percent: p,
                reserved_percent: reserved,
                expected_percent: allowance,
                expected_source,
                projected_percent: projected,
                floor_percent: floor,
                crossed,
                reset_at: bucket
                    .reset_at
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|t| t.as_secs()),
                rule,
            });
            crossed
        } else {
            projected < baseline
        };
        if crossed
            && matches!(
                result.class,
                Classification::Healthy | Classification::Tight
            )
        {
            result.class = Classification::Tight;
            result.reason = match bucket.window {
                Window::FiveHour => "short_window_reserve",
                Window::Weekly => "weekly_reserve",
                Window::Monthly => "monthly_reserve",
                Window::Budget => "budget_reserve",
                Window::Unknown => "window_reserve",
            };
            result.limiting_buckets.push(bucket.id.clone());
        }
    }
    for block in &s.blocks {
        if block.until > now && block.bucket_id.is_none() {
            result.exhaust();
            resets.push(Some(block.until));
        }
    }
    result.reset_at = resets
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .and_then(|resets| resets.into_iter().max());
    if !seen && !matches!(s.freshness, Freshness::Inapplicable | Freshness::Stale) {
        unknown = true;
    }
    finish_uncertainty(&mut result, active, unknown, stale);
    result
}

/// v2 selection ranks the same validated targets as the legacy engine, with
/// per-window allowance rules and a separate uncertainty fallback pass.
pub(crate) fn select_effective(
    policy: &Effective,
    candidates: &[Candidate],
    observations: &[QuotaSnapshot],
    indices: impl Iterator<Item = usize>,
    reservations: &Counts,
    now: SystemTime,
) -> RouteDecision {
    let assessments: Vec<_> = candidates
        .iter()
        .zip(observations)
        .zip(indices)
        .map(|((candidate, snapshot), index)| {
            assess_configured(policy, index, candidate, snapshot, reservations, now)
        })
        .collect();
    use Classification::{Healthy, Paid, Tight, Unknown};
    let choose = |fallback_only| {
        let included = |a: &Assessment| {
            a.fallback_only == fallback_only && matches!(a.class, Healthy | Tight | Unknown)
        };
        match policy.selection.strategy.value {
            Strategy::Ordered => assessments.iter().position(included),
            Strategy::QuotaRanked => [Healthy, Tight, Unknown].into_iter().find_map(|class| {
                assessments
                    .iter()
                    .position(|a| included(a) && a.class == class)
            }),
        }
    };
    let selected = choose(false)
        .or_else(|| choose(true))
        .or_else(|| assessments.iter().position(|a| a.class == Paid));
    RouteDecision {
        selected,
        assessments,
        pool: vec![],
    }
}

/// Evaluate an already resolved target, either at selection or immediately
/// before its first send.
pub(crate) fn assess_configured(
    policy: &Effective,
    index: usize,
    candidate: &Candidate,
    snapshot: &QuotaSnapshot,
    reservations: &Counts,
    now: SystemTime,
) -> Assessment {
    assess_effective(
        candidate,
        Some(snapshot),
        reservations,
        RouteMode::Intelligent,
        now,
        policy
            .targets
            .get(index)
            .map(|rules| (rules, policy.selection.reserve_behavior.value)),
    )
}
/// Input order is the applicable preferred or saving order. Pinned callers supply only the pinned target.
pub fn select_route(
    mode: RouteMode,
    candidates: &[Candidate],
    observations: &[QuotaSnapshot],
    reservations: &Counts,
    now: SystemTime,
) -> RouteDecision {
    let assessments: Vec<_> = candidates
        .iter()
        .map(|c| {
            assess(
                c,
                observations.iter().find(|s| s.account == c.account),
                reservations,
                mode,
                now,
            )
        })
        .collect();
    use Classification::{Excluded, Exhausted, Healthy, Paid, Tight, Unknown};
    let first =
        |classes: &[Classification]| assessments.iter().position(|a| classes.contains(&a.class));
    let mut pool = Vec::new();
    let selected = match mode {
        RouteMode::Default | RouteMode::Pinned => assessments
            .iter()
            .position(|a| !matches!(a.class, Exhausted | Excluded)),
        RouteMode::Intelligent => [Healthy, Tight, Unknown, Paid]
            .into_iter()
            .find_map(|class| first(&[class])),
        RouteMode::Saving => first(&[Healthy]),
        RouteMode::Spread => {
            let groups: [&[Classification]; 3] = [&[Healthy, Unknown], &[Tight], &[Paid]];
            if let Some(group) = groups.into_iter().find(|group| first(group).is_some()) {
                pool = assessments
                    .iter()
                    .zip(candidates)
                    .enumerate()
                    .filter(|(_, (a, _))| group.contains(&a.class))
                    .map(|(i, (_, c))| (i, c.weight))
                    .collect();
            }
            pool.first().map(|&(i, _)| i)
        }
    };
    RouteDecision {
        selected,
        assessments,
        pool,
    }
}
/// Smooth weighted round robin, counted per route in memory.
#[derive(Clone, Default)]
pub struct Spread(Arc<Mutex<HashMap<String, HashMap<usize, i64>>>>);
impl Spread {
    /// Take the next turn among `pool`, a list of (target, weight).
    pub fn pick(&self, route: &str, pool: &[(usize, u32)]) -> Option<usize> {
        let mut routes = self.0.lock().unwrap();
        turn(routes.entry(route.to_owned()).or_default(), pool)
    }
    /// The target `pick` would return, without taking the turn.
    pub fn peek(&self, route: &str, pool: &[(usize, u32)]) -> Option<usize> {
        let mut counters = self
            .0
            .lock()
            .unwrap()
            .get(route)
            .cloned()
            .unwrap_or_default();
        turn(&mut counters, pool)
    }
}
fn turn(counters: &mut HashMap<usize, i64>, pool: &[(usize, u32)]) -> Option<usize> {
    let mut best: Option<(usize, i64)> = None;
    let mut total = 0;
    for &(target, weight) in pool {
        let counter = counters.entry(target).or_default();
        *counter += i64::from(weight);
        total += i64::from(weight);
        // The first wins ties.
        if best.is_none_or(|(_, top)| *counter > top) {
            best = Some((target, *counter));
        }
    }
    let (target, _) = best?;
    *counters.entry(target).or_default() -= total;
    Some(target)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{
        Freshness, QuotaAccountKey, QuotaBucket, QuotaSnapshot, Scope, Units, Window,
    };
    use crate::settings::{PolicyValues, RouteMode, Settings};
    use serde_json::json;
    use std::time::{Duration, UNIX_EPOCH};
    fn candidate(name: &str) -> Candidate {
        Candidate {
            account: QuotaAccountKey {
                provider: "p".into(),
                account: name.into(),
                workspace: None,
            },
            reservation_account: name.into(),
            model: "fable".into(),
            billing: BillingEligibility::Included,
            policy: PolicyValues::default(),
            weight: 1,
            reserve: None,
        }
    }
    fn decide(mode: RouteMode, c: &[Candidate], s: &[QuotaSnapshot]) -> RouteDecision {
        select_route(mode, c, s, &Counts::new(), UNIX_EPOCH)
    }
    fn snapshot(name: &str, percent: f64) -> QuotaSnapshot {
        QuotaSnapshot {
            account: QuotaAccountKey {
                provider: "p".into(),
                account: name.into(),
                workspace: None,
            },
            generation: 1,
            freshness: Freshness::Fresh,
            blocks: vec![],
            buckets: vec![QuotaBucket {
                id: "week".into(),
                scope: Scope::Account,
                window: Window::Weekly,
                duration: None,
                units: Units::Percent,
                remaining_percent: Some(percent),
                observed_at: UNIX_EPOCH,
                reset_at: Some(UNIX_EPOCH + Duration::from_secs(1000)),
                freshness: Freshness::Fresh,
            }],
        }
    }

    fn configured_policy() -> Settings {
        serde_json::from_value(json!({
            "version": 2,
            "provider_policies": {
                "claude": {"reserves": {
                    "weekly": {"kind": "per_day_remaining", "percent_per_day": 10},
                    "five_hour": {"kind": "fixed", "percent": 15}
                }},
                "chatgpt": {"unknown_quota": "fallback_only"}
            },
            "connections": {
                "claude": {"provider": "meridian", "profile": "work", "quota_policy": {
                    "reserves": {"five_hour": {"kind": "fixed", "percent": 10}}
                }},
                "gpt": {"provider": "meridian", "profile": "gpt-seat"}
            },
            "routing_profiles": {
                "mixed": {"preset": "pace_allowance", "provider_overrides": {
                    "claude": {"reserves": {"five_hour": {"kind": "fixed", "percent": 12}}}
                }}
            },
            "routes": {
                "smart": {"routing_profile": "mixed", "targets": [
                    {"connection": "claude", "model": "claude-opus-5-5", "reserve": 1},
                    {"connection": "gpt", "model": "gpt-6.2-sol"}
                ]},
                "genius": {"routing_profile": "mixed", "provider_overrides": {
                    "claude": {"reserves": {"weekly": {"kind": "fixed", "percent": 0}}}
                }, "targets": [{"connection": "claude", "model": "claude-opus-5-5"}]},
                "efficient": {"routing_profile": "mixed", "preset": "exhaust_in_order",
                    "connection_overrides": {"gpt": {"unknown_quota": "allow"}},
                    "targets": [
                        {"connection": "gpt", "model": "gpt-6.2-sol"},
                        {"connection": "claude", "model": "claude-opus-5-5"}
                    ]
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn layered_reserves_report_protection_and_effective_sources() {
        let settings = configured_policy();
        let rules = Effective::resolve(&settings, "smart", RouteMode::Intelligent).unwrap();
        assert_eq!(rules.preset_source.path, "/routing_profiles/mixed/preset");
        let profile_floor = &rules.targets[0].reserves[&ReserveWindow::FiveHour];
        assert_eq!(profile_floor.value, ReserveRule::Fixed { percent: 12.0 });
        assert_eq!(
            profile_floor.source.path,
            "/routing_profiles/mixed/provider_overrides/claude/reserves/five_hour"
        );
        let mut claude = snapshot("claude", 28.0);
        claude.buckets[0].reset_at = Some(UNIX_EPOCH + Duration::from_secs(216_000));
        let mut gpt = snapshot("gpt", 80.0);
        gpt.buckets.clear();
        gpt.freshness = Freshness::Unavailable;
        let mut counts = Counts::new();
        counts.insert(("claude".into(), "week".into()), 2.0);
        let candidates = [candidate("claude"), candidate("gpt")];
        let observations = [claude, gpt];
        let decision = select_effective(
            &rules,
            &candidates,
            &observations,
            0..2,
            &counts,
            UNIX_EPOCH,
        );
        assert_eq!(decision.selected, Some(1));
        assert_eq!(decision.assessments[0].reason, "reserve_protected");
        let assessment = &decision.assessments[0].reserve_windows[0];
        assert_eq!(assessment.floor_percent, Some(25.0));
        assert_eq!(assessment.projected_percent, 21.0);
        assert_eq!(
            assessment.rule.source.path,
            "/provider_policies/claude/reserves/weekly"
        );
        assert_eq!(
            decision.assessments[1]
                .uncertainty
                .as_ref()
                .unwrap()
                .source
                .path,
            "/provider_policies/chatgpt/unknown_quota"
        );
    }

    #[test]
    fn reserve_replacement_and_exhaustion_order_are_route_scoped() {
        let settings = configured_policy();
        let genius = Effective::resolve(&settings, "genius", RouteMode::Intelligent).unwrap();
        assert_eq!(
            genius.targets[0].reserves[&ReserveWindow::Weekly]
                .source
                .path,
            "/routes/genius/provider_overrides/claude/reserves/weekly"
        );
        let decision = select_effective(
            &genius,
            &[candidate("claude")],
            &[snapshot("claude", 2.0)],
            0..1,
            &Counts::new(),
            UNIX_EPOCH,
        );
        assert_eq!(
            decision.selected,
            Some(0),
            "zero reserve disables the floor"
        );

        let ordered = Effective::resolve(&settings, "efficient", RouteMode::Intelligent).unwrap();
        let mut gpt = snapshot("gpt", 0.0);
        gpt.buckets.clear();
        gpt.freshness = Freshness::Unavailable;
        let decide = |gpt| {
            select_effective(
                &ordered,
                &[candidate("gpt"), candidate("claude")],
                &[gpt, snapshot("claude", 50.0)],
                0..2,
                &Counts::new(),
                UNIX_EPOCH,
            )
        };
        assert_eq!(
            decide(gpt).selected,
            Some(0),
            "unknown is allowed in configured order"
        );
        assert_eq!(decide(snapshot("gpt", 0.0)).selected, Some(1));
        assert_eq!(
            ordered.selection.switch_on.value,
            [crate::settings::SwitchTrigger::ConfirmedExhaustion]
        );
        assert!(Effective::resolve(&settings, "smart", RouteMode::Default).is_none());
    }

    #[test]
    fn send_time_recheck_excludes_its_own_grant_and_uses_the_new_snapshot() {
        use crate::session_routes::{Reservation, SessionKey, SessionRoutes, Target};

        let mut settings = configured_policy();
        settings
            .connections
            .get_mut("claude")
            .unwrap()
            .quota_policy
            .stale_quota = Some(Uncertainty::Exclude);
        let rules = Effective::resolve(&settings, "smart", RouteMode::Intelligent).unwrap();
        let mut quota = snapshot("claude", 32.0);
        quota.buckets[0].reset_at = Some(UNIX_EPOCH + Duration::from_secs(216_000));
        let candidate = candidate("claude");
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionRoutes::open_at(dir.path().join("routes"), 1).unwrap();
        let own = SessionKey::new("client", "new-session");
        let other = SessionKey::new("client", "other-session");
        for (key, allowance) in [(&own, 5.0), (&other, 2.0)] {
            sessions
                .begin_or_resume(key, "smart", "intelligent", false, 1, |_, _| {
                    Some((
                        Target::new("claude", "claude", "opus", "", "intelligent", "smart"),
                        vec![Reservation {
                            bucket: "week".into(),
                            allowance,
                            reset_at: None,
                        }],
                    ))
                })
                .unwrap();
        }
        let score = |quota: &QuotaSnapshot| {
            sessions.preview_start(&own, 1, |counts| {
                assess_configured(&rules, 0, &candidate, quota, counts, UNIX_EPOCH)
            })
        };
        let choice = score(&quota);
        assert_eq!(choice.class, Classification::Healthy);
        assert_eq!(choice.reserve_windows[0].projected_percent, 25.0);
        assert_eq!(choice.reserve_windows[0].reserved_percent, 2.0);

        quota.buckets[0].remaining_percent = Some(31.0);
        assert_eq!(score(&quota).reason, "reserve_protected");
        quota.buckets[0].freshness = Freshness::Stale;
        quota.freshness = Freshness::Stale;
        assert_eq!(score(&quota).reason, "stale_quota_excluded");
    }
    #[test]
    fn threshold_and_priority() {
        let c = vec![candidate("a"), candidate("b")];
        let reservations = Default::default();
        let d = select_route(
            RouteMode::Intelligent,
            &c,
            &[snapshot("a", 9.999), snapshot("b", 10.0)],
            &reservations,
            UNIX_EPOCH,
        );
        assert_eq!(d.selected, Some(1));
        let d = select_route(
            RouteMode::Saving,
            &c,
            &[snapshot("a", 19.999), snapshot("b", 20.0)],
            &reservations,
            UNIX_EPOCH,
        );
        assert_eq!(d.selected, Some(1));
    }
    #[test]
    fn exhaustion_dominates_unknown_and_model_scope_is_respected() {
        let c = vec![candidate("a"), candidate("b")];
        let mut a = snapshot("a", 0.0);
        a.buckets[0].scope = Scope::Models(vec!["other".into()]);
        let mut b = snapshot("b", 0.0);
        b.buckets.push({
            let mut x = b.buckets[0].clone();
            x.id = "missing".into();
            x.freshness = Freshness::Unavailable;
            x
        });
        let d = select_route(
            RouteMode::Intelligent,
            &c,
            &[a, b],
            &Default::default(),
            UNIX_EPOCH,
        );
        assert_eq!(d.assessments[0].class, Classification::Unknown);
        assert_eq!(d.assessments[1].class, Classification::Exhausted);
        assert_eq!(d.selected, Some(0));
    }
    #[test]
    fn tight_beats_unknown_and_reservations_are_bucket_specific() {
        let c = vec![candidate("a"), candidate("b")];
        let mut a = snapshot("a", 40.0);
        a.buckets[0].freshness = Freshness::Stale;
        let b = snapshot("b", 24.0);
        let mut counts = Counts::new();
        counts.insert(("b".into(), "week".into()), 15.0);
        let d = select_route(RouteMode::Intelligent, &c, &[a, b], &counts, UNIX_EPOCH);
        assert_eq!(d.selected, Some(1));
        assert_eq!(d.assessments[1].class, Classification::Tight);
        assert_eq!(
            select_route(RouteMode::Saving, &c, &[], &counts, UNIX_EPOCH).selected,
            None
        );
    }
    #[test]
    fn billing_and_workspace_are_required() {
        let mut c = candidate("a");
        c.billing = BillingEligibility::Excluded;
        assert_eq!(
            select_route(
                RouteMode::Intelligent,
                &[c.clone()],
                &[snapshot("a", 100.0)],
                &Counts::new(),
                UNIX_EPOCH
            )
            .selected,
            None
        );
        c.billing = BillingEligibility::Included;
        c.account.workspace = Some("work".into());
        let d = select_route(
            RouteMode::Intelligent,
            &[c],
            &[snapshot("a", 100.0)],
            &Counts::new(),
            UNIX_EPOCH,
        );
        assert_eq!(d.assessments[0].class, Classification::Unknown);
    }
    #[test]
    fn spread_follows_weights() {
        let spread = Spread::default();
        let pool = [(0, 3), (1, 1)];
        let picks: Vec<_> = (0..8).map(|_| spread.pick("r", &pool).unwrap()).collect();
        assert_eq!(picks.iter().filter(|&&i| i == 0).count(), 6);
        assert_eq!(picks.iter().filter(|&&i| i == 1).count(), 2);
        assert!(!picks.windows(4).any(|w| w == [0, 0, 0, 0]), "{picks:?}");
        // Ties go to the first, each route counts alone, and nothing is picked from nothing.
        assert_eq!(spread.pick("other", &[(4, 1), (2, 1)]), Some(4));
        assert_eq!(spread.pick("r", &[]), None);
    }
    #[test]
    fn peek_does_not_advance() {
        let spread = Spread::default();
        let pool = [(0, 1), (1, 1)];
        spread.pick("r", &pool);
        let peeked = spread.peek("r", &pool);
        assert_eq!(peeked, Some(1));
        assert_eq!(spread.peek("r", &pool), peeked);
        assert_eq!(spread.pick("r", &pool), peeked);
        assert_eq!(spread.peek("r", &pool), Some(0));
    }
    #[test]
    fn spread_pool_order() {
        let mut c: Vec<_> = ["spent", "paid", "tight", "unknown", "healthy"]
            .into_iter()
            .map(candidate)
            .collect();
        c[1].billing = BillingEligibility::PaidAllowed;
        c[4].weight = 3;
        let s = [
            snapshot("spent", 0.0),
            snapshot("paid", 0.0),
            snapshot("tight", 7.0),
            snapshot("healthy", 90.0),
        ];
        let d = decide(RouteMode::Spread, &c, &s);
        assert_eq!(d.pool, vec![(3, 1), (4, 3)]);
        assert_eq!(d.selected, Some(3));
        assert_eq!(decide(RouteMode::Spread, &c[..3], &s).pool, vec![(2, 1)]);
        assert_eq!(decide(RouteMode::Spread, &c[..2], &s).pool, vec![(1, 1)]);
        let d = decide(RouteMode::Spread, &c[..1], &s);
        assert_eq!((d.pool, d.selected), (vec![], None));
    }
    #[test]
    fn paid_allowance() {
        let mut c = candidate("a");
        let empty = snapshot("a", 0.0);
        let class = |c: &Candidate, s: &QuotaSnapshot| {
            decide(
                RouteMode::Default,
                std::slice::from_ref(c),
                std::slice::from_ref(s),
            )
            .assessments[0]
                .class
        };
        assert_eq!(class(&c, &empty), Classification::Exhausted);
        c.billing = BillingEligibility::PaidAllowed;
        assert_eq!(class(&c, &empty), Classification::Paid);

        let mut budget = empty.clone();
        budget.buckets[0].window = Window::Budget;
        assert_eq!(class(&c, &budget), Classification::Exhausted);
        // A spent budget wins over a spent allowance, in either order.
        budget.buckets.push(empty.buckets[0].clone());
        budget.buckets[1].id = "other".into();
        assert_eq!(class(&c, &budget), Classification::Exhausted);
        budget.buckets.reverse();
        assert_eq!(class(&c, &budget), Classification::Exhausted);

        for bucket_id in [None, Some("week".to_owned())] {
            let mut blocked = empty.clone();
            blocked.blocks.push(crate::quota::HardBlock {
                bucket_id,
                until: UNIX_EPOCH + Duration::from_secs(60),
                until_known: true,
                recorded_at: UNIX_EPOCH,
            });
            assert_eq!(class(&c, &blocked), Classification::Exhausted);
        }
    }
    #[test]
    fn default_keeps_paid_in_order() {
        let mut c = vec![candidate("a"), candidate("b")];
        c[0].billing = BillingEligibility::PaidAllowed;
        let s = [snapshot("a", 0.0), snapshot("b", 90.0)];
        assert_eq!(decide(RouteMode::Default, &c, &s).selected, Some(0));
        for mode in [RouteMode::Intelligent, RouteMode::Spread] {
            assert_eq!(decide(mode, &c, &s).selected, Some(1), "{mode:?}");
            assert_eq!(decide(mode, &c[..1], &s).selected, Some(0), "{mode:?}");
        }
        // `saving` never spends, at the first choice or once the healthy target was tried.
        assert_eq!(decide(RouteMode::Saving, &c, &s).selected, Some(1));
        assert_eq!(decide(RouteMode::Saving, &c[..1], &s).selected, None);
        c[1].billing = BillingEligibility::Excluded;
        assert_eq!(decide(RouteMode::Saving, &c, &s).selected, None);
    }
    #[test]
    fn exhaustion_reports_when_the_last_limit_resets() {
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        let c = [candidate("a")];
        let reset = |s: &QuotaSnapshot| {
            let d = decide(RouteMode::Default, &c, std::slice::from_ref(s));
            assert_eq!(d.assessments[0].class, Classification::Exhausted);
            d.assessments[0].reset_at
        };
        let block = |bucket_id: Option<&str>, until| crate::quota::HardBlock {
            bucket_id: bucket_id.map(str::to_owned),
            until: at(until),
            until_known: true,
            recorded_at: UNIX_EPOCH,
        };
        let mut two = snapshot("a", 0.0);
        let mut later = two.buckets[0].clone();
        later.id = "later".into();
        later.reset_at = Some(at(2000));
        two.buckets.push(later);
        assert_eq!(reset(&two), Some(at(2000)));
        two.buckets.reverse();
        assert_eq!(reset(&two), Some(at(2000)));

        // A short block hides neither the blocked window nor another one.
        for bucket_id in [None, Some("week")] {
            let mut s = snapshot("a", 0.0);
            s.blocks.push(block(bucket_id, 60));
            assert_eq!(reset(&s), Some(at(1000)), "{bucket_id:?}");
            s.blocks.push(block(bucket_id, 5000));
            assert_eq!(reset(&s), Some(at(5000)), "{bucket_id:?}");
        }
        let mut s = two.clone();
        s.blocks.push(block(Some("week"), 60));
        assert_eq!(reset(&s), Some(at(2000)));

        // One unknown reset makes the target's reset unknown.
        two.buckets[0].reset_at = None;
        assert_eq!(reset(&two), None);
        two.blocks.push(block(None, 60));
        assert_eq!(reset(&two), None);
        two.buckets.reverse();
        assert_eq!(reset(&two), None);
    }
    #[test]
    fn target_reserve_overrides_mode() {
        let mut c = candidate("a");
        let s = [snapshot("a", 20.0)];
        let class = |c: &Candidate| {
            decide(RouteMode::Intelligent, std::slice::from_ref(c), &s).assessments[0].class
        };
        assert_eq!(class(&c), Classification::Healthy);
        c.reserve = Some(20.0);
        assert_eq!(class(&c), Classification::Tight);
    }
    #[test]
    fn budget_windows_use_the_budget_allowance() {
        let mut s = snapshot("a", 5.5);
        s.buckets[0].window = Window::Budget;
        let mut c = candidate("a");
        let class = |c: &Candidate| {
            decide(
                RouteMode::Intelligent,
                std::slice::from_ref(c),
                std::slice::from_ref(&s),
            )
            .assessments[0]
                .class
        };
        assert_eq!(c.policy.budget, 1.0);
        assert_eq!(class(&c), Classification::Tight);
        c.policy.budget = 0.5;
        assert_eq!(class(&c), Classification::Healthy);
    }
    #[test]
    fn family_scope() {
        let mut s = snapshot("a", 0.0);
        s.buckets[0].scope = Scope::Family("opus".into());
        for (model, limited) in [
            ("opus", true),
            ("claude-opus-4-9", true),
            ("claude-opuslike-9", false),
            ("unrelated-opus", false),
        ] {
            let mut c = candidate("a");
            c.model = model.into();
            let d = decide(RouteMode::Default, &[c], std::slice::from_ref(&s));
            assert_eq!(
                d.assessments[0].class == Classification::Exhausted,
                limited,
                "{model}"
            );
        }
    }
}

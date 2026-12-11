use crate::quota::{Freshness, QuotaAccountKey, QuotaSnapshot, Scope, Units, Window};
use crate::session_routes::Counts;
use crate::settings::{PolicyValues, RouteMode};
use std::time::{Duration, SystemTime};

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
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Classification {
    Healthy,
    Tight,
    Unknown,
    Exhausted,
    Excluded,
}
#[derive(Clone, Debug)]
pub struct Assessment {
    pub class: Classification,
    pub reason: &'static str,
    pub limiting_buckets: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct RouteDecision {
    pub selected: Option<usize>,
    pub assessments: Vec<Assessment>,
}
fn applicable(scope: &Scope, model: &str) -> bool {
    match scope {
        Scope::Account => true,
        Scope::Models(models) => models.iter().any(|m| m == model),
        Scope::Api => false,
    }
}
fn assess(
    c: &Candidate,
    observation: Option<&QuotaSnapshot>,
    counts: &Counts,
    mode: RouteMode,
    now: SystemTime,
) -> Assessment {
    let mut result = Assessment {
        class: Classification::Healthy,
        reason: "preferred",
        limiting_buckets: vec![],
    };
    if c.billing == BillingEligibility::Excluded {
        result.class = Classification::Excluded;
        result.reason = "billing_ineligible";
        return result;
    }
    let Some(s) = observation else {
        result.class = Classification::Unknown;
        result.reason = "unknown_quota";
        return result;
    };
    let mut unknown = !matches!(s.freshness, Freshness::Fresh | Freshness::Inapplicable);
    let mut seen = false;
    for bucket in &s.buckets {
        if !applicable(&bucket.scope, &c.model) || bucket.freshness == Freshness::Inapplicable {
            continue;
        }
        seen = true;
        let blocked = s
            .blocks
            .iter()
            .any(|b| b.until > now && b.bucket_id.as_ref().is_none_or(|id| id == &bucket.id));
        if blocked {
            result.class = Classification::Exhausted;
            result.reason = "exhausted";
            result.limiting_buckets.push(bucket.id.clone());
            continue;
        }
        if bucket.freshness != Freshness::Fresh
            || bucket.reset_at.is_some_and(|t| t <= now)
            || now.duration_since(bucket.observed_at).unwrap_or_default() > Duration::from_secs(120)
            || bucket.observed_at > now
            || bucket.units != Units::Percent
        {
            unknown = true;
            continue;
        }
        let Some(p) = bucket
            .remaining_percent
            .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
        else {
            unknown = true;
            continue;
        };
        if p == 0.0 {
            result.class = Classification::Exhausted;
            result.reason = "exhausted";
            result.limiting_buckets.push(bucket.id.clone());
            continue;
        }
        let allowance = match bucket.window {
            Window::FiveHour => Some(c.policy.five_hour),
            Window::Weekly => Some(c.policy.weekly),
            Window::Monthly => Some(c.policy.monthly),
            Window::Unknown => c.policy.other,
        };
        let Some(allowance) = allowance else {
            unknown = true;
            continue;
        };
        let reserved = counts
            .get(&(c.reservation_account.clone(), bucket.id.clone()))
            .copied()
            .unwrap_or(0.0);
        if !reserved.is_finite() || reserved < 0.0 {
            unknown = true;
            continue;
        }
        let reserve = if mode == RouteMode::Saving {
            c.policy.saving_reserve
        } else {
            c.policy.intelligent_reserve
        };
        if p - reserved - allowance < reserve && result.class != Classification::Exhausted {
            result.class = Classification::Tight;
            result.reason = match bucket.window {
                Window::FiveHour => "short_window_reserve",
                Window::Weekly => "weekly_reserve",
                Window::Monthly => "monthly_reserve",
                Window::Unknown => "window_reserve",
            };
            result.limiting_buckets.push(bucket.id.clone());
        }
    }
    if s.blocks
        .iter()
        .any(|b| b.until > now && b.bucket_id.is_none())
    {
        result.class = Classification::Exhausted;
        result.reason = "exhausted";
    }
    if !seen && s.freshness != Freshness::Inapplicable {
        unknown = true;
    }
    if result.class == Classification::Healthy && unknown {
        result.class = Classification::Unknown;
        result.reason = "unknown_quota";
    }
    result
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
    let order: &[Classification] = match mode {
        RouteMode::Saving => &[Classification::Healthy],
        RouteMode::Intelligent => &[
            Classification::Healthy,
            Classification::Tight,
            Classification::Unknown,
        ],
        RouteMode::Default | RouteMode::Pinned => &[
            Classification::Healthy,
            Classification::Tight,
            Classification::Unknown,
        ],
    };
    let selected = if matches!(mode, RouteMode::Default | RouteMode::Pinned) {
        assessments.iter().position(|a| {
            !matches!(
                a.class,
                Classification::Exhausted | Classification::Excluded
            )
        })
    } else {
        order
            .iter()
            .find_map(|class| assessments.iter().position(|a| a.class == *class))
    };
    RouteDecision {
        selected,
        assessments,
    }
}
#[cfg(test)]
mod route_policy {
    use super::*;
    use crate::quota::{
        Freshness, QuotaAccountKey, QuotaBucket, QuotaSnapshot, Scope, Units, Window,
    };
    use crate::settings::{PolicyValues, RouteMode};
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
        }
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
}

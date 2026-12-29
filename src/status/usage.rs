//! Only display-safe fields and expiry times survive the provider reconciliation tick.
use super::{QuotaView, TargetView, WindowView, labels, millis, provider_name};
use crate::{
    named_routes::{CreditRisk, Refusal, Spending, check_spending},
    quota::{Freshness, QuotaBucket, QuotaSnapshot, Units, Window},
    route_policy::{self, BillingEligibility, Candidate, Classification},
    settings::{Connection, ConnectionProvider, RouteMode, RouteTarget, Settings},
};
use std::time::{Duration, SystemTime};

pub(crate) const MAX_TARGETS: usize = 32;
const WINDOWS: usize = 8;

/// Spending evidence can outlive the displayed windows on a Meridian seat.
pub(crate) struct CachedUsage {
    pub snapshot: QuotaSnapshot,
    pub risk: CreditRisk,
    pub assessment_expiry: Option<SystemTime>,
}

impl From<QuotaSnapshot> for CachedUsage {
    fn from(snapshot: QuotaSnapshot) -> Self {
        Self {
            snapshot,
            risk: CreditRisk::Included,
            assessment_expiry: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct QuotaProjection {
    published: SystemTime,
    targets: Vec<Target>,
    truncated: bool,
}

#[derive(Clone)]
struct Target {
    row: TargetView,
    // Preserve submillisecond precision until we encode the result.
    expiries: Vec<Option<SystemTime>>,
    block_expiry: Option<SystemTime>,
}

impl QuotaProjection {
    pub(crate) fn collect(
        settings: &Settings,
        now: SystemTime,
        mut cached: impl FnMut(&Connection, &RouteTarget, RouteMode, bool) -> Option<CachedUsage>,
    ) -> Option<Self> {
        let mut projection = Self {
            published: now,
            targets: vec![],
            truncated: false,
        };
        let mut ordinal = 0;
        for (alias, route) in &settings.routes {
            let alias = labels::tier(alias);
            let private_ordinal = (alias == "Custom route").then(|| {
                ordinal += 1;
                ordinal
            });
            let lists = [
                ("main", route.targets.as_slice()),
                ("saving", route.saving.as_deref().unwrap_or_default()),
            ];
            for (list, specs) in lists {
                for (i, spec) in specs.iter().enumerate() {
                    if projection.targets.len() == MAX_TARGETS {
                        projection.truncated = true;
                        return Some(projection);
                    }
                    let connection = settings.connections.get(&spec.connection)?;
                    // Meridian resolves auto only to Opus. Apply its family limits
                    // without issuing a catalog probe during a status read.
                    let resolved;
                    let spec = if connection.provider == ConnectionProvider::Meridian
                        && spec.model == "auto"
                    {
                        resolved = RouteTarget {
                            model: "opus".into(),
                            ..spec.clone()
                        };
                        &resolved
                    } else {
                        spec
                    };
                    let paid = connection.allow_paid && route.allow_paid;
                    let mode = if list == "saving" {
                        RouteMode::Saving
                    } else {
                        route.mode.unwrap_or(settings.mode)
                    };
                    let mut target = Target {
                        row: TargetView {
                            alias: alias.into(),
                            provider: provider_name(connection.provider).into(),
                            list: list.into(),
                            position: i + 1,
                            private_ordinal,
                            freshness: "unavailable".into(),
                            observed_at_ms: None,
                            blocked: None,
                            waiting_for_usage: None,
                            windows: vec![],
                        },
                        expiries: vec![],
                        block_expiry: None,
                    };
                    if let Some(CachedUsage {
                        snapshot,
                        risk,
                        assessment_expiry,
                    }) = cached(connection, spec, mode, paid)
                    {
                        target.block_expiry = assessment_expiry;
                        let candidate = Candidate {
                            account: snapshot.account.clone(),
                            reservation_account: snapshot.account.account.clone(),
                            model: spec.model.clone(),
                            billing: if paid {
                                BillingEligibility::PaidAllowed
                            } else {
                                BillingEligibility::Included
                            },
                            policy: route.policy.clone(),
                            weight: spec.weight,
                            reserve: spec.reserve,
                        };
                        let spending = match connection.provider {
                            ConnectionProvider::Meridian | ConnectionProvider::Chatgpt => {
                                Spending::Native {
                                    risk,
                                    meridian: connection.provider == ConnectionProvider::Meridian,
                                }
                            }
                            _ => Spending::Hosted {
                                budget: connection.monthly_budget_usd.is_some(),
                            },
                        };
                        projection.truncated |=
                            target.populate(&candidate, &snapshot, spending, now);
                    }
                    projection.targets.push(target);
                }
            }
        }
        (!projection.targets.is_empty()).then_some(projection)
    }

    pub(crate) fn view(&self, now: SystemTime) -> Option<QuotaView> {
        if now.duration_since(self.published).ok()? > Duration::from_secs(4) {
            return None;
        }
        let mut expiry = None;
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|target| target.view(now, &mut expiry))
            .collect();
        let mut freshness = if self.truncated {
            "unavailable"
        } else {
            "inapplicable"
        };
        for row in &targets {
            freshness = combine(freshness, &row.freshness);
        }
        let observed_at_ms = if matches!(freshness, "fresh" | "stale") {
            targets.iter().filter_map(|row| row.observed_at_ms).min()
        } else {
            None
        };
        Some(QuotaView {
            freshness: freshness.into(),
            observed_at_ms,
            expires_at_ms: expiry,
            truncated: self.truncated,
            targets,
        })
    }
}

fn combine(a: &str, b: &str) -> &'static str {
    match (a, b) {
        ("unavailable", _) | (_, "unavailable") => "unavailable",
        ("stale", _) | (_, "stale") => "stale",
        ("fresh", _) | (_, "fresh") => "fresh",
        _ => "inapplicable",
    }
}

fn label(f: Freshness) -> &'static str {
    match f {
        Freshness::Fresh => "fresh",
        Freshness::Stale => "stale",
        Freshness::Unavailable => "unavailable",
        Freshness::Inapplicable => "inapplicable",
    }
}

impl Target {
    // Returns whether more applicable windows exist than can fit in the frame.
    fn populate(
        &mut self,
        candidate: &Candidate,
        snapshot: &QuotaSnapshot,
        spending: Spending,
        now: SystemTime,
    ) -> bool {
        let mut freshness = label(snapshot.freshness);
        let mut invalid = false;
        let mut truncated = false;
        for bucket in &snapshot.buckets {
            if !route_policy::applicable(&bucket.scope, &candidate.model)
                || bucket.id == crate::meridian_usage::CREDITS
            {
                continue;
            }
            if self.row.windows.len() == WINDOWS {
                truncated = true;
                freshness = "unavailable";
                break;
            }
            let (window, expiry) = window(bucket, now);
            invalid |=
                window.freshness == "unavailable" && bucket.freshness != Freshness::Unavailable;
            freshness = combine(freshness, &window.freshness);
            self.row.windows.push(window);
            self.expiries.push(expiry);
        }
        if self.row.windows.is_empty() && freshness != "inapplicable" {
            freshness = "unavailable";
        }
        self.row.freshness = freshness.into();
        if matches!(freshness, "fresh" | "stale") {
            self.row.observed_at_ms = self
                .row
                .windows
                .iter()
                .filter_map(|w| w.observed_at_ms)
                .min();
        }
        if invalid || truncated {
            return truncated;
        }
        let allowed = check_spending(candidate, snapshot, spending, now);
        let assessment = route_policy::assess(
            candidate,
            Some(snapshot),
            &Default::default(),
            RouteMode::Default,
            now,
        );
        let blocked =
            matches!(allowed, Err(Refusal::Spent)) || assessment.class == Classification::Exhausted;
        self.row.waiting_for_usage = Some(matches!(allowed, Err(Refusal::Unread(_))));
        self.row.blocked = if blocked {
            Some(true)
        } else {
            (freshness == "fresh").then_some(false)
        };
        self.block_expiry = snapshot
            .blocks
            .iter()
            .filter(|b| b.until > now)
            .map(|b| b.until)
            .chain(self.block_expiry)
            .min();
        false
    }

    fn view(&self, now: SystemTime, expiry: &mut Option<u64>) -> TargetView {
        let mut row = self.row.clone();
        let mut expired = false;
        for (window, at) in row.windows.iter_mut().zip(&self.expiries) {
            if at.is_some_and(|at| at <= now) {
                window.freshness = "stale".into();
                if row.freshness == "fresh" {
                    row.freshness = "stale".into();
                }
                expired = true;
            }
        }
        if expired || self.block_expiry.is_some_and(|at| at <= now) {
            row.waiting_for_usage = None;
            row.blocked = None;
        }
        for at in self
            .expiries
            .iter()
            .flatten()
            .copied()
            .chain(self.block_expiry)
        {
            // The first representable millisecond after the inclusive age limit.
            if at > now
                && let Some(ms) = at
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .ok()
                    .and_then(|d| u64::try_from(d.as_nanos().div_ceil(1_000_000)).ok())
            {
                *expiry = Some(expiry.map_or(ms, |prior| prior.min(ms)));
            }
        }
        row
    }
}

pub(crate) fn window(bucket: &QuotaBucket, now: SystemTime) -> (WindowView, Option<SystemTime>) {
    let kind = match bucket.window {
        Window::FiveHour if bucket.id == "session" => "session",
        Window::FiveHour if bucket.id == "rolling" => "rolling",
        Window::FiveHour => "five_hour",
        Window::Weekly if matches!(bucket.scope, crate::quota::Scope::Family(_)) => "weekly_family",
        Window::Weekly => "weekly",
        Window::Monthly => "monthly",
        Window::Budget if bucket.id == "key_limit" => "key_limit",
        Window::Budget => "budget",
        Window::Unknown => "unknown",
    };
    let mut row = WindowView {
        serves: None,
        kind: kind.into(),
        freshness: "unavailable".into(),
        remaining_percent: None,
        observed_at_ms: None,
        resets_at_ms: None,
    };
    if bucket.freshness == Freshness::Inapplicable {
        row.freshness = "inapplicable".into();
        return (row, None);
    }
    if bucket.freshness == Freshness::Unavailable
        || bucket.observed_at > now
        || millis(bucket.observed_at).is_none()
        || bucket.units != Units::Percent
        || bucket
            .remaining_percent
            .is_none_or(|p| !(0.0..=100.0).contains(&p))
    {
        return (row, None);
    }
    row.observed_at_ms = millis(bucket.observed_at);
    row.remaining_percent = bucket.remaining_percent;
    row.resets_at_ms = bucket.reset_at.and_then(millis);
    let stale_at = bucket.observed_at + Duration::from_secs(120) + Duration::from_nanos(1);
    let expiry = bucket
        .reset_at
        .map_or(stale_at, |reset| stale_at.min(reset));
    if bucket.freshness == Freshness::Stale || expiry <= now {
        row.freshness = "stale".into();
        return (row, None);
    }
    row.freshness = "fresh".into();
    (row, Some(expiry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        provider_runtime::{meridian_account, unavailable},
        quota::{HardBlock, Scope},
        settings::RouteConfig,
    };
    use std::time::UNIX_EPOCH;

    fn start() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn settings(provider: ConnectionProvider, count: usize) -> Settings {
        let mut settings = Settings::default();
        settings
            .connections
            .insert("secret".into(), Connection::new(provider));
        settings.routes.insert(
            "personal".into(),
            RouteConfig {
                targets: (0..count)
                    .map(|i| RouteTarget::new("secret", format!("model-{i}")))
                    .collect(),
                ..Default::default()
            },
        );
        settings
    }

    fn reading(now: SystemTime) -> QuotaSnapshot {
        let mut seen = unavailable(meridian_account("private"), 1);
        seen.freshness = Freshness::Fresh;
        seen.buckets.push(crate::hosted::bucket(
            "private-id",
            Window::Weekly,
            80.,
            now + Duration::from_secs(500),
            now,
        ));
        seen
    }

    fn project(seen: &QuotaSnapshot, now: SystemTime) -> QuotaProjection {
        QuotaProjection::collect(
            &settings(ConnectionProvider::Ollama, 1),
            now,
            |_, _, _, _| Some(seen.clone().into()),
        )
        .unwrap()
    }

    #[test]
    fn usage_clock() {
        let now = start();
        let sample = now - Duration::from_secs(120);
        let mut seen = reading(sample);
        let projected = project(&seen, now);
        let at = projected.view(now).unwrap();
        assert_eq!(at.freshness, "fresh");
        assert_eq!(at.observed_at_ms, millis(sample));
        assert_eq!(at.expires_at_ms, millis(now + Duration::from_millis(1)));
        assert_eq!(at.targets[0].waiting_for_usage, Some(false));
        let next = projected.view(now + Duration::from_nanos(1)).unwrap();
        assert_eq!(next.freshness, "stale");
        assert_eq!(next.targets[0].windows[0].freshness, "stale");
        assert_eq!(next.targets[0].waiting_for_usage, None);
        assert!(projected.view(now + Duration::from_secs(4)).is_some());
        assert!(projected.view(now + Duration::from_millis(4001)).is_none());
        assert!(projected.view(sample).is_none());
        let reset = now + Duration::from_secs(2);
        seen.buckets[0].observed_at = now;
        seen.buckets[0].reset_at = Some(reset);
        let projected = project(&seen, now);
        assert_eq!(projected.view(now).unwrap().expires_at_ms, millis(reset));
        assert_eq!(projected.view(reset).unwrap().freshness, "stale");
        seen.buckets[0].observed_at = reset;
        let future = project(&seen, now).view(now).unwrap();
        assert_eq!(future.freshness, "unavailable");
        assert_eq!(future.targets[0].windows[0].observed_at_ms, None);
        assert_eq!(future.targets[0].blocked, None);
        assert_eq!(future.targets[0].waiting_for_usage, None);
    }

    #[test]
    fn provider_limit_and_local_budget_are_distinct() {
        let now = start();
        let data =
            serde_json::json!({"data":{"limit": 100, "limit_remaining": 60, "usage_monthly": 9}});
        let observation = crate::openrouter::normalize_key(&data, Some(10.), now).unwrap();
        let mut seen = reading(now);
        seen.buckets = observation.buckets;
        let mut view = project(&seen, now).view(now).unwrap();
        view.sanitize();
        let windows = &view.targets[0].windows;
        assert_eq!(windows[0].kind, "key_limit");
        assert_eq!(windows[1].kind, "budget");
    }

    #[test]
    fn mixed_permissions() {
        let now = start();
        let mut cfg = settings(ConnectionProvider::Ollama, 1);
        cfg.connections.get_mut("secret").unwrap().allow_paid = true;
        let mut paid = cfg.routes["personal"].clone();
        paid.allow_paid = true;
        cfg.routes.insert("second".into(), paid);
        let mut partial = reading(now);
        partial.freshness = Freshness::Unavailable;
        let view = QuotaProjection::collect(&cfg, now, |_, _, _, _| Some(partial.clone().into()))
            .unwrap()
            .view(now)
            .unwrap();
        assert_eq!(view.freshness, "unavailable");
        assert_eq!(view.observed_at_ms, None);
        assert_eq!(view.targets[0].windows[0].freshness, "fresh");
        assert_eq!(view.targets[0].waiting_for_usage, Some(true));
        assert_eq!(view.targets[1].waiting_for_usage, Some(false));
        assert_eq!(view.targets[0].blocked, None);
        assert_eq!(view.targets[1].private_ordinal, Some(2));
        let json = serde_json::to_string(&view).unwrap();
        for marker in ["personal", "secret", "private-id", "meridian-v1-"] {
            assert!(!json.contains(marker));
        }
        let reset = now + Duration::from_secs(1);
        partial.blocks.push(HardBlock {
            bucket_id: None,
            until: reset,
            until_known: true,
            recorded_at: now,
        });
        let projection = project(&partial, now);
        let blocked = projection.view(now).unwrap();
        assert_eq!(blocked.targets[0].blocked, Some(true));
        assert_eq!(blocked.targets[0].waiting_for_usage, Some(false));
        assert_eq!(blocked.expires_at_ms, millis(reset));
        assert_eq!(projection.view(reset).unwrap().targets[0].blocked, None);
    }

    #[test]
    fn only_a_configured_budget_requires_a_read() {
        let now = start();
        let mut cfg = settings(ConnectionProvider::Openrouter, 1);
        cfg.connections.get_mut("secret").unwrap().allow_paid = true;
        cfg.routes.get_mut("personal").unwrap().allow_paid = true;
        let empty = unavailable(meridian_account("test"), 1);
        for budget in [None, Some(20.)] {
            cfg.connections
                .get_mut("secret")
                .unwrap()
                .monthly_budget_usd = budget;
            let quota =
                QuotaProjection::collect(&cfg, now, |_, _, _, _| Some(empty.clone().into()))
                    .unwrap()
                    .view(now)
                    .unwrap();
            assert_eq!(quota.targets[0].waiting_for_usage, Some(budget.is_some()));
            assert_eq!(quota.targets[0].blocked, None);
        }
    }

    #[test]
    fn incomplete_coverage() {
        let now = start();
        let mut seen = reading(now);
        seen.buckets[0].scope = Scope::Family("other".into());
        seen.buckets
            .extend(vec![reading(now).buckets[0].clone(); 8]);
        for (count, windows, truncated) in [(32, 8, false), (33, 8, true), (32, 9, true)] {
            if windows == 9 {
                seen.buckets.push(seen.buckets[1].clone());
            }
            let cfg = settings(ConnectionProvider::Ollama, count);
            let view = QuotaProjection::collect(&cfg, now, |_, _, _, _| Some(seen.clone().into()))
                .unwrap()
                .view(now)
                .unwrap();
            assert_eq!(view.truncated, truncated);
            assert_eq!(view.targets.len(), 32);
            assert_eq!(view.targets[31].windows.len(), 8);
            assert_eq!(view.freshness == "fresh", !truncated);
        }
        seen.buckets.clear();
        seen.freshness = Freshness::Inapplicable;
        let view = project(&seen, now).view(now).unwrap();
        assert_eq!(view.freshness, "inapplicable");
        assert_eq!(view.observed_at_ms, None);
    }

    #[test]
    fn spent_credits_are_not_a_sample() {
        let now = start();
        let mut seen = unavailable(meridian_account("private"), 1);
        seen.buckets.push(crate::meridian_usage::credits(now));
        let cfg = settings(ConnectionProvider::Meridian, 1);
        let view = QuotaProjection::collect(&cfg, now, |_, _, _, _| {
            Some(CachedUsage {
                risk: CreditRisk::Spent,
                ..seen.clone().into()
            })
        })
        .unwrap()
        .view(now)
        .unwrap();
        assert!(view.targets[0].windows.is_empty());
        assert_eq!(view.observed_at_ms, None);
        assert_eq!(view.targets[0].blocked, Some(true));
        assert_eq!(view.targets[0].waiting_for_usage, Some(false));
    }
}

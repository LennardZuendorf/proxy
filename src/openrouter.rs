//! Usage of an OpenRouter key: its own limit, and the user's monthly budget.
use crate::quota::{Freshness, Observation, QuotaBucket, Scope, Units, Window};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The key has no limit and the user set no budget, so nothing says what is left.
pub const NO_BUDGET: &str = "no_budget";
pub const MONTHLY_BUDGET: &str = "monthly_budget";
const DAY: u64 = 86400;

/// Read `GET /api/v1/key`. The key's limit and the monthly budget are separate buckets.
pub fn normalize_key(
    value: &Value,
    monthly_budget: Option<f64>,
    now: SystemTime,
) -> Result<Observation, &'static str> {
    let data = value
        .get("data")
        .and_then(Value::as_object)
        .ok_or("Missing key data")?;
    let amount = |name| {
        data.get(name)
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite())
    };
    let mut buckets = vec![];
    if !data.get("limit").ok_or("Missing key limit")?.is_null() {
        let limit = amount("limit").filter(|limit| *limit >= 0.0);
        let (Some(limit), Some(left)) = (limit, amount("limit_remaining")) else {
            return Err("Invalid key limit");
        };
        if left > limit {
            return Err("Invalid key limit");
        }
        let reset = data.get("limit_reset").and_then(Value::as_str);
        buckets.push(budget(
            "key_limit",
            left,
            limit,
            next_reset(reset, now),
            now,
        ));
    }
    if let Some(budget_usd) = monthly_budget {
        let used = amount("usage_monthly")
            .filter(|used| *used >= 0.0)
            .ok_or("Invalid monthly usage")?;
        let left = budget_usd - used;
        let reset = next_reset(Some("monthly"), now);
        buckets.push(budget(MONTHLY_BUDGET, left, budget_usd, reset, now));
    }
    if buckets.is_empty() {
        return Err(NO_BUDGET);
    }
    Ok(Observation {
        buckets,
        freshness: Freshness::Fresh,
        observed_at: now,
    })
}

fn budget(
    id: &str,
    left: f64,
    total: f64,
    reset_at: Option<SystemTime>,
    now: SystemTime,
) -> QuotaBucket {
    QuotaBucket {
        id: id.into(),
        scope: Scope::Account,
        window: Window::Budget,
        duration: None,
        units: Units::Percent,
        // Requests already running can overspend, which leaves nothing.
        remaining_percent: Some(if left > 0.0 {
            left / total * 100.0
        } else {
            0.0
        }),
        observed_at: now,
        reset_at,
        freshness: Freshness::Fresh,
    }
}

/// When a limit with this reset next starts over, at midnight UTC.
fn next_reset(period: Option<&str>, now: SystemTime) -> Option<SystemTime> {
    let today = now.duration_since(UNIX_EPOCH).ok()?.as_secs() / DAY;
    let next = match period? {
        "daily" => today + 1,
        // Day 0 was a Thursday.
        "weekly" => today + 7 - (today + 3) % 7,
        "monthly" => {
            let (_, _, day) = crate::hosted::civil(today);
            let next_month = today - day + 1 + 31;
            next_month + 1 - crate::hosted::civil(next_month).2
        }
        _ => return None,
    };
    UNIX_EPOCH.checked_add(Duration::from_secs(next * DAY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-12-24T12:00:00Z, a Thursday.
    fn noon() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_798_113_600)
    }
    fn at(seconds: u64) -> Option<SystemTime> {
        Some(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    #[test]
    fn openrouter_key_limit() {
        let key = |reset: Value| json!({"data": {"limit": 10, "limit_remaining": 4, "limit_reset": reset, "usage_monthly": 6}});
        let seen = normalize_key(&key(Value::Null), None, noon()).unwrap();
        assert_eq!(seen.freshness, Freshness::Fresh);
        let [bucket] = seen.buckets.as_slice() else {
            panic!("one bucket")
        };
        assert_eq!(
            (bucket.window, bucket.remaining_percent, bucket.reset_at),
            (Window::Budget, Some(40.0), None)
        );
        for (name, next) in [
            ("daily", 1_798_156_800),   // Friday 2026-12-25
            ("weekly", 1_798_416_000),  // Monday 2026-12-28
            ("monthly", 1_798_761_600), // 2027-01-01
        ] {
            let seen = normalize_key(&key(name.into()), None, noon()).unwrap();
            assert_eq!(seen.buckets[0].reset_at, at(next), "{name}");
        }
        // 2027-02-28T23:59:59Z is followed by 2027-03-01.
        let february = at(1_803_859_199).unwrap();
        let seen = normalize_key(&key("monthly".into()), None, february).unwrap();
        assert_eq!(seen.buckets[0].reset_at, at(1_803_859_200));
        // The next reset is never the current moment.
        let midnight = at(1_798_416_000).unwrap();
        let seen = normalize_key(&key("weekly".into()), None, midnight).unwrap();
        assert_eq!(seen.buckets[0].reset_at, at(1_798_416_000 + 7 * 86400));

        let unlimited =
            json!({"data": {"limit": null, "limit_remaining": null, "usage_monthly": 6}});
        assert_eq!(
            normalize_key(&unlimited, None, noon()).unwrap_err(),
            NO_BUDGET
        );
        assert_eq!(NO_BUDGET, "no_budget");
        // An overspent key has nothing left.
        let over = json!({"data": {"limit": 10, "limit_remaining": -0.5}});
        let seen = normalize_key(&over, None, noon()).unwrap();
        assert_eq!(seen.buckets[0].remaining_percent, Some(0.0));
    }

    #[test]
    fn openrouter_monthly_budget() {
        let key = |limit: Value, used: Value| json!({"data": {"limit": limit, "limit_remaining": limit, "usage_monthly": used}});
        let left = |used: f64| {
            let seen = normalize_key(&key(Value::Null, used.into()), Some(20.0), noon()).unwrap();
            assert_eq!(seen.buckets.len(), 1);
            assert_eq!(seen.buckets[0].window, Window::Budget);
            assert_eq!(seen.buckets[0].reset_at, at(1_798_761_600));
            seen.buckets[0].remaining_percent
        };
        assert_eq!(left(25.0), Some(0.0));
        assert_eq!(left(20.0), Some(0.0));
        assert_eq!(left(5.0), Some(75.0));
        assert_eq!(left(0.0), Some(100.0));
        // The key's limit and the budget are separate.
        let both = normalize_key(&key(10.into(), 25.into()), Some(20.0), noon()).unwrap();
        let ids: Vec<_> = both.buckets.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["key_limit", MONTHLY_BUDGET]);
        assert_eq!(both.buckets[0].remaining_percent, Some(100.0));
        assert_eq!(both.buckets[1].remaining_percent, Some(0.0));
    }

    #[test]
    fn malformed_usage_is_unknown() {
        for value in [
            json!([]),
            json!({}),
            json!({"data": []}),
            json!({"data": {}}),
            json!({"data": {"limit": "10", "limit_remaining": 4, "usage_monthly": 1}}),
            json!({"data": {"limit": 10, "limit_remaining": "40%", "usage_monthly": 1}}),
            json!({"data": {"limit": 10, "limit_remaining": "NaN", "usage_monthly": 1}}),
            json!({"data": {"limit": 10, "limit_remaining": 11, "usage_monthly": 1}}),
            json!({"data": {"limit": -1, "limit_remaining": -1, "usage_monthly": 1}}),
            json!({"data": {"limit": 10, "usage_monthly": 1}}),
            json!({"data": {"limit": null, "usage_monthly": "NaN"}}),
            json!({"data": {"limit": null, "usage_monthly": -1}}),
            json!({"data": {"limit": null}}),
        ] {
            assert!(
                normalize_key(&value, Some(20.0), noon()).is_err(),
                "{value}"
            );
        }
    }
}

use crate::quota::{Freshness, Observation, Window};
use serde_json::Value;
use std::time::{Duration, SystemTime};
pub fn normalize_usage(value: &Value, now: SystemTime) -> Result<Observation, &'static str> {
    let usage = value
        .get("usage")
        .and_then(Value::as_object)
        .ok_or("Missing Go entitlement or usage")?;
    let mut buckets = Vec::new();
    let mut incomplete = false;
    for (name, window, duration) in [
        (
            "rolling",
            Window::FiveHour,
            Some(Duration::from_secs(5 * 3600)),
        ),
        (
            "weekly",
            Window::Weekly,
            Some(Duration::from_secs(7 * 86400)),
        ),
        ("monthly", Window::Monthly, None),
    ] {
        let parsed = (|| {
            let meter = usage.get(name)?;
            let used = meter.get("percent")?.as_f64()?;
            if !used.is_finite() || !(0.0..=100.0).contains(&used) {
                return None;
            }
            let status = meter.get("status")?.as_str()?;
            if !matches!(status, "ok" | "rate-limited") {
                return None;
            }
            let reset = meter.get("resetsAt").and_then(crate::hosted::timestamp)?;
            let mut bucket = crate::hosted::bucket(
                name,
                window,
                if status == "rate-limited" {
                    0.0
                } else {
                    100.0 - used
                },
                reset,
                now,
            );
            bucket.duration = duration;
            Some(bucket)
        })();
        if let Some(bucket) = parsed {
            buckets.push(bucket);
        } else {
            incomplete = true;
        }
    }
    if buckets.is_empty() {
        return Err("No valid usage meter");
    }
    let freshness = if incomplete {
        Freshness::Unavailable
    } else if buckets.iter().any(|b| b.freshness == Freshness::Stale) {
        Freshness::Stale
    } else {
        Freshness::Fresh
    };
    Ok(Observation {
        buckets,
        freshness,
        observed_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::UNIX_EPOCH;
    #[test]
    fn maps_three_meters_and_rate_limit() {
        let value = json!({"usage":{"rolling":{"percent":10,"status":"ok","resetsAt":"2030-01-01T00:00:00Z"},"weekly":{"percent":20,"status":"ok","resetsAt":"2030-01-01T00:00:00Z"},"monthly":{"percent":2,"status":"rate-limited","resetsAt":"2030-01-01T00:00:00Z"}}});
        let obs = normalize_usage(&value, UNIX_EPOCH).unwrap();
        assert_eq!(obs.buckets.len(), 3);
        assert_eq!(obs.buckets[0].remaining_percent, Some(90.0));
        assert_eq!(obs.buckets[2].remaining_percent, Some(0.0));
    }
    #[test]
    fn partial_usage_preserves_exhausted_monthly_without_claiming_completeness() {
        let value = json!({"usage":{"rolling":{"percent":"bad"},"monthly":{"percent":2,"status":"rate-limited","resetsAt":"2030-01-01T00:00:00Z"}}});
        let obs = normalize_usage(&value, UNIX_EPOCH).unwrap();
        assert_eq!(obs.freshness, Freshness::Unavailable);
        assert_eq!(obs.buckets.len(), 1);
        assert_eq!(obs.buckets[0].remaining_percent, Some(0.0));
        assert!(normalize_usage(&json!({"usage":{"monthly":{"percent":-1}}}), UNIX_EPOCH).is_err());
    }
    #[test]
    fn missing_entitlement_is_not_quota() {
        assert!(normalize_usage(&json!({}), UNIX_EPOCH).is_err());
    }
}

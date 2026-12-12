use crate::quota::{Freshness, Observation, Window};
use serde_json::Value;
use std::time::SystemTime;

pub struct Balance {
    pub observation: Observation,
    #[allow(dead_code)] // Retain the source amounts alongside the normalized observation.
    pub included_amounts: Option<(f64, f64)>,
}
pub fn normalize_balance(value: &Value, now: SystemTime) -> Result<Balance, &'static str> {
    let mut buckets = Vec::new();
    let mut amounts = None;
    let mut incomplete = false;
    let included = value
        .get("included")
        .and_then(Value::as_object)
        .ok_or("Missing included balance")?;
    if included.contains_key("balance_usd") || included.contains_key("allowance_usd") {
        if included.contains_key("session") || included.contains_key("weekly") {
            return Err("Conflicting schemas");
        }
        let balance = included
            .get("balance_usd")
            .and_then(Value::as_f64)
            .ok_or("Missing balance")?;
        let allowance = included
            .get("allowance_usd")
            .and_then(Value::as_f64)
            .ok_or("Missing allowance")?;
        if !balance.is_finite()
            || !allowance.is_finite()
            || balance < 0.0
            || allowance < 0.0
            || balance > allowance
        {
            return Err("Invalid amounts");
        }
        let reset = included
            .get("period")
            .and_then(|v| v.get("until"))
            .and_then(crate::hosted::timestamp)
            .ok_or("Missing reset")?;
        buckets.push(crate::hosted::bucket(
            "monthly",
            Window::Monthly,
            if allowance == 0.0 {
                0.0
            } else {
                balance / allowance * 100.0
            },
            reset,
            now,
        ));
        amounts = Some((balance, allowance));
    } else {
        for (name, window, duration) in [
            (
                "session",
                Window::FiveHour,
                Some(std::time::Duration::from_secs(5 * 3600)),
            ),
            (
                "weekly",
                Window::Weekly,
                Some(std::time::Duration::from_secs(7 * 86400)),
            ),
        ] {
            let parsed = (|| {
                let meter = included.get(name)?;
                let percentage = meter.get("remaining_percent")?.as_f64()?;
                if !percentage.is_finite() || !(0.0..=100.0).contains(&percentage) {
                    return None;
                }
                let reset = meter.get("resets_at").and_then(crate::hosted::timestamp)?;
                let mut bucket = crate::hosted::bucket(name, window, percentage, reset, now);
                bucket.duration = duration;
                Some(bucket)
            })();
            if let Some(bucket) = parsed {
                buckets.push(bucket);
            } else {
                incomplete = true;
            }
        }
    }
    if buckets.is_empty() {
        return Err("No valid included meter");
    }
    let freshness = if incomplete {
        Freshness::Unavailable
    } else if buckets.iter().any(|b| b.freshness == Freshness::Stale) {
        Freshness::Stale
    } else {
        Freshness::Fresh
    };
    Ok(Balance {
        observation: Observation {
            buckets,
            freshness,
            observed_at: now,
        },
        included_amounts: amounts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, UNIX_EPOCH};
    #[test]
    fn legacy_windows_are_independent() {
        let result = normalize_balance(&json!({"included":{"session":{"remaining_percent":40,"resets_at":"2030-01-01T00:00:00Z"},"weekly":{"remaining_percent":30,"resets_at":"2030-01-02T00:00:00Z"}}}),UNIX_EPOCH).unwrap();
        assert_eq!(result.observation.buckets.len(), 2);
        assert_eq!(result.observation.buckets[0].remaining_percent, Some(40.0));
        assert_eq!(result.observation.buckets[1].remaining_percent, Some(30.0));
    }
    #[test]
    fn partial_legacy_preserves_exhausted_weekly_without_claiming_completeness() {
        let result = normalize_balance(&json!({"included":{"weekly":{"remaining_percent":0,"resets_at":"2030-01-02T00:00:00Z"}}}),UNIX_EPOCH).unwrap();
        assert_eq!(result.observation.freshness, Freshness::Unavailable);
        assert_eq!(result.observation.buckets.len(), 1);
        assert_eq!(result.observation.buckets[0].remaining_percent, Some(0.0));
        assert!(
            normalize_balance(
                &json!({"included":{"weekly":{"remaining_percent":-1}}}),
                UNIX_EPOCH
            )
            .is_err()
        );
    }
    #[test]
    fn current_balance_retains_amounts_and_excludes_purchased() {
        let result = normalize_balance(&json!({"included":{"balance_usd":5.0,"allowance_usd":10.0,"period":{"until":"2030-01-01T00:00:00Z"}},"purchased":{"balance_usd":100.0}}), UNIX_EPOCH).unwrap();
        assert_eq!(result.observation.buckets[0].remaining_percent, Some(50.0));
        assert_eq!(result.included_amounts, Some((5.0, 10.0)));
    }
    #[test]
    fn zero_allowance_is_exhausted_and_invalid_balance_rejected() {
        let now = UNIX_EPOCH + Duration::from_secs(10);
        let result = normalize_balance(&json!({"included":{"balance_usd":0,"allowance_usd":0,"period":{"until":"2030-01-01T00:00:00Z"}}}),now).unwrap();
        assert_eq!(result.observation.buckets[0].remaining_percent, Some(0.0));
        assert!(
            normalize_balance(
                &json!({"included":{"balance_usd":2,"allowance_usd":1}}),
                now
            )
            .is_err()
        );
    }
}

use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::sync::watch;

/// Opaque, non-secret connection and group labels, established by an adapter after identity verification.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct QuotaAccountKey {
    pub provider: String,
    pub account: String,
    pub workspace: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Account,
    #[allow(dead_code)] // Reserved for model-scoped provider quotas.
    Models(Vec<String>),
    /// Limits only the models of one family, such as `opus`.
    Family(String),
    #[allow(dead_code)] // Reserved for API-scoped provider quotas.
    Api,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Units {
    Percent,
    #[allow(dead_code)] // Preserve unsupported units without treating them as percentages.
    Other(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    FiveHour,
    Weekly,
    Monthly,
    /// A money budget, which has no time allowance.
    Budget,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    Unavailable,
    Inapplicable,
}
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaBucket {
    pub id: String,
    pub scope: Scope,
    pub window: Window,
    pub duration: Option<Duration>,
    pub units: Units,
    pub remaining_percent: Option<f64>,
    pub observed_at: SystemTime,
    pub reset_at: Option<SystemTime>,
    pub freshness: Freshness,
}
#[derive(Clone, Debug)]
pub struct QuotaSnapshot {
    pub account: QuotaAccountKey,
    pub generation: u64,
    pub buckets: Vec<QuotaBucket>,
    pub freshness: Freshness,
    pub blocks: Vec<HardBlock>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardBlock {
    pub bucket_id: Option<String>,
    pub until: SystemTime,
    /// Whether the provider gave `until`. Otherwise it is only when to try again.
    pub until_known: bool,
    pub recorded_at: SystemTime,
}
#[derive(Clone, Debug)]
pub struct Observation {
    pub buckets: Vec<QuotaBucket>,
    pub freshness: Freshness,
    pub observed_at: SystemTime,
}
impl Observation {
    pub fn age(&mut self, now: SystemTime) {
        if matches!(self.freshness, Freshness::Fresh | Freshness::Inapplicable)
            && now.duration_since(self.observed_at).unwrap_or_default() > Duration::from_secs(120)
        {
            self.freshness = Freshness::Stale;
        }
        for bucket in &mut self.buckets {
            if bucket.freshness == Freshness::Fresh
                && (now.duration_since(bucket.observed_at).unwrap_or_default()
                    > Duration::from_secs(120)
                    || bucket.reset_at.is_some_and(|t| t <= now))
            {
                bucket.freshness = Freshness::Stale;
            }
        }
        if self.freshness == Freshness::Fresh
            && self.buckets.iter().any(|b| b.freshness == Freshness::Stale)
        {
            self.freshness = Freshness::Stale;
        }
    }
}
#[derive(Clone, Debug)]
pub struct ReadError {
    pub retry_at: Option<SystemTime>,
}

pub fn classify_window(duration: Option<Duration>, billing_cycle: bool) -> Window {
    if billing_cycle {
        Window::Monthly
    } else if duration == Some(Duration::from_secs(300 * 60)) {
        Window::FiveHour
    } else if duration == Some(Duration::from_secs(10080 * 60)) {
        Window::Weekly
    } else {
        Window::Unknown
    }
}

struct Entry {
    generation: u64,
    retired: bool,
    changed_at: SystemTime,
    observation: Option<Observation>,
    last_attempt: Option<SystemTime>,
    backoff: Option<SystemTime>,
    running: bool,
    blocks: Vec<HardBlock>,
    signal: watch::Sender<u64>,
}
impl Entry {
    fn new(generation: u64, changed_at: SystemTime) -> Self {
        let (signal, _) = watch::channel(0);
        Self {
            generation,
            retired: false,
            changed_at,
            observation: None,
            last_attempt: None,
            backoff: None,
            running: false,
            blocks: Vec::new(),
            signal,
        }
    }
    fn snapshot(&self, account: QuotaAccountKey, now: SystemTime) -> QuotaSnapshot {
        let mut observation = self.observation.clone().unwrap_or(Observation {
            buckets: Vec::new(),
            freshness: Freshness::Unavailable,
            observed_at: now,
        });
        observation.age(now);
        QuotaSnapshot {
            account,
            generation: self.generation,
            buckets: observation.buckets,
            freshness: observation.freshness,
            blocks: self
                .blocks
                .iter()
                .filter(|b| b.until > now)
                .cloned()
                .collect(),
        }
    }
}
#[derive(Clone, Default)]
pub struct QuotaCache {
    entries: Arc<Mutex<HashMap<QuotaAccountKey, Entry>>>,
}
impl QuotaCache {
    /// Return the current view only for the exact active identity generation.
    pub fn snapshot(
        &self,
        account: &QuotaAccountKey,
        generation: u64,
        now: SystemTime,
    ) -> Option<QuotaSnapshot> {
        let entries = self.entries.lock().unwrap();
        let entry = entries.get(account)?;
        (entry.generation == generation && !entry.retired)
            .then(|| entry.snapshot(account.clone(), now))
    }

    /// Advance only to a strictly newer verified generation. Returns false for
    /// stale or duplicate changes, including attempts to reopen a retired key.
    pub fn invalidate(&self, account: &QuotaAccountKey, generation: u64, now: SystemTime) -> bool {
        let mut entries = self.entries.lock().unwrap();
        if entries
            .get(account)
            .is_some_and(|entry| generation <= entry.generation)
        {
            return false;
        }
        entries.insert(account.clone(), Entry::new(generation, now));
        true
    }

    /// Retire an obsolete key before switching workspace or account. The
    /// tombstone prevents ordinary reads and blocks from recreating it; only
    /// explicit invalidation with a strictly higher verified generation can
    /// make the same key active again.
    pub fn retire(&self, account: &QuotaAccountKey, generation: u64, now: SystemTime) -> bool {
        let mut entries = self.entries.lock().unwrap();
        if entries.get(account).is_some_and(|entry| {
            generation < entry.generation || (generation == entry.generation && entry.retired)
        }) {
            return false;
        }
        let mut tombstone = Entry::new(generation, now);
        tombstone.retired = true;
        entries.insert(account.clone(), tombstone);
        true
    }
    pub fn block(
        &self,
        account: &QuotaAccountKey,
        generation: u64,
        bucket_id: Option<String>,
        retry_at: Option<SystemTime>,
        now: SystemTime,
    ) {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries
            .entry(account.clone())
            .or_insert_with(|| Entry::new(generation, now));
        if entry.generation != generation || entry.retired {
            return;
        }
        let until = retry_at.unwrap_or(now + Duration::from_secs(60));
        if let Some(block) = entry.blocks.iter_mut().find(|b| b.bucket_id == bucket_id) {
            if until >= block.until {
                block.until = until;
                block.until_known = retry_at.is_some();
            }
            block.recorded_at = now;
        } else {
            entry.blocks.push(HardBlock {
                bucket_id,
                until,
                until_known: retry_at.is_some(),
                recorded_at: now,
            });
        }
    }
    /// The callback owns its read; it must not expose credentials in observations or errors.
    pub async fn get_or_refresh<F, Fut, C>(
        &self,
        account: QuotaAccountKey,
        generation: u64,
        now: SystemTime,
        minimum_interval: Duration,
        clock: C,
        fetch: F,
    ) -> QuotaSnapshot
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Observation, ReadError>> + Send + 'static,
        C: Fn() -> SystemTime + Send + 'static,
    {
        let mut wait = {
            let mut entries = self.entries.lock().unwrap();
            let entry = entries
                .entry(account.clone())
                .or_insert_with(|| Entry::new(generation, now - Duration::from_nanos(1)));
            if entry.generation != generation || entry.retired {
                return Entry::new(generation, now).snapshot(account, now);
            }
            let signal = entry.signal.subscribe();
            let ready = entry.backoff.is_none_or(|t| now >= t)
                && entry.last_attempt.is_none_or(|t| {
                    now.duration_since(t).unwrap_or_default()
                        >= minimum_interval.max(Duration::from_secs(30))
                });
            if !entry.running && ready {
                entry.running = true;
                entry.last_attempt = Some(now);
                let entries = self.entries.clone();
                let key = account.clone();
                let token = entry.signal.clone();
                tokio::spawn(async move {
                    let result = fetch().await;
                    let completed_at = clock();
                    let mut entries = entries.lock().unwrap();
                    if let Some(entry) = entries.get_mut(&key)
                        && entry.generation == generation
                        && !entry.retired
                        && entry.signal.same_channel(&token)
                    {
                        entry.running = false;
                        match result {
                            Ok(mut observation) => {
                                // A reading made before an identity change cannot authorize this generation.
                                observation.buckets.retain(|b| {
                                    b.observed_at > entry.changed_at
                                        && b.observed_at <= completed_at
                                });
                                if observation.observed_at <= entry.changed_at
                                    || observation.observed_at > completed_at
                                {
                                    observation.buckets.clear();
                                }
                                if observation.observed_at <= entry.changed_at
                                    || observation.observed_at > completed_at
                                    || (observation.buckets.is_empty()
                                        && observation.freshness != Freshness::Inapplicable)
                                {
                                    observation.freshness = Freshness::Unavailable;
                                }
                                for bucket in &observation.buckets {
                                    if bucket.freshness == Freshness::Fresh
                                        && bucket.remaining_percent.is_some_and(|p| p > 0.0)
                                        && bucket.reset_at.is_none_or(|t| t > completed_at)
                                        && completed_at
                                            .duration_since(bucket.observed_at)
                                            .unwrap_or_default()
                                            <= Duration::from_secs(120)
                                    {
                                        entry.blocks.retain(|block| {
                                            block.bucket_id.as_ref() != Some(&bucket.id)
                                                || bucket.observed_at <= block.recorded_at
                                        });
                                    }
                                }
                                entry.observation = Some(observation);
                                entry.backoff = None;
                            }
                            Err(error) => {
                                // Preserve the last meters for diagnostics, but a failed
                                // refresh cannot authorize another included-only request.
                                if let Some(old) = &mut entry.observation {
                                    old.age(completed_at);
                                    if old.freshness == Freshness::Fresh {
                                        old.freshness = Freshness::Unavailable;
                                    }
                                }
                                entry.backoff = error.retry_at;
                            }
                        }
                        entry.signal.send_modify(|n| *n += 1);
                    }
                });
            }
            if entry.running { Some(signal) } else { None }
        };
        if let Some(signal) = &mut wait {
            let _ = tokio::time::timeout(Duration::from_millis(500), signal.changed()).await;
        }
        let entries = self.entries.lock().unwrap();
        entries
            .get(&account)
            .filter(|e| e.generation == generation && !e.retired)
            .map(|e| e.snapshot(account.clone(), now))
            .unwrap_or_else(|| Entry::new(generation, now).snapshot(account, now))
    }
}
#[cfg(test)]
mod quota_cache {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn duration_classification_and_precision() {
        assert_eq!(
            classify_window(Some(Duration::from_secs(300 * 60)), false),
            Window::FiveHour
        );
        assert_eq!(
            classify_window(Some(Duration::from_secs(10080 * 60)), false),
            Window::Weekly
        );
        assert_eq!(classify_window(None, true), Window::Monthly);
        assert_eq!(
            classify_window(Some(Duration::from_secs(60)), false),
            Window::Unknown
        );
        let bucket = sample_bucket();
        assert_eq!(bucket.remaining_percent, Some(12.345));
    }

    fn sample_bucket() -> QuotaBucket {
        QuotaBucket {
            id: "one".into(),
            scope: Scope::Account,
            window: Window::FiveHour,
            duration: Some(Duration::from_secs(18000)),
            units: Units::Percent,
            remaining_percent: Some(12.345),
            observed_at: UNIX_EPOCH + Duration::from_secs(100),
            reset_at: None,
            freshness: Freshness::Fresh,
        }
    }
    fn key() -> QuotaAccountKey {
        QuotaAccountKey {
            provider: "p".into(),
            account: "a".into(),
            workspace: Some("w".into()),
        }
    }
    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }
    fn reading() -> Observation {
        Observation {
            buckets: vec![sample_bucket()],
            freshness: Freshness::Fresh,
            observed_at: at(100),
        }
    }

    #[tokio::test]
    async fn passive_snapshot_requires_active_exact_identity_and_ages() {
        let cache = QuotaCache::default();
        let account = key();
        assert!(cache.snapshot(&account, 1, at(100)).is_none());
        cache
            .get_or_refresh(
                account.clone(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async { Ok(reading()) },
            )
            .await;
        assert_eq!(
            cache.snapshot(&account, 1, at(100)).unwrap().freshness,
            Freshness::Fresh
        );
        assert_eq!(
            cache.snapshot(&account, 1, at(221)).unwrap().freshness,
            Freshness::Stale
        );
        assert!(cache.snapshot(&account, 2, at(100)).is_none());
        let mut other = account.clone();
        other.workspace = Some("other".into());
        assert!(cache.snapshot(&other, 1, at(100)).is_none());
        assert!(cache.retire(&account, 1, at(101)));
        assert!(cache.snapshot(&account, 1, at(101)).is_none());
    }

    #[tokio::test]
    async fn stale_and_reset_never_imply_refill() {
        let cache = QuotaCache::default();
        let first = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async { Ok(reading()) },
            )
            .await;
        assert_eq!(first.buckets[0].freshness, Freshness::Fresh);
        let stale = cache
            .get_or_refresh(
                key(),
                1,
                at(221),
                Duration::ZERO,
                || at(221),
                || async { Err(ReadError { retry_at: None }) },
            )
            .await;
        assert_eq!(stale.buckets[0].freshness, Freshness::Stale);
        assert_eq!(stale.buckets[0].remaining_percent, Some(12.345));
    }

    #[tokio::test]
    async fn failed_refresh_cannot_authorize_included_use() {
        let cache = QuotaCache::default();
        cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async { Ok(reading()) },
            )
            .await;
        let failed = cache
            .get_or_refresh(
                key(),
                1,
                at(131),
                Duration::ZERO,
                || at(131),
                || async { Err(ReadError { retry_at: None }) },
            )
            .await;
        assert_eq!(failed.freshness, Freshness::Unavailable);
    }

    #[tokio::test]
    async fn concurrent_reads_share_one_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = QuotaCache::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let c1 = cache.clone();
        let n1 = calls.clone();
        let first = tokio::spawn(async move {
            c1.get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                move || async move {
                    n1.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok(reading())
                },
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let second = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async { panic!("duplicate read") },
            )
            .await;
        assert_eq!(first.await.unwrap().freshness, Freshness::Fresh);
        assert_eq!(second.freshness, Freshness::Fresh);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn generation_change_rejects_late_read() {
        let cache = QuotaCache::default();
        let clone = cache.clone();
        let task = tokio::spawn(async move {
            clone
                .get_or_refresh(
                    key(),
                    1,
                    at(100),
                    Duration::ZERO,
                    || at(101),
                    || async {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(reading())
                    },
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        cache.invalidate(&key(), 2, at(101));
        task.await.unwrap();
        let snapshot = cache
            .get_or_refresh(
                key(),
                2,
                at(101),
                Duration::ZERO,
                || at(101),
                || async { Ok(reading()) },
            )
            .await;
        assert!(snapshot.buckets.is_empty());
        assert_ne!(snapshot.freshness, Freshness::Fresh);
    }

    #[tokio::test]
    async fn block_persists_until_fresh_matching_evidence_or_deadline() {
        let cache = QuotaCache::default();
        cache.block(&key(), 1, Some("one".into()), Some(at(200)), at(90));
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async {
                    let mut r = reading();
                    r.buckets[0].remaining_percent = Some(0.0);
                    Ok(r)
                },
            )
            .await;
        assert_eq!(snapshot.blocks.len(), 1);
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(131),
                Duration::ZERO,
                || at(131),
                || async {
                    let mut r = reading();
                    r.buckets[0].observed_at = at(131);
                    r.observed_at = at(131);
                    Ok(r)
                },
            )
            .await;
        assert!(snapshot.blocks.is_empty());
    }

    #[tokio::test]
    async fn backoff_and_poll_interval_prevent_reads() {
        let cache = QuotaCache::default();
        let _ = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async {
                    Err(ReadError {
                        retry_at: Some(at(200)),
                    })
                },
            )
            .await;
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(150),
                Duration::ZERO,
                || at(150),
                || async { panic!("backoff ignored") },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Unavailable);
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(200),
                Duration::ZERO,
                || at(200),
                || async {
                    let mut r = reading();
                    r.observed_at = at(200);
                    r.buckets[0].observed_at = at(200);
                    Ok(r)
                },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Fresh);
        let _ = cache
            .get_or_refresh(
                key(),
                1,
                at(210),
                Duration::ZERO,
                || at(210),
                || async { panic!("poll interval ignored") },
            )
            .await;
    }

    #[tokio::test]
    async fn wrong_generation_is_never_returned() {
        let cache = QuotaCache::default();
        cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async { Ok(reading()) },
            )
            .await;
        let snapshot = cache
            .get_or_refresh(
                key(),
                2,
                at(101),
                Duration::ZERO,
                || at(101),
                || async { panic!("unexpected fetch") },
            )
            .await;
        assert_eq!(snapshot.generation, 2);
        assert_eq!(snapshot.freshness, Freshness::Unavailable);
        assert!(snapshot.buckets.is_empty());
    }

    #[tokio::test]
    async fn reset_marks_reading_stale() {
        let cache = QuotaCache::default();
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async {
                    let mut r = reading();
                    r.buckets[0].reset_at = Some(at(100));
                    Ok(r)
                },
            )
            .await;
        assert_eq!(snapshot.buckets[0].freshness, Freshness::Stale);
    }

    #[tokio::test]
    async fn timed_out_refresh_finishes_in_background() {
        let cache = QuotaCache::default();
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async {
                    tokio::time::sleep(Duration::from_millis(550)).await;
                    Ok(reading())
                },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Unavailable);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(101),
                Duration::ZERO,
                || at(101),
                || async { panic!("poll interval ignored") },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Fresh);
    }

    #[tokio::test]
    async fn inapplicability_is_explicit_and_expires() {
        let cache = QuotaCache::default();
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(100),
                Duration::ZERO,
                || at(100),
                || async {
                    Ok(Observation {
                        buckets: vec![],
                        freshness: Freshness::Inapplicable,
                        observed_at: at(100),
                    })
                },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Inapplicable);
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(221),
                Duration::ZERO,
                || at(221),
                || async { Err(ReadError { retry_at: None }) },
            )
            .await;
        assert_eq!(snapshot.freshness, Freshness::Stale);
    }
    #[tokio::test]
    async fn reading_older_than_exhaustion_cannot_clear_block() {
        let cache = QuotaCache::default();
        cache.invalidate(&key(), 1, at(90));
        cache.block(&key(), 1, Some("one".into()), Some(at(200)), at(110));
        let snapshot = cache
            .get_or_refresh(
                key(),
                1,
                at(131),
                Duration::ZERO,
                || at(131),
                || async {
                    let mut r = reading();
                    r.observed_at = at(131);
                    r.buckets[0].observed_at = at(105);
                    Ok(r)
                },
            )
            .await;
        assert_eq!(snapshot.blocks.len(), 1);
    }
    #[tokio::test]
    async fn stale_or_duplicate_invalidation_cannot_reopen_old_generation() {
        let cache = QuotaCache::default();
        assert!(cache.invalidate(&key(), 3, at(100)));
        assert!(!cache.invalidate(&key(), 2, at(101)));
        assert!(!cache.invalidate(&key(), 3, at(102)));
        let old = cache
            .get_or_refresh(
                key(),
                2,
                at(103),
                Duration::ZERO,
                || at(103),
                || async { panic!("obsolete generation fetched") },
            )
            .await;
        assert_eq!(old.freshness, Freshness::Unavailable);
        let current = cache
            .get_or_refresh(
                key(),
                3,
                at(103),
                Duration::ZERO,
                || at(103),
                || async {
                    let mut r = reading();
                    r.observed_at = at(103);
                    r.buckets[0].observed_at = at(103);
                    Ok(r)
                },
            )
            .await;
        assert_eq!(current.freshness, Freshness::Fresh);
    }

    #[tokio::test]
    async fn retired_workspace_cannot_recreate_or_publish_observations() {
        let cache = QuotaCache::default();
        let clone = cache.clone();
        let task = tokio::spawn(async move {
            clone
                .get_or_refresh(
                    key(),
                    1,
                    at(100),
                    Duration::ZERO,
                    || at(102),
                    || async {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(reading())
                    },
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(cache.retire(&key(), 1, at(101)));
        assert!(!cache.invalidate(&key(), 1, at(102)));
        let mut new_key = key();
        new_key.workspace = Some("new".into());
        assert!(cache.invalidate(&new_key, 2, at(101)));
        assert_eq!(task.await.unwrap().freshness, Freshness::Unavailable);
        let old = cache
            .get_or_refresh(
                key(),
                1,
                at(103),
                Duration::ZERO,
                || at(103),
                || async { panic!("retired key fetched") },
            )
            .await;
        assert_eq!(old.freshness, Freshness::Unavailable);
        assert!(old.buckets.is_empty());
        assert!(cache.invalidate(&key(), 3, at(104)));
    }
}

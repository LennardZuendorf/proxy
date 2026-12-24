use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

const LEASE: u64 = 10 * 60;
const RETENTION: u64 = 30 * 24 * 60 * 60;
/// How often an observed target that stays the same is written again, so that a
/// session in use does not expire.
const REFRESH: u64 = 60 * 60;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    pub namespace: String,
    pub session: String,
    /// Set for implicit sessions, which bind once per route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}
impl SessionKey {
    pub fn new(namespace: impl Into<String>, session: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            session: session.into(),
            route: None,
        }
    }
    pub fn on_route(mut self, route: &str) -> Self {
        self.route = Some(route.into());
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionState {
    New,
    Continue,
    /// The client sends only a session ID, so a missing binding is created.
    Implicit,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identity {
    pub key: SessionKey,
    pub state: SessionState,
}

/// All fields must be non-secret routing metadata. `account` must be a non-secret
/// opaque generation identifier, never a provider account ID or credential.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub connection: String,
    pub account: String,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}
impl Target {
    pub fn new(
        connection: &str,
        account: &str,
        model: &str,
        effort: &str,
        mode: &str,
        alias: &str,
    ) -> Self {
        Self {
            connection: connection.into(),
            account: account.into(),
            model: model.into(),
            effort: effort.into(),
            mode: mode.into(),
            alias: alias.into(),
            protocol: None,
        }
    }
}
fn held() -> bool {
    true
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub target: Target,
    /// False when the target only answered last on a route in `default` mode,
    /// which does not hold its sessions.
    #[serde(default = "held")]
    pub held: bool,
    pub committed: bool,
    pub last_activity: u64,
    pub lease_until: u64,
    pub reservations: Vec<Reservation>,
}
impl Binding {
    /// Whether the session may go on with this target under its current account.
    pub fn covers(&self, target: &Target) -> bool {
        let old = &self.target;
        old.connection == target.connection
            && old.model == target.model
            && old.effort == target.effort
            && (old.account == target.account
                // Without a profile, a native account is known only by its connection.
                || old.account == target.connection)
    }
    /// Whether a held session may go on as this target: the same one, or the same one
    /// now that its account is known.
    fn stays(&self, target: &Target) -> bool {
        let mut old = self.target.clone();
        if old.account == target.connection {
            old.account.clone_from(&target.account);
        }
        old == *target
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    pub bucket: String,
    pub allowance: f64,
    pub reset_at: Option<u64>,
}
#[derive(Debug)]
pub enum RouteError {
    Recovery,
    ChangedRoute,
    Unavailable,
    Persistence(#[allow(dead_code)] io::Error),
}
impl From<io::Error> for RouteError {
    fn from(value: io::Error) -> Self {
        Self::Persistence(value)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    entries: Vec<(SessionKey, Binding)>,
    #[serde(skip)]
    active: HashSet<SessionKey>,
    #[serde(skip)]
    holding: HashSet<SessionKey>,
}
pub struct SessionRoutes {
    path: PathBuf,
    state: Mutex<State>,
    gates: Mutex<HashMap<SessionKey, Weak<tokio::sync::Mutex<()>>>>,
}
pub struct StartGuard<'a> {
    routes: &'a SessionRoutes,
    key: SessionKey,
    _permit: tokio::sync::OwnedMutexGuard<()>,
}
impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.routes.state.lock().unwrap();
        state.active.remove(&self.key);
        state.holding.remove(&self.key);
    }
}
/// A selector receives counts by opaque account generation. It returns a target
/// and its quota bucket reset time. No inference is performed under the lock.
pub type Counts = HashMap<(String, String), f64>;
impl SessionRoutes {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let state = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e),
        };
        let mut keys = HashSet::new();
        if state.entries.iter().any(|(key, binding)| {
            !keys.insert(key)
                || binding
                    .reservations
                    .iter()
                    .any(|r| !r.allowance.is_finite() || r.allowance < 0.0)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid persisted session routes",
            ));
        }
        Ok(Self {
            path,
            state: Mutex::new(state),
            gates: Mutex::new(HashMap::new()),
        })
    }
    /// Open and durably discard bindings that have exceeded retention.
    pub fn open_at(path: PathBuf, now: u64) -> io::Result<Self> {
        let routes = Self::open(path)?;
        {
            let mut state = routes.state.lock().unwrap();
            let mut next = state.clone();
            next.entries
                .retain(|(_, b)| now.saturating_sub(b.last_activity) < RETENTION);
            if next.entries.len() != state.entries.len() {
                routes.save(&next)?;
                *state = next;
            }
        }
        Ok(routes)
    }
    /// Hold this guard until the binding is committed: through the first dispatch
    /// and its commit or definitive failure. A committed binding needs no guard.
    pub async fn acquire_start(&self, key: &SessionKey) -> StartGuard<'_> {
        let gate = {
            let mut gates = self.gates.lock().unwrap();
            gates.retain(|_, gate| gate.strong_count() > 0);
            if let Some(gate) = gates.get(key).and_then(Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(tokio::sync::Mutex::new(()));
                gates.insert(key.clone(), Arc::downgrade(&gate));
                gate
            }
        };
        let permit = gate.lock_owned().await;
        self.state.lock().unwrap().holding.insert(key.clone());
        StartGuard {
            routes: self,
            key: key.clone(),
            _permit: permit,
        }
    }
    #[cfg(test)]
    pub fn get(&self, key: &SessionKey) -> Option<Binding> {
        self.state
            .lock()
            .unwrap()
            .entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, b)| b.clone())
    }
    /// Return only retained bindings, keeping in-flight sessions visible.
    pub fn list_at(&self, now: u64) -> Vec<(SessionKey, Binding)> {
        let state = self.state.lock().unwrap();
        state
            .entries
            .iter()
            .filter(|(k, b)| Self::retained(&state, k, b, now))
            .cloned()
            .collect()
    }
    pub fn get_at(&self, key: &SessionKey, now: u64) -> Option<Binding> {
        let state = self.state.lock().unwrap();
        state
            .entries
            .iter()
            .find(|(k, b)| k == key && Self::retained(&state, k, b, now))
            .map(|(_, b)| b.clone())
    }
    fn retained(state: &State, key: &SessionKey, binding: &Binding, now: u64) -> bool {
        state.active.contains(key) || now.saturating_sub(binding.last_activity) < RETENTION
    }
    /// Release the quota reservation after a definitive rejection. Keep the
    /// provisional target so the client can recover on the same route.
    pub fn release_failed_start_reservations(&self, key: &SessionKey) -> Result<(), RouteError> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        let binding = &mut next
            .entries
            .iter_mut()
            .find(|(k, _)| k == key)
            .ok_or(RouteError::Recovery)?
            .1;
        if binding.committed {
            return Err(RouteError::ChangedRoute);
        }
        binding.reservations.clear();
        binding.lease_until = 0;
        self.save(&next)?;
        *state = next;
        Ok(())
    }
    fn save(&self, state: &State) -> io::Result<()> {
        let parent = self.path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut file, state).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
    fn counts(state: &State, now: u64, excluded: Option<&SessionKey>) -> Counts {
        let mut counts = Counts::new();
        for (key, b) in &state.entries {
            if excluded == Some(key)
                || !Self::retained(state, key, b, now)
                || (b.lease_until <= now && !state.active.contains(key))
            {
                continue;
            }
            for reservation in &b.reservations {
                if reservation.reset_at.is_some_and(|t| t <= now) {
                    continue;
                }
                *counts
                    .entry((b.target.account.clone(), reservation.bucket.clone()))
                    .or_default() += reservation.allowance;
            }
        }
        counts
    }
    pub fn preview<T>(&self, now: u64, choose: impl FnOnce(&Counts) -> T) -> T {
        let state = self.state.lock().unwrap();
        choose(&Self::counts(&state, now, None))
    }
    /// The chooser validates the old target and supplies current bucket grants. It may
    /// choose another target than an observed one, but not than a held one.
    /// It runs under the selection lock and must not perform inference.
    pub fn begin_or_resume(
        &self,
        key: &SessionKey,
        alias: &str,
        mode: &str,
        continuation: bool,
        now: u64,
        choose: impl FnOnce(&Counts, Option<&Binding>) -> Option<(Target, Vec<Reservation>)>,
    ) -> Result<Binding, RouteError> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        let active = next.active.clone();
        next.entries.retain(|(k, b)| {
            (active.contains(k) && k != key) || now.saturating_sub(b.last_activity) < RETENTION
        });
        let pos = next.entries.iter().position(|(k, _)| k == key);
        if continuation && pos.is_none() {
            return Err(RouteError::Recovery);
        }
        // An observed target of another route says nothing about this one.
        let old = pos
            .map(|i| &next.entries[i].1)
            .filter(|b| b.held || b.target.alias == alias);
        if old.is_some_and(|b| b.target.alias != alias || (b.held && b.target.mode != mode)) {
            return Err(RouteError::ChangedRoute);
        }
        let (target, reservations) =
            choose(&Self::counts(&next, now, Some(key)), old).ok_or(RouteError::Unavailable)?;
        if target.alias != alias
            || target.mode != mode
            || old.is_some_and(|b| b.held && !b.stays(&target))
        {
            return Err(RouteError::ChangedRoute);
        }
        if reservations
            .iter()
            .any(|r| !r.allowance.is_finite() || r.allowance < 0.0)
        {
            return Err(RouteError::Unavailable);
        }
        let binding = Binding {
            committed: old.is_some_and(|b| b.committed && b.covers(&target)),
            target,
            held: true,
            last_activity: now,
            lease_until: now.saturating_add(LEASE),
            reservations,
        };
        if let Some(i) = pos {
            next.entries[i].1 = binding.clone();
        } else {
            next.entries.push((key.clone(), binding.clone()));
        }
        self.save(&next)?;
        if next.holding.contains(key) {
            next.active.insert(key.clone());
        }
        *state = next;
        Ok(binding)
    }
    /// Remember the target that answered without holding the session to it. A held
    /// binding stays as it is, so this needs no `acquire_start`.
    pub fn observe(&self, key: &SessionKey, target: Target, now: u64) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let known = state
            .entries
            .iter()
            .find(|(k, b)| k == key && Self::retained(&state, k, b, now));
        if known.is_some_and(|(_, b)| {
            b.held || (b.target == target && now.saturating_sub(b.last_activity) < REFRESH)
        }) {
            return Ok(());
        }
        let mut next = state.clone();
        next.entries
            .retain(|(k, b)| k != key && Self::retained(&state, k, b, now));
        let binding = Binding {
            target,
            held: false,
            committed: true,
            last_activity: now,
            lease_until: 0,
            reservations: vec![],
        };
        next.entries.push((key.clone(), binding));
        self.save(&next)?;
        *state = next;
        Ok(())
    }
    /// Drop an entry that the session can no longer use, if it still has this
    /// target. Hold the start guard.
    pub fn forget(&self, key: &SessionKey, target: &Target) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        next.entries
            .retain(|(k, b)| k != key || b.target != *target);
        if next.entries.len() != state.entries.len() {
            self.save(&next)?;
            *state = next;
        }
        Ok(())
    }
    pub fn commit(&self, key: &SessionKey, now: u64) -> Result<Binding, RouteError> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        let b = &mut next
            .entries
            .iter_mut()
            .find(|(k, _)| k == key)
            .ok_or(RouteError::Recovery)?
            .1;
        b.committed = true;
        b.last_activity = now;
        b.lease_until = now.saturating_add(LEASE);
        let result = b.clone();
        self.save(&next)?;
        *state = next;
        Ok(result)
    }
    /// Call only after a definitive rejection before any response is exposed.
    pub fn replace_failed_start(
        &self,
        key: &SessionKey,
        now: u64,
        choose: impl FnOnce(&Counts) -> Option<(Target, Vec<Reservation>)>,
    ) -> Result<Binding, RouteError> {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        let pos = next
            .entries
            .iter()
            .position(|(k, _)| k == key)
            .ok_or(RouteError::Recovery)?;
        if next.entries[pos].1.committed {
            return Err(RouteError::ChangedRoute);
        }
        let (target, reservations) =
            choose(&Self::counts(&next, now, Some(key))).ok_or(RouteError::Unavailable)?;
        if reservations
            .iter()
            .any(|r| !r.allowance.is_finite() || r.allowance < 0.0)
        {
            return Err(RouteError::Unavailable);
        }
        let old = &next.entries[pos].1.target;
        if target.alias != old.alias || target.mode != old.mode {
            return Err(RouteError::ChangedRoute);
        }
        let binding = Binding {
            target,
            held: true,
            committed: false,
            last_activity: now,
            lease_until: now.saturating_add(LEASE),
            reservations,
        };
        next.entries[pos].1 = binding.clone();
        self.save(&next)?;
        *state = next;
        Ok(binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(account: &str) -> Target {
        Target::new("connection", account, "model", "effort", "mode", "alias")
    }
    fn grants() -> Vec<Reservation> {
        vec![
            Reservation {
                bucket: "short".into(),
                allowance: 0.25,
                reset_at: Some(100),
            },
            Reservation {
                bucket: "weekly".into(),
                allowance: 0.5,
                reset_at: Some(10000),
            },
        ]
    }
    #[test]
    fn separate_bucket_resets_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let key = SessionKey::new("client", "session");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("generation"), grants()))
            })
            .unwrap();
        assert_eq!(
            routes.preview(101, |c| c
                .get(&("generation".into(), "weekly".into()))
                .copied()),
            Some(0.5)
        );
        assert!(!routes.preview(101, |c| {
            c.contains_key(&("generation".into(), "short".into()))
        }));
        assert_eq!(
            SessionRoutes::open(path).unwrap().get(&key).unwrap().target,
            t("generation")
        );
    }
    #[test]
    fn replacement_excludes_failed_grants_and_failure_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(dir.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("g"), grants()))
            })
            .unwrap();
        routes
            .replace_failed_start(&key, 2, |c| {
                assert!(c.is_empty());
                Some((t("h"), grants()))
            })
            .unwrap();
        assert_eq!(routes.get(&key).unwrap().target, t("h"));
        routes.release_failed_start_reservations(&key).unwrap();
        assert!(routes.preview(2, |counts| counts.is_empty()));
        let pending = SessionRoutes::open(dir.path().join("routes"))
            .unwrap()
            .get(&key)
            .unwrap();
        assert_eq!(pending.target, t("h"));
        assert!(!pending.committed);
        assert!(pending.reservations.is_empty());
        let failed = SessionRoutes::open(dir.path().join("missing/routes")).unwrap();
        assert!(matches!(
            failed.begin_or_resume(&key, "alias", "mode", false, 1, |_, _| Some((
                t("g"),
                grants()
            ))),
            Err(RouteError::Persistence(_))
        ));
        assert!(failed.get(&key).is_none());
    }
    #[test]
    fn same_key_is_serialized() {
        let dir = tempfile::tempdir().unwrap();
        let routes = Arc::new(SessionRoutes::open(dir.path().join("routes")).unwrap());
        let threads: Vec<_> = (0..2)
            .map(|i| {
                let routes = routes.clone();
                std::thread::spawn(move || {
                    let key = SessionKey::new("c", "s");
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .unwrap();
                    let _g = rt.block_on(routes.acquire_start(&key));
                    routes
                        .begin_or_resume(&key, "alias", "mode", false, 1, |_, old| {
                            Some((
                                old.map(|b| b.target.clone())
                                    .unwrap_or_else(|| t(&format!("g{i}"))),
                                grants(),
                            ))
                        })
                        .unwrap()
                        .target
                })
            })
            .collect();
        let mut out = threads.into_iter().map(|t| t.join().unwrap());
        assert_eq!(out.next(), out.next());
    }
    #[test]
    fn expiry_views_and_active_retention() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("g"), grants()))
            })
            .unwrap();
        assert!(routes.get_at(&key, RETENTION + 1).is_none());
        assert!(routes.list_at(RETENTION + 1).is_empty());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.block_on(routes.acquire_start(&key));
        assert!(routes.get_at(&key, RETENTION + 1).is_none());
    }
    #[test]
    fn unused_gates_are_reclaimed_and_corruption_rejected() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for i in 0..50 {
            let guard = rt.block_on(routes.acquire_start(&SessionKey::new("c", i.to_string())));
            drop(guard);
        }
        let guard = rt.block_on(routes.acquire_start(&SessionKey::new("c", "last")));
        assert!(routes.gates.lock().unwrap().len() <= 2);
        drop(guard);
        std::fs::write(&path, b"{bad").unwrap();
        assert!(SessionRoutes::open(path).is_err());
    }
    #[test]
    fn expired_continuation_does_not_revive_on_gate_acquisition() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("g"), grants()))
            })
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.block_on(routes.acquire_start(&key));
        assert!(matches!(
            routes.begin_or_resume(&key, "alias", "mode", true, RETENTION + 1, |_, _| None),
            Err(RouteError::Recovery)
        ));
    }
    #[test]
    fn active_binding_survives_other_session_cleanup() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "active");
        let other = SessionKey::new("c", "other");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((
                    t("g"),
                    vec![Reservation {
                        bucket: "long".into(),
                        allowance: 0.5,
                        reset_at: None,
                    }],
                ))
            })
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.block_on(routes.acquire_start(&key));
        routes
            .begin_or_resume(&key, "alias", "mode", true, 2, |_, old| {
                Some((
                    old.unwrap().target.clone(),
                    old.unwrap().reservations.clone(),
                ))
            })
            .unwrap();
        routes
            .begin_or_resume(
                &other,
                "alias",
                "mode",
                false,
                RETENTION + 1,
                |counts, _| {
                    assert_eq!(counts.get(&("g".into(), "long".into())), Some(&0.5));
                    Some((t("h"), vec![]))
                },
            )
            .unwrap();
        assert!(routes.get_at(&key, RETENTION + 1).is_some());
    }
    #[test]
    fn acquiring_gate_does_not_activate_expired_reservation() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((
                    t("g"),
                    vec![Reservation {
                        bucket: "long".into(),
                        allowance: 0.5,
                        reset_at: None,
                    }],
                ))
            })
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.block_on(routes.acquire_start(&key));
        assert!(routes.preview(LEASE + 1, |c| c.is_empty()));
    }
    #[test]
    fn open_at_prunes_expired_on_disk() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("g"), grants()))
            })
            .unwrap();
        drop(routes);
        assert!(
            SessionRoutes::open_at(path.clone(), RETENTION + 1)
                .unwrap()
                .get(&key)
                .is_none()
        );
        assert!(SessionRoutes::open(path).unwrap().get(&key).is_none());
    }
    #[test]
    fn observed_target_binds_after_mode_change() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let key = SessionKey::new("c", "s");
        let seen = Target::new("conn", "conn", "model", "", "default", "alias");
        routes.observe(&key, seen.clone(), 1).unwrap();
        let observed = routes.get(&key).unwrap();
        assert!(!observed.held && observed.reservations.is_empty());
        assert_eq!(observed.target, seen);
        assert!(routes.preview(1, |counts| counts.is_empty()));

        // The other modes know the account behind the connection.
        let bound = Target::new("conn", "account", "model", "", "intelligent", "alias");
        let binding = routes
            .begin_or_resume(&key, "alias", "intelligent", true, 2, |_, old| {
                assert!(old.unwrap().covers(&bound));
                Some((bound.clone(), grants()))
            })
            .unwrap();
        assert!(binding.held && binding.committed);
        assert_eq!(
            SessionRoutes::open(path).unwrap().get(&key),
            Some(binding.clone())
        );
        // From here on a request on a default route leaves the binding alone.
        routes.observe(&key, seen, 3).unwrap();
        assert_eq!(routes.get(&key), Some(binding));
    }
    #[test]
    fn a_held_binding_gains_its_account_once() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        let to = |account, model| Target::new("conn", account, model, "", "spread", "alias");
        let resume = |target: Target| {
            routes.begin_or_resume(&key, "alias", "spread", false, 1, |_, _| {
                Some((target, grants()))
            })
        };
        resume(to("conn", "model")).unwrap();
        assert!(resume(to("account", "other")).is_err());
        assert_eq!(
            resume(to("account", "model")).unwrap().target.account,
            "account"
        );
        for account in ["conn", "another"] {
            assert!(resume(to(account, "model")).is_err(), "{account}");
        }
    }
    #[test]
    fn another_target_than_the_observed_one_starts_uncommitted() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
        let key = SessionKey::new("c", "s");
        routes.observe(&key, t("old-credential"), 1).unwrap();
        let binding = routes
            .begin_or_resume(&key, "alias", "mode", false, 2, |_, old| {
                assert!(!old.unwrap().covers(&t("new-credential")));
                Some((t("new-credential"), grants()))
            })
            .unwrap();
        assert!(binding.held && !binding.committed);
    }
    #[test]
    fn late_observations_do_not_block_a_binding() {
        // A request from `default` mode ends between the two reads of a binding one.
        for late in [
            Target::new("other", "g", "model", "effort", "default", "alias"),
            Target::new("other", "g", "model", "effort", "default", "elsewhere"),
        ] {
            for continuation in [false, true] {
                let d = tempfile::tempdir().unwrap();
                let routes = SessionRoutes::open(d.path().join("routes")).unwrap();
                let key = SessionKey::new("c", "s");
                routes.observe(&key, late.clone(), 1).unwrap();
                let binding = routes
                    .begin_or_resume(&key, "alias", "mode", continuation, 2, |_, old| {
                        assert!(old.is_none_or(|b| b.target.alias == "alias"));
                        assert!(!old.is_some_and(|b| b.covers(&t("fresh"))));
                        Some((t("fresh"), grants()))
                    })
                    .unwrap();
                assert!(binding.held && !binding.committed);
                assert_eq!(binding.target, t("fresh"));
            }
        }
    }
    #[test]
    fn observe_writes_only_on_change() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let key = SessionKey::new("c", "s");
        let written = |target: &str, now| {
            let _ = fs::remove_file(&path);
            routes.observe(&key, t(target), now).unwrap();
            path.exists()
        };
        assert!(written("g", 1));
        assert!(!written("g", REFRESH));
        assert!(written("g", REFRESH + 1));
        assert!(!written("g", REFRESH + 2));
        assert!(written("h", REFRESH + 3));
        // Entries expire like bindings.
        assert!(routes.get_at(&key, REFRESH + 3 + RETENTION).is_none());
    }
    #[test]
    fn failed_observe_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let routes = SessionRoutes::open(d.path().join("missing/routes")).unwrap();
        let key = SessionKey::new("c", "s");
        assert!(routes.observe(&key, t("g"), 1).is_err());
        assert!(routes.get(&key).is_none());
    }
    #[test]
    fn old_store_loads_as_held() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        fs::write(
            &path,
            r#"{"entries":[[{"namespace":"c","session":"s"},{"target":{"connection":"connection",
            "account":"g","model":"model","effort":"","mode":"mode","alias":"alias"},"committed":true,
            "last_activity":1,"lease_until":1,"reservations":[]}]]}"#,
        )
        .unwrap();
        let routes = SessionRoutes::open(path).unwrap();
        assert!(routes.get(&SessionKey::new("c", "s")).unwrap().held);
    }
    #[test]
    fn implicit_sessions_are_keyed_by_route() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let keys = [
            SessionKey::new("c", "s"),
            SessionKey::new("c", "s").on_route("one"),
            SessionKey::new("c", "s").on_route("two"),
        ];
        for (i, key) in keys.iter().enumerate() {
            routes.observe(key, t(&i.to_string()), 1).unwrap();
        }
        let routes = SessionRoutes::open(path).unwrap();
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(routes.get(key).unwrap().target, t(&i.to_string()));
        }
    }
    #[test]
    fn forget_removes_only_the_given_target() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("routes");
        let routes = SessionRoutes::open(path.clone()).unwrap();
        let key = SessionKey::new("c", "s");
        routes
            .begin_or_resume(&key, "alias", "mode", false, 1, |_, _| {
                Some((t("g"), grants()))
            })
            .unwrap();
        routes.forget(&key, &t("replaced")).unwrap();
        assert!(routes.get(&key).is_some());
        routes.forget(&key, &t("g")).unwrap();
        assert!(routes.get(&key).is_none());
        assert!(SessionRoutes::open(path).unwrap().get(&key).is_none());
    }
}

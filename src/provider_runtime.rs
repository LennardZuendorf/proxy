use crate::{
    Proxy,
    hosted::{HostedConnection, HostedError, HostedProvider, ModelCapabilities, Protocol},
    meridian_usage::{CREDITS, CreditsPolicy, ODD_ID, ProfilePlans, ProfileUsage},
    openrouter::NO_BUDGET,
    quota::{Freshness, Observation, QuotaAccountKey, QuotaCache, QuotaSnapshot, ReadError},
    settings::{Connection, ConnectionProvider, RouteMode, RouteTarget, Settings},
    status::usage::{CachedUsage, MAX_TARGETS, QuotaProjection},
};
use rig_core::providers::openai::OpenAIConfig;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::Semaphore, task::JoinSet};

const CATALOG_INTERVAL: Duration = Duration::from_secs(60);
const CATALOG_LIFETIME: Duration = Duration::from_secs(300);
const BOUND_CATALOG_LIFETIME: Duration = Duration::from_secs(900);
const NATIVE_INTERVAL: Duration = Duration::from_secs(30);
const MERIDIAN_INTERVAL: Duration = Duration::from_secs(60);
/// The shortest time between two usage reads that `QuotaCache` allows.
const READ_RETRY: Duration = Duration::from_secs(30);
const USAGE_LIFETIME: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Catalog {
    checked: bool,
    data: Option<(Instant, HashMap<String, ModelCapabilities>)>,
}

pub struct HostedContext {
    pub transport: HostedConnection,
    pub account: QuotaAccountKey,
    pub generation: u64,
    catalog: RwLock<Catalog>,
    /// The last readable report on an OpenRouter key. Connections that share a key
    /// may have different budgets, so each applies its own.
    key: RwLock<Option<(SystemTime, Value)>>,
}

impl HostedContext {
    /// The cached usage of a connection, and why there is none if the provider said so.
    pub fn usage(
        &self,
        cache: &QuotaCache,
        monthly_budget: Option<f64>,
        now: SystemTime,
    ) -> (QuotaSnapshot, Option<&'static str>) {
        self.active_usage(cache, monthly_budget, now)
            .unwrap_or_else(|| (unavailable(self.account.clone(), self.generation), None))
    }

    /// Retired generations cannot supply a cached OpenRouter key reading.
    fn active_usage(
        &self,
        cache: &QuotaCache,
        monthly_budget: Option<f64>,
        now: SystemTime,
    ) -> Option<(QuotaSnapshot, Option<&'static str>)> {
        let mut snapshot = cache.snapshot(&self.account, self.generation, now)?;
        let mut reason = None;
        if self.transport.provider() == HostedProvider::Openrouter {
            snapshot.buckets.clear();
            snapshot.freshness = Freshness::Unavailable;
            if let Some((read_at, value)) = &*self.key.read().unwrap() {
                match self
                    .transport
                    .normalize_usage(value, monthly_budget, *read_at)
                {
                    Ok(mut seen) => {
                        seen.age(now);
                        snapshot.buckets = seen.buckets;
                        snapshot.freshness = seen.freshness;
                    }
                    Err(NO_BUDGET) => reason = Some(NO_BUDGET),
                    Err(_) => {}
                }
            }
        }
        Some((snapshot, reason))
    }

    async fn read_usage(&self) -> Result<Observation, ReadError> {
        let failed = |retry_at| ReadError { retry_at };
        let value = self
            .transport
            .read_usage()
            .await
            .map_err(|error| match error {
                HostedError::Throttled { retry_at } | HostedError::Exhausted { retry_at } => {
                    failed(retry_at)
                }
                _ => failed(None),
            })?;
        let now = SystemTime::now();
        let seen = match self.transport.normalize_usage(&value, None, now) {
            // The report is readable. It only has nothing to measure against.
            Err(NO_BUDGET) => Observation {
                buckets: vec![],
                freshness: Freshness::Unavailable,
                observed_at: now,
            },
            seen => seen.map_err(|_| failed(None))?,
        };
        if self.transport.provider() == HostedProvider::Openrouter {
            *self.key.write().unwrap() = Some((now, value));
        }
        Ok(seen)
    }

    pub fn compatible(
        &self,
        model: &str,
        protocol: Protocol,
        tools: bool,
        effort: Option<&str>,
        bound: bool,
        now: Instant,
    ) -> Result<(), &'static str> {
        let catalog = self.catalog.read().unwrap();
        let Some((observed, models)) = &catalog.data else {
            return Err(if catalog.checked {
                "catalog_unavailable"
            } else {
                "catalog_pending"
            });
        };
        let lifetime = if bound {
            BOUND_CATALOG_LIFETIME
        } else {
            CATALOG_LIFETIME
        };
        if now.saturating_duration_since(*observed) >= lifetime {
            return Err("catalog_stale");
        }
        let Some(caps) = models.get(model) else {
            return Err("model_not_found");
        };
        caps.compatible(self.transport.provider(), protocol, tools, effort)
    }

    /// Whether the provider and the model take the body, or what is wrong with it.
    pub fn accepts(
        &self,
        model: &str,
        protocol: Protocol,
        body: &serde_json::Value,
    ) -> Result<(), &'static str> {
        self.transport.accepts(protocol, body)?;
        let catalog = self.catalog.read().unwrap();
        let models = catalog.data.as_ref().map(|(_, models)| models);
        models
            .and_then(|models| models.get(model))
            .map_or(Ok(()), |caps| caps.accepts(body))
    }
}

struct HostedSpec {
    provider: HostedProvider,
    credential: String,
    fixture: Option<String>,
    account: QuotaAccountKey,
}

impl HostedSpec {
    fn new(connection: &Connection, paid: bool) -> Result<Self, &'static str> {
        let provider = match connection.provider {
            ConnectionProvider::Ollama => HostedProvider::Ollama,
            ConnectionProvider::OpencodeGo => HostedProvider::Go,
            ConnectionProvider::Openrouter => HostedProvider::Openrouter,
            _ => return Err("provider_unsupported"),
        };
        let fixture = std::env::var("RPROXY_QUOTA_TEST_BASE_URL").ok();
        // OpenRouter has no included allowance.
        let included = provider != HostedProvider::Openrouter && connection.included_only_confirmed;
        if !paid && !included {
            return Err("billing_ineligible");
        }
        let credential = connection
            .key_env()
            .and_then(|name| std::env::var(name).ok())
            .filter(|value| !value.is_empty())
            .ok_or("credential_unavailable")?;
        let provider_name = format!("{provider:?}");
        // Environment-derived fields cannot contain NUL. The version and
        // field delimiters make this identity stable across daemon restarts.
        let mut digest = Sha256::new();
        digest.update(b"rproxy-hosted-credential-v1\0");
        digest.update(provider_name.as_bytes());
        digest.update([0]);
        let endpoint = fixture.as_deref().unwrap_or("").trim_end_matches('/');
        digest.update(endpoint.as_bytes());
        digest.update([0]);
        digest.update(credential.as_bytes());
        let identity = format!("hosted-v1-{}", hex(&digest.finalize()));
        let account = QuotaAccountKey {
            provider: provider_name,
            account: identity,
            workspace: None,
        };
        Ok(Self {
            provider,
            credential,
            fixture,
            account,
        })
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum NativeKey {
    Meridian(String),
    Chatgpt,
}

impl NativeKey {
    fn for_connection(connection: &Connection) -> Option<Self> {
        match connection.provider {
            ConnectionProvider::Meridian
                if std::env::var("RPROXY_MERIDIAN_QUOTA_FIXTURE").as_deref() == Ok("1") =>
            {
                connection.profile.clone().map(Self::Meridian)
            }
            ConnectionProvider::Chatgpt if std::env::var_os("RPROXY_CODEX_FIXTURE").is_some() => {
                Some(Self::Chatgpt)
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub enum NativeTransport {
    Meridian { profile: String, generation: String },
    Chatgpt(Box<OpenAIConfig>),
}

#[derive(Clone)]
pub struct NativeSnapshot {
    pub transport: NativeTransport,
    account: QuotaAccountKey,
    observation: Observation,
}

impl NativeSnapshot {
    pub fn quota(&self, now: SystemTime) -> QuotaSnapshot {
        let mut observation = self.observation.clone();
        observation.age(now);
        QuotaSnapshot {
            account: self.account.clone(),
            generation: 1,
            buckets: observation.buckets,
            freshness: observation.freshness,
            blocks: vec![],
        }
    }
}

type NativeView = Arc<RwLock<Option<NativeSnapshot>>>;

/// What is known about the usage of a native target.
pub enum NativeUsage {
    /// Inference belongs to the same account if it is pinned to this profile.
    Known {
        profile: String,
        no_credits: bool,
        observed_at: SystemTime,
        snapshot: QuotaSnapshot,
        /// A request may cost purchased credits.
        spends: bool,
    },
    /// Nothing current is known.
    Unknown {
        /// Why, for the user.
        note: &'static str,
        /// The plan was used up before that, so a request may cost purchased credits.
        spends: bool,
    },
    /// Several profiles could serve the model, and the connection names none. A request
    /// `spends` if a used-up one goes on with credits at once, or if none has plan usage
    /// left and at least one uses credits.
    ProfileRequired { spends: bool },
}

const LOGIN: &str = "The ChatGPT login does not report usage.";
const NOT_READ: &str = "Usage has not been read from Meridian yet.";
const NO_PROFILE: &str = "Meridian reports no usage for this profile.";
const WRONG_PROFILE: &str = "This profile does not serve the model.";
pub const SEVERAL_PROFILES: &str =
    "Meridian has several profiles. Set a profile on the connection.";

/// The last Meridian read, which serves every connection.
#[derive(Default)]
struct MeridianUsage {
    read_at: Option<SystemTime>,
    profiles: Vec<ProfileUsage>,
    plans: ProfilePlans,
    /// Used-up profiles that the last read did not list.
    gone: Vec<ProfileUsage>,
    problem: Option<&'static str>,
}

impl MeridianUsage {
    fn current(&self, now: SystemTime) -> bool {
        self.read_at
            .is_some_and(|at| now.duration_since(at).unwrap_or_default() <= USAGE_LIFETIME)
    }

    /// Take a new read. What was used up stays so until the new read says otherwise.
    fn update(&mut self, mut profiles: Vec<ProfileUsage>, now: SystemTime) {
        self.forget_reading(now);
        for profile in &mut profiles {
            for old in &self.gone {
                if old.same(profile) {
                    profile.remember(old, now);
                }
            }
        }
        (self.gone).retain(|old| !profiles.iter().any(|p| p.same(old)));
        self.read_at = Some(now);
        self.profiles = profiles;
    }

    /// Drop the last read, except for what is used up.
    fn forget_reading(&mut self, now: SystemTime) {
        self.gone.append(&mut self.profiles);
        self.gone.retain(|p| p.used_up(now, None));
        self.read_at = None;
        self.plans = ProfilePlans::default();
        self.problem = None;
    }

    /// The profiles that could serve the connection's Claude or `chatgpt` models.
    fn candidates(&self, connection: &Connection, chatgpt: bool) -> Vec<&ProfileUsage> {
        Self::matching(&self.profiles, connection, chatgpt)
    }

    fn matching<'a>(
        profiles: &'a [ProfileUsage],
        connection: &Connection,
        chatgpt: bool,
    ) -> Vec<&'a ProfileUsage> {
        let Some(name) = &connection.profile else {
            return profiles.iter().filter(|p| p.chatgpt == chatgpt).collect();
        };
        let named = profiles.iter().filter(|p| p.id == *name);
        // The one of the other kind stays only to say that it does not serve the model.
        let serving: Vec<_> = named.clone().filter(|p| p.chatgpt == chatgpt).collect();
        if serving.is_empty() {
            named.take(1).collect()
        } else {
            serving
        }
    }

    fn spending_seats(&self, connection: &Connection, chatgpt: bool) -> Vec<&ProfileUsage> {
        let mut seats = self.candidates(connection, chatgpt);
        // A single usable profile will be pinned. With a pool, omitted seats
        // can still serve the request, even after a successful partial read.
        if seats.len() != 1 || seats[0].problem.is_some() || seats[0].chatgpt != chatgpt {
            seats.extend(Self::matching(&self.gone, connection, chatgpt));
        }
        seats.retain(|p| p.chatgpt == chatgpt);
        seats
    }

    /// Whether a request may cost credits, by all that is known to be used up. That does
    /// not need a current read.
    fn spends(&self, connection: &Connection, model: &str, now: SystemTime) -> bool {
        let seats = self.spending_seats(connection, crate::settings::is_gpt(model));
        // Meridian picks the seat. A used-up one comes last, unless it goes on at once.
        let last = seats.iter().all(|p| p.used_up(now, Some(model)));
        (seats.iter())
            .any(|p| p.spends(now, model) && (last || p.credits == CreditsPolicy::Immediately))
    }

    fn of(&self, connection: &Connection, model: &str, now: SystemTime) -> NativeUsage {
        self.reading(connection, model, now, false)
    }

    fn status_usage(
        &self,
        connection: &Connection,
        spec: &RouteTarget,
        mode: RouteMode,
        paid: bool,
        now: SystemTime,
    ) -> Option<CachedUsage> {
        if self.read_at.is_some_and(|at| at > now) {
            return None;
        }
        let current = self.current(now);
        use crate::named_routes::{CreditRisk, native_reading};
        let usage = self.reading(connection, &spec.model, now, true);
        // The policy can authorize a request even when there are no windows to age.
        let policy_expiry = match &usage {
            NativeUsage::Known {
                no_credits: true,
                observed_at,
                ..
            } if current && !paid && crate::settings::is_gpt(&spec.model) => {
                Some(*observed_at + USAGE_LIFETIME + Duration::from_nanos(1))
            }
            _ => None,
        };
        let account = match &usage {
            // The dispatcher pins the sole known seat before checking credit risk.
            NativeUsage::Known { profile, .. } => meridian_account(profile),
            NativeUsage::ProfileRequired { .. } if current && mode != RouteMode::Default => {
                return None;
            }
            _ if crate::settings::is_gpt(&spec.model) => {
                meridian_account(connection.profile.as_deref().unwrap_or(&spec.connection))
            }
            _ => return None,
        };
        let (mut snapshot, mut risk) = native_reading(&account, usage, now);
        // Inference drops the profile when the read expires. Keep only the real
        // windows for display. Remembered spending restrictions still apply.
        if !current {
            snapshot.buckets.retain(|b| b.id != CREDITS);
            if risk != CreditRisk::Spent {
                risk = CreditRisk::Unverified;
            }
        }
        let assessment_expiry = if risk == CreditRisk::Spent && !paid {
            self.spending_seats(connection, crate::settings::is_gpt(&spec.model))
                .iter()
                .filter_map(|seat| seat.next_reset(now))
                .min()
        } else if !paid && snapshot.buckets.iter().any(|b| b.id == CREDITS) {
            self.read_at
                .map(|at| at + USAGE_LIFETIME + Duration::from_nanos(1))
        } else {
            None
        };
        Some(CachedUsage {
            snapshot,
            risk,
            assessment_expiry: assessment_expiry.into_iter().chain(policy_expiry).min(),
        })
    }

    fn reading(
        &self,
        connection: &Connection,
        model: &str,
        now: SystemTime,
        show_stale: bool,
    ) -> NativeUsage {
        let chatgpt = crate::settings::is_gpt(model);
        let spends = self.spends(connection, model, now);
        let unknown = |note| NativeUsage::Unknown { note, spends };
        if !self.current(now) && !show_stale {
            return unknown(self.problem.unwrap_or(NOT_READ));
        }
        let profile = match self.candidates(connection, chatgpt).as_slice() {
            [] => return unknown(NO_PROFILE),
            [profile] => *profile,
            _ => return NativeUsage::ProfileRequired { spends },
        };
        if profile.problem == Some(ODD_ID) {
            return unknown(ODD_ID);
        }
        let Some(seen) = profile.snapshot(model, now) else {
            return unknown(WRONG_PROFILE);
        };
        NativeUsage::Known {
            profile: profile.id.clone(),
            observed_at: seen.observed_at,
            no_credits: profile.credits == CreditsPolicy::Never
                && profile.problem.is_none()
                && now.duration_since(seen.observed_at).unwrap_or_default() <= USAGE_LIFETIME,
            snapshot: QuotaSnapshot {
                account: meridian_account(&profile.id),
                generation: 0,
                buckets: seen.buckets,
                freshness: seen.freshness,
                blocks: vec![],
            },
            spends,
        }
    }
}

/// Why the usage of a connection is not known: a reason name, and a sentence if it needs one.
pub type Unread = (&'static str, Option<&'static str>);

pub(crate) struct NativeStatusQuota {
    pub account: QuotaAccountKey,
    pub observation: Observation,
    pub plan: Option<&'static str>,
}

fn native_window_profile<'a>(
    usage: &'a MeridianUsage,
    connection: &Connection,
    chatgpt: bool,
) -> Result<&'a ProfileUsage, Unread> {
    let unknown = |message| ("unknown_quota", Some(message));
    if connection.provider != ConnectionProvider::Meridian {
        return Err(unknown(LOGIN));
    }
    if usage.read_at.is_none() {
        return Err(unknown(usage.problem.unwrap_or(NOT_READ)));
    }
    match usage.candidates(connection, chatgpt).as_slice() {
        [] => Err(unknown(NO_PROFILE)),
        [profile] if profile.chatgpt != chatgpt => Err(unknown(WRONG_PROFILE)),
        [profile] if profile.problem == Some(ODD_ID) => Err(unknown(ODD_ID)),
        [profile] => Ok(*profile),
        _ => Err(("profile_required", Some(SEVERAL_PROFILES))),
    }
}

/// An opaque account for a profile, whose ID may be an e-mail address.
pub fn meridian_account(profile: &str) -> QuotaAccountKey {
    let mut digest = Sha256::new();
    digest.update(b"rproxy-meridian-profile-v1\0");
    digest.update(profile.as_bytes());
    QuotaAccountKey {
        provider: "Meridian".into(),
        account: format!("meridian-v1-{}", hex(&digest.finalize())),
        workspace: None,
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        write!(text, "{byte:02x}").expect("writing to a String cannot fail");
    }
    text
}

#[derive(Clone, Default)]
pub struct ProviderRuntime {
    hosted: Arc<RwLock<HashMap<QuotaAccountKey, Arc<HostedContext>>>>,
    native: Arc<RwLock<HashMap<NativeKey, NativeView>>>,
    meridian: Arc<RwLock<MeridianUsage>>,
    paid_go: Arc<Mutex<HashSet<QuotaAccountKey>>>,
    /// Where `paid_go` is kept, and the boot it belongs to.
    paid_file: Option<Arc<(std::path::PathBuf, String)>>,
}

/// The boot, then the accounts seen paying in it.
type PaidFile = (String, Vec<(String, String, Option<String>)>);

impl ProviderRuntime {
    /// Keep the paid accounts in `file`, and start with those already there.
    pub fn keeping_paid(file: Option<(std::path::PathBuf, String)>) -> Self {
        let runtime = Self {
            paid_file: file.map(Arc::new),
            ..Self::default()
        };
        if let Some((path, boot)) = runtime.paid_file.as_deref()
            && let Ok(text) = std::fs::read_to_string(path)
            && let Ok((seen, accounts)) = serde_json::from_str::<PaidFile>(&text)
            && seen == *boot
        {
            runtime
                .paid_go
                .lock()
                .unwrap()
                .extend(accounts.into_iter().map(|(provider, account, workspace)| {
                    QuotaAccountKey {
                        provider,
                        account,
                        workspace,
                    }
                }));
        }
        runtime
    }

    pub fn hosted(
        &self,
        connection: &Connection,
        paid: bool,
    ) -> Result<Arc<HostedContext>, &'static str> {
        let spec = HostedSpec::new(connection, paid)?;
        let identity = spec.account;
        if spec.provider == HostedProvider::Go
            && !paid
            && self.paid_go.lock().unwrap().contains(&identity)
        {
            return Err("billing_ineligible");
        }
        self.hosted
            .read()
            .unwrap()
            .get(&identity)
            .cloned()
            .ok_or("catalog_pending")
    }

    /// The verified account of a native fixture. `None` outside fixtures.
    pub fn native_fixture(
        &self,
        connection: &Connection,
    ) -> Option<Result<NativeSnapshot, &'static str>> {
        let key = NativeKey::for_connection(connection)?;
        let view = self.native.read().unwrap().get(&key).cloned();
        let snapshot = view.and_then(|view| view.read().unwrap().clone());
        Some(snapshot.ok_or("account_unverified"))
    }

    /// The cached usage of the account that serves a model on a native connection.
    pub fn native_usage(
        &self,
        connection: &Connection,
        model: &str,
        now: SystemTime,
    ) -> NativeUsage {
        if connection.provider != ConnectionProvider::Meridian {
            return NativeUsage::Unknown {
                note: LOGIN,
                spends: false,
            };
        }
        (self.meridian.read().unwrap()).of(connection, model, now)
    }

    /// Every window of the profile that serves a native connection's Claude or `chatgpt`
    /// models and why there is no newer reading.
    pub fn native_windows(
        &self,
        connection: &Connection,
        chatgpt: bool,
        now: SystemTime,
    ) -> Result<(Observation, Option<&'static str>), Unread> {
        let usage = self.meridian.read().unwrap();
        let profile = native_window_profile(&usage, connection, chatgpt)?;
        let problem = usage.problem.or(profile.problem);
        Ok((profile.windows(now, |_| true), problem))
    }

    /// Return the identity and windows from the same cached seat snapshot.
    pub(crate) fn dashboard_native_windows(
        &self,
        connection: &Connection,
        chatgpt: bool,
        now: SystemTime,
    ) -> Result<NativeStatusQuota, Unread> {
        let usage = self.meridian.read().unwrap();
        let profile = native_window_profile(&usage, connection, chatgpt)?;
        Ok(NativeStatusQuota {
            account: meridian_account(&profile.id),
            observation: profile.windows(now, |_| true),
            plan: usage.plans.get(&profile.id, chatgpt),
        })
    }

    /// The profile behind an account that `meridian_account` made, which serves `model`.
    pub fn meridian_profile(&self, account: &str, model: &str) -> Result<String, &'static str> {
        let usage = self.meridian.read().unwrap();
        let known = (usage.profiles.iter())
            .filter(|p| p.problem != Some(ODD_ID))
            .find(|p| meridian_account(&p.id).account == account);
        // Meridian leaves Claude out while its default profile has no reading.
        let unread = crate::settings::is_gpt(model) || usage.profiles.iter().all(|p| p.chatgpt);
        match known {
            Some(profile) => Ok(profile.id.clone()),
            None if usage.current(SystemTime::now()) && !unread => Err("profile_missing"),
            None if usage.problem.is_some() || usage.read_at.is_some() => Err("usage_unreadable"),
            None => Err("account_unverified"),
        }
    }

    pub fn record_paid_go(&self, account: QuotaAccountKey) {
        let mut paid = self.paid_go.lock().unwrap();
        if !paid.insert(account) {
            return;
        }
        let Some((path, boot)) = self.paid_file.as_deref() else {
            return;
        };
        let accounts = paid
            .iter()
            .map(|key| {
                (
                    key.provider.clone(),
                    key.account.clone(),
                    key.workspace.clone(),
                )
            })
            .collect();
        let file: PaidFile = (boot.clone(), accounts);
        if let Ok(text) = serde_json::to_string(&file) {
            // The block already holds in memory, so a failed write costs only the restart case.
            let _ = std::fs::write(path, text);
        }
    }

    fn projection(
        &self,
        settings: &Settings,
        accounts: &HostedAccounts<'_>,
        cache: &QuotaCache,
        now: SystemTime,
    ) -> Option<QuotaProjection> {
        QuotaProjection::collect(settings, now, |connection, spec, mode, paid| {
            if mode != RouteMode::Default
                && let Some(fixture) = self.native_fixture(connection)
            {
                return Some(fixture.ok()?.quota(now).into());
            }
            match connection.provider {
                ConnectionProvider::Chatgpt => None,
                ConnectionProvider::Meridian => self
                    .meridian
                    .read()
                    .unwrap()
                    .status_usage(connection, spec, mode, paid, now),
                _ => {
                    let account = accounts.get(&(spec.connection.as_str(), paid))?;
                    let context = self.hosted.read().unwrap().get(account).cloned()?;
                    if !paid
                        && connection.provider == ConnectionProvider::OpencodeGo
                        && self.paid_go.lock().unwrap().contains(account)
                    {
                        return None;
                    }
                    context
                        .active_usage(cache, connection.monthly_budget_usd, now)
                        .map(|(snapshot, _)| snapshot.into())
                }
            }
        })
    }

    pub async fn run(&self, proxy: &Proxy) {
        let catalogs = Arc::new(Semaphore::new(8));
        let quota = Arc::new(Semaphore::new(8));
        let mut tasks = JoinSet::new();
        let mut hosted_tasks = HashMap::new();
        let mut native_tasks = HashMap::new();
        let mut meridian_task: Option<tokio::task::AbortHandle> = None;
        let mut generation = 0;
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            while tasks.try_join_next().is_some() {}
            let Ok(settings) = crate::settings::load() else {
                proxy.status.clear_observations();
                continue;
            };
            let Desired {
                accounts,
                hosted,
                native,
                meridian,
            } = desired(&settings);

            // Withdraw once before retiring any identity, outside provider locks.
            if (!meridian && meridian_task.is_some())
                || hosted_tasks.keys().any(|key| !hosted.contains_key(key))
                || native_tasks.keys().any(|key| !native.contains(key))
            {
                proxy.status.clear_observations();
            }

            if !meridian {
                if let Some(task) = meridian_task.take() {
                    task.abort();
                    let mut usage = self.meridian.write().unwrap();
                    usage.forget_reading(SystemTime::now());
                }
            } else if meridian_task.is_none() {
                let task = refresh_meridian(self.meridian.clone(), proxy.clone());
                meridian_task = Some(tasks.spawn(task));
            }

            {
                let mut entries = self.hosted.write().unwrap();
                hosted_tasks.retain(|account, task: &mut tokio::task::AbortHandle| {
                    if hosted.contains_key(account) {
                        return true;
                    }
                    task.abort();
                    if let Some(context) = entries.remove(account) {
                        proxy
                            .quota
                            .retire(account, context.generation, SystemTime::now());
                    }
                    false
                });
                for (account, spec) in hosted {
                    if entries.contains_key(&account) {
                        continue;
                    }
                    let Ok(transport) = HostedConnection::new(
                        spec.provider,
                        &spec.credential,
                        spec.fixture.as_deref(),
                    ) else {
                        continue;
                    };
                    generation += 1;
                    proxy
                        .quota
                        .invalidate(&account, generation, SystemTime::now());
                    let context = Arc::new(HostedContext {
                        transport,
                        account: account.clone(),
                        generation,
                        catalog: RwLock::new(Catalog::default()),
                        key: RwLock::default(),
                    });
                    entries.insert(account.clone(), context.clone());
                    let task = tasks.spawn(refresh_hosted(
                        context,
                        proxy.quota.clone(),
                        catalogs.clone(),
                        quota.clone(),
                    ));
                    hosted_tasks.insert(account, task);
                }
            }

            let mut entries = self.native.write().unwrap();
            native_tasks.retain(|key, task: &mut tokio::task::AbortHandle| {
                if native.contains(key) {
                    return true;
                }
                task.abort();
                entries.remove(key);
                false
            });
            for key in native {
                if entries.contains_key(&key) {
                    continue;
                }
                let view = NativeView::default();
                entries.insert(key.clone(), view.clone());
                let task = tasks.spawn(refresh_native(
                    key.clone(),
                    view,
                    proxy.clone(),
                    quota.clone(),
                ));
                native_tasks.insert(key, task);
            }
            drop(entries);
            let now = SystemTime::now();
            let quota = self.projection(&settings, &accounts, &proxy.quota, now);
            let dashboard = crate::named_routes::dashboard(proxy, &settings, now);
            proxy.status.publish(now, quota, dashboard);
        }
    }
}

/// Keep only the identities already verified for each permission level this tick.
type HostedAccounts<'a> = HashMap<(&'a str, bool), QuotaAccountKey>;

/// What the routes need read.
struct Desired<'a> {
    accounts: HostedAccounts<'a>,
    hosted: HashMap<QuotaAccountKey, HostedSpec>,
    native: HashSet<NativeKey>,
    meridian: bool,
}

fn desired(settings: &Settings) -> Desired<'_> {
    let mut accounts = HashMap::new();
    let mut hosted = HashMap::new();
    let mut native = HashSet::new();
    let mut meridian = false;
    for route in settings.routes.values() {
        for target in route.all_targets() {
            let Some(connection) = settings.connections.get(&target.connection) else {
                continue;
            };
            if let Some(key) = NativeKey::for_connection(connection) {
                native.insert(key);
            } else if connection.provider == ConnectionProvider::Meridian {
                meridian = true;
            }
            let paid = connection.allow_paid && route.allow_paid;
            if let Ok(spec) = HostedSpec::new(connection, paid) {
                if accounts.len() < MAX_TARGETS {
                    accounts.insert((target.connection.as_str(), paid), spec.account.clone());
                }
                hosted.insert(spec.account.clone(), spec);
            }
        }
    }
    Desired {
        accounts,
        hosted,
        native,
        meridian,
    }
}

/// How long to wait for the next read after this many failed ones in a row. The first
/// retry comes after `retry`, soon enough to replace the last good reading in time.
fn pause(interval: Duration, retry: Duration, failures: u32) -> Duration {
    match failures {
        0 => interval,
        _ => (retry * 2_u32.pow((failures - 1).min(8))).min(Duration::from_secs(120)),
    }
}

async fn refresh_hosted(
    context: Arc<HostedContext>,
    quota: QuotaCache,
    catalogs: Arc<Semaphore>,
    quota_reads: Arc<Semaphore>,
) {
    tokio::join!(
        async {
            loop {
                let permit = catalogs
                    .acquire()
                    .await
                    .expect("runtime owns catalog semaphore");
                let result = context.transport.catalog().await;
                {
                    let mut catalog = context.catalog.write().unwrap();
                    catalog.checked = true;
                    if let Ok(models) = result {
                        catalog.data = Some((Instant::now(), models));
                    }
                }
                drop(permit);
                tokio::time::sleep(CATALOG_INTERVAL).await;
            }
        },
        async {
            let interval = if context.transport.provider() == HostedProvider::Ollama {
                Duration::from_secs(60)
            } else {
                Duration::from_secs(30)
            };
            let mut failures = 0;
            loop {
                let reader = context.clone();
                let (done, read) = tokio::sync::oneshot::channel();
                let quota_reads = quota_reads.clone();
                quota
                    .get_or_refresh(
                        context.account.clone(),
                        context.generation,
                        SystemTime::now(),
                        READ_RETRY,
                        SystemTime::now,
                        move || async move {
                            let _permit = quota_reads
                                .acquire()
                                .await
                                .expect("runtime owns quota semaphore");
                            let read = reader.read_usage().await;
                            if read.is_err()
                                && reader.transport.provider() == HostedProvider::Openrouter
                            {
                                *reader.key.write().unwrap() = None;
                            }
                            let _ = done.send(read.is_ok());
                            read
                        },
                    )
                    .await;
                match read.await {
                    Ok(true) => failures = 0,
                    Ok(false) => failures += 1,
                    // The provider asked for a longer wait, so nothing was read.
                    Err(_) => {}
                }
                tokio::time::sleep(pause(interval, READ_RETRY, failures)).await;
            }
        }
    );
}

async fn refresh_meridian(usage: Arc<RwLock<MeridianUsage>>, proxy: Proxy) {
    let mut failures = 0;
    loop {
        let read =
            crate::meridian::usage(&proxy.client, proxy.meridian, proxy.api_key.as_ref()).await;
        let delay = match read {
            Ok(profiles) => {
                failures = 0;
                let published = Instant::now();
                let read_at = SystemTime::now();
                usage.write().unwrap().update(profiles, read_at);
                if let Some(plans) = crate::meridian::profile_plans(
                    &proxy.client,
                    proxy.meridian,
                    proxy.api_key.as_ref(),
                )
                .await
                {
                    let mut usage = usage.write().unwrap();
                    if usage.read_at == Some(read_at) {
                        usage.plans = plans;
                    }
                }
                MERIDIAN_INTERVAL.saturating_sub(published.elapsed())
            }
            // A failed refresh cannot keep authorizing a formerly healthy seat.
            Err(problem) => {
                failures += 1;
                let mut usage = usage.write().unwrap();
                let old = usage.problem;
                usage.forget_reading(SystemTime::now());
                usage.problem = Some(problem);
                if old != Some(problem) {
                    eprintln!("{problem}");
                }
                // Meridian may only be starting, so the first retries come soon.
                pause(MERIDIAN_INTERVAL, Duration::from_secs(8), failures)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn refresh_native(
    key: NativeKey,
    view: NativeView,
    proxy: Proxy,
    quota_reads: Arc<Semaphore>,
) {
    loop {
        let permit = quota_reads
            .acquire()
            .await
            .expect("runtime owns quota semaphore");
        let snapshot = match &key {
            NativeKey::Meridian(profile) => {
                crate::meridian::fixture_quota_identity(&proxy, profile)
                    .await
                    .map(|(generation, observation)| {
                        let identity = format!("meridian:{profile}:{generation}");
                        native_snapshot(
                            "Meridian",
                            &identity,
                            observation,
                            NativeTransport::Meridian {
                                profile: profile.clone(),
                                generation,
                            },
                        )
                    })
            }
            NativeKey::Chatgpt => match crate::chatgpt::fixture_config() {
                Some(config) => crate::chatgpt::fixture_quota_identity(&config).await.map(
                    |(identity, observation)| {
                        native_snapshot(
                            "Chatgpt",
                            &format!("chatgpt:{identity}"),
                            observation,
                            NativeTransport::Chatgpt(Box::new(config)),
                        )
                    },
                ),
                None => None,
            },
        };
        *view.write().unwrap() = snapshot;
        drop(permit);
        tokio::time::sleep(NATIVE_INTERVAL).await;
    }
}

fn native_snapshot(
    provider: &str,
    identity: &str,
    observation: Observation,
    transport: NativeTransport,
) -> NativeSnapshot {
    // Preserve the opaque reservation IDs already persisted by native fixtures.
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    "rproxy-native-fixture-v1".hash(&mut hash);
    identity.hash(&mut hash);
    NativeSnapshot {
        account: QuotaAccountKey {
            provider: provider.to_owned(),
            account: format!("native-fixture-{:016x}", hash.finish()),
            workspace: None,
        },
        observation,
        transport,
    }
}

pub fn unavailable(account: QuotaAccountKey, generation: u64) -> QuotaSnapshot {
    QuotaSnapshot {
        account,
        generation,
        buckets: vec![],
        freshness: Freshness::Unavailable,
        blocks: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_expires_for_new_sessions_before_bound_sessions() {
        let now = Instant::now();
        let context = HostedContext {
            transport: HostedConnection::new(
                HostedProvider::Ollama,
                "fixture-api",
                Some("http://127.0.0.1:8000"),
            )
            .unwrap(),
            account: QuotaAccountKey {
                provider: "Ollama".into(),
                account: "test".into(),
                workspace: None,
            },
            generation: 1,
            catalog: RwLock::new(Catalog::default()),
            key: RwLock::default(),
        };
        let admits = |model, bound, age| {
            context.compatible(model, Protocol::Responses, false, None, bound, now + age)
        };
        assert_eq!(
            admits("exact-model", false, Duration::ZERO),
            Err("catalog_pending")
        );
        {
            let mut catalog = context.catalog.write().unwrap();
            catalog.checked = true;
        }
        assert_eq!(
            admits("exact-model", false, Duration::ZERO),
            Err("catalog_unavailable")
        );
        context.catalog.write().unwrap().data = Some((
            now,
            crate::hosted::models(
                HostedProvider::Ollama,
                &json!({"models": [{"name": "exact-model"}]}),
            )
            .unwrap(),
        ));
        assert!(
            admits(
                "exact-model",
                false,
                CATALOG_LIFETIME - Duration::from_secs(1)
            )
            .is_ok()
        );
        assert_eq!(
            admits("exact-model", false, CATALOG_LIFETIME),
            Err("catalog_stale")
        );
        assert!(admits("exact-model", true, CATALOG_LIFETIME).is_ok());
        assert_eq!(
            admits("exact-model", true, BOUND_CATALOG_LIFETIME),
            Err("catalog_stale")
        );
        assert_eq!(
            admits("exact-model-v2", true, CATALOG_LIFETIME),
            Err("model_not_found")
        );

        context.catalog.write().unwrap().data = Some((now, HashMap::new()));
        assert_eq!(
            admits("exact-model", true, Duration::ZERO),
            Err("model_not_found")
        );
    }

    #[test]
    fn usage_ages_until_a_readable_report_replaces_it() {
        let now = SystemTime::now();
        let later = |seconds| now + Duration::from_secs(seconds);
        let context = HostedContext {
            transport: HostedConnection::new(
                HostedProvider::Openrouter,
                "fixture-api",
                Some("http://127.0.0.1:8000"),
            )
            .unwrap(),
            account: meridian_account("any"),
            generation: 1,
            catalog: RwLock::default(),
            key: RwLock::default(),
        };
        let cache = QuotaCache::default();
        let freshness = |budget, at| context.usage(&cache, budget, at).0.freshness;
        assert_eq!(freshness(Some(20.0), now), Freshness::Unavailable);
        let unlimited = json!({"data": {"limit": null, "usage_monthly": 5}});
        *context.key.write().unwrap() = Some((now, unlimited));
        assert_eq!(freshness(Some(20.0), now), Freshness::Unavailable);
        assert!(cache.invalidate(&context.account, context.generation, now));
        assert_eq!(freshness(Some(20.0), later(120)), Freshness::Fresh);
        assert_eq!(freshness(Some(20.0), later(121)), Freshness::Stale);
        // Each connection applies its own budget to the key they share.
        let left = |budget| context.usage(&cache, budget, now).0.buckets[0].remaining_percent;
        assert_eq!((left(Some(20.0)), left(Some(5.0))), (Some(75.0), Some(0.0)));
        assert_eq!(context.usage(&cache, None, now).1, Some(NO_BUDGET));
        assert!(cache.retire(&context.account, context.generation, now));
        assert_eq!(freshness(Some(20.0), now), Freshness::Unavailable);

        let body = json!({"profiles": [{"id": "work", "fetchedAt": 1,
            "windows": [{"type": "five_hour", "utilization": 0.5}]}]});
        let mut usage = MeridianUsage {
            read_at: Some(now),
            profiles: crate::meridian_usage::parse(&body, now).unwrap(),
            problem: Some("unreadable"),
            ..Default::default()
        };
        let connection = Connection::new(ConnectionProvider::Meridian);
        let of = |usage: &MeridianUsage, at| usage.of(&connection, "claude-opus-5-6", at);
        // A cached read is usable up to the lifetime boundary.
        assert!(matches!(
            of(&usage, later(120)),
            NativeUsage::Known { profile, .. } if profile == "work"
        ));
        assert!(matches!(
            of(&usage, later(121)),
            NativeUsage::Unknown {
                note: "unreadable",
                spends: false
            }
        ));
        usage.profiles.push(usage.profiles[0].clone());
        assert!(matches!(
            of(&usage, now),
            NativeUsage::ProfileRequired { .. }
        ));
    }

    #[test]
    fn a_used_up_seat_stays_so_without_a_current_read() {
        let start = SystemTime::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let millis = |at: SystemTime| {
            let since = at.duration_since(SystemTime::UNIX_EPOCH).unwrap();
            u64::try_from(since.as_millis()).unwrap()
        };
        let seat = |id: &str, used: f64, policy: &str, read: u64| {
            json!({"id": id, "type": "chatgpt", "fetchedAt": millis(at(read)) - 1, "creditsPolicy": policy,
                "windows": [{"type": "five_hour", "utilization": used, "resetsAt": millis(at(3600))},
                            {"type": "seven_day", "utilization": 0.1, "resetsAt": null}]})
        };
        let update = |usage: &mut MeridianUsage, seats: Vec<Value>, read| {
            let body = json!({"profiles": seats});
            let profiles = crate::meridian_usage::parse(&body, at(read)).unwrap();
            usage.update(profiles, at(read));
        };
        let open = Connection::new(ConnectionProvider::Meridian);
        let mut pinned = open.clone();
        pinned.profile = Some("work".into());
        let spends = |usage: &MeridianUsage, connection, seconds| match usage.of(
            connection,
            "gpt-6",
            at(seconds),
        ) {
            NativeUsage::Known { spends, .. }
            | NativeUsage::Unknown { spends, .. }
            | NativeUsage::ProfileRequired { spends } => spends,
        };

        let mut usage = MeridianUsage::default();
        update(&mut usage, vec![seat("work", 1.0, "reserve", 0)], 0);
        for connection in [&open, &pinned] {
            for (seconds, expected) in [
                (0, true),
                (120, true),
                (121, true),
                (3599, true),
                (3600, false),
            ] {
                assert_eq!(spends(&usage, connection, seconds), expected, "{seconds}");
            }
            // The usage itself is unknown by then.
            assert!(matches!(
                usage.of(connection, "gpt-6", at(121)),
                NativeUsage::Unknown { note: NOT_READ, .. }
            ));
        }
        // Reads that stop, or leave the profile out, change nothing.
        usage.forget_reading(at(200));
        assert!(spends(&usage, &open, 200) && spends(&usage, &pinned, 200));
        update(&mut usage, vec![seat("home", 0.1, "reserve", 210)], 210);
        assert!(!spends(&usage, &open, 210) && spends(&usage, &pinned, 210));

        // With several seats the used-up ones count by the same rule, however old.
        let both = |usage: &mut MeridianUsage, home: f64, policy: &str| {
            let seats = vec![
                seat("work", 1.0, policy, 220),
                seat("home", home, "never", 220),
            ];
            update(usage, seats, 220);
        };
        for (home, policy, expected) in [
            (0.1, "reserve", false),
            (1.0, "reserve", true),
            (0.1, "immediately", true),
            (1.0, "never", false),
        ] {
            let mut independent = MeridianUsage::default();
            both(&mut independent, home, policy);
            for seconds in [220, 341] {
                assert_eq!(
                    spends(&independent, &open, seconds),
                    expected,
                    "{home} {policy} {seconds}"
                );
            }
        }
        update(&mut usage, vec![seat("work", 0.1, "reserve", 230)], 230);
        assert!(!spends(&usage, &open, 230) && !spends(&usage, &pinned, 230));
        // No profile whose ID cannot be sent is ever pinned.
        update(&mut usage, vec![seat("a\nb", 0.1, "reserve", 240)], 240);
        assert!(matches!(
            usage.of(&open, "gpt-6", at(240)),
            NativeUsage::Unknown {
                note: ODD_ID,
                spends: false
            }
        ));
    }

    #[test]
    fn status_keeps_stale_but_never_ambiguous_profiles() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        let runtime = ProviderRuntime::default();
        let settings = serde_json::from_value(json!({
            "version": 1,
            "connections": {"native": {"provider": "meridian"}},
            "routes": {"smart": {"targets": [{"connection": "native", "model": "claude-opus-5-6"}]}}
        }))
        .unwrap();
        let view = |at| {
            runtime
                .projection(&settings, &HashMap::new(), &QuotaCache::default(), at)
                .unwrap()
                .view(at)
                .unwrap()
        };
        let profile = |id| {
            json!({"id": id, "fetchedAt": 1799000, "windows": [
                {"type": "five_hour", "utilization": 0.1},
                {"type": "seven_day_opus", "utilization": 0.2},
                {"type": "seven_day_sonnet", "utilization": 0.3}
            ]})
        };
        let update = |profiles: Vec<Value>| {
            let body = json!({"profiles": profiles});
            let readings = crate::meridian_usage::parse(&body, now).unwrap();
            runtime.meridian.write().unwrap().update(readings, now);
        };
        update(vec![profile("alice")]);
        assert_eq!(view(now).targets[0].windows.len(), 2);
        let stale = view(now + Duration::from_secs(121));
        assert_eq!(stale.freshness, "stale");
        assert_eq!(stale.observed_at_ms, Some(1799000));
        update(vec![profile("alice"), profile("bob")]);
        let unknown = view(now);
        assert!(unknown.targets[0].windows.is_empty());
        assert_eq!(unknown.freshness, "unavailable");
        assert_eq!(unknown.targets[0].waiting_for_usage, None);
    }

    fn gpt_status_fixture(read: SystemTime, seats: Value) -> (ProviderRuntime, Settings) {
        let cfg = serde_json::from_value(json!({
            "version": 1,
            "connections": {"native": {"provider": "meridian", "allow_paid": true}},
            "routes": {
                "free": {"targets": [{"connection": "native", "model": "gpt-6"}]},
                "paid": {"allow_paid": true, "targets": [{"connection": "native", "model": "gpt-6"}]}
            }
        }))
        .unwrap();
        let runtime = ProviderRuntime::default();
        let profiles = crate::meridian_usage::parse(&json!({"profiles": seats}), read).unwrap();
        runtime.meridian.write().unwrap().update(profiles, read);
        (runtime, cfg)
    }

    #[test]
    fn status_partial_gpt_report_preserves_only_verified_limits() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        for (policy, window, used, blocked) in [
            ("never", "five_hour", 0.1, [None, None]),
            ("never", "seven_day", 1.0, [Some(true), None]),
            ("immediately", "five_hour", 1.0, [Some(true), None]),
        ] {
            let seats = json!([{"id":"a", "type":"chatgpt", "fetchedAt":1799000,
                "creditsPolicy":policy, "windows":[{"type":window,"utilization":used}]}]);
            let (runtime, cfg) = gpt_status_fixture(now, seats);
            let view = runtime
                .projection(&cfg, &HashMap::new(), &QuotaCache::default(), now)
                .unwrap()
                .view(now)
                .unwrap();
            assert_eq!(view.freshness, "unavailable", "{policy} {window}");
            assert_eq!(view.observed_at_ms, None);
            for (target, block) in view.targets.iter().zip(blocked) {
                assert_eq!(target.freshness, "unavailable");
                assert_eq!(target.observed_at_ms, None);
                assert_eq!(target.blocked, block);
                assert_eq!(target.waiting_for_usage, Some(false));
                assert_eq!(target.windows.len(), 1);
                assert_eq!(target.windows[0].freshness, "fresh");
                assert_eq!(target.windows[0].observed_at_ms, Some(1799000));
            }
        }
    }

    #[test]
    fn status_ambiguous_seats_preserve_only_confirmed_spending_blocks() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        for (policy, blocked) in [("immediately", Some(true)), ("reserve", None)] {
            let seats = json!([
                {"id": "a", "type": "chatgpt", "fetchedAt": 1799000, "creditsPolicy": policy,
                 "windows": [{"type": "five_hour", "utilization": 1, "resetsAt": 1801000}]},
                {"id": "b", "type": "chatgpt", "fetchedAt": 1799000,
                 "windows": [{"type": "five_hour", "utilization": 0.1}]}
            ]);
            let (runtime, cfg) = gpt_status_fixture(now, seats);
            let view = runtime
                .projection(&cfg, &HashMap::new(), &QuotaCache::default(), now)
                .unwrap()
                .view(now)
                .unwrap();
            assert_eq!(view.targets[0].blocked, blocked);
            assert_eq!(view.targets[1].blocked, None);
            assert_eq!(view.expires_at_ms, blocked.map(|_| 1801000));
            assert_eq!(view.targets[0].waiting_for_usage, Some(blocked.is_none()));
            assert_eq!(view.targets[1].waiting_for_usage, Some(false));
            for target in view.targets {
                assert!(target.windows.is_empty());
                assert_eq!(target.freshness, "unavailable");
            }
        }
    }

    #[test]
    fn status_stale_and_remembered_exhaustion_expire_at_reset() {
        let read = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        let now = read + Duration::from_secs(121);
        let reset = now + Duration::from_secs(1);
        let seats = json!([{"id": "a", "type": "chatgpt", "fetchedAt": 1799000,
            "creditsPolicy": "reserve",
            "windows": [{"type": "five_hour", "utilization": 1, "resetsAt": 1922000},
                        {"type": "seven_day", "utilization": 0.1}]}]);
        let (runtime, cfg) = gpt_status_fixture(read, seats);
        for expected in ["stale", "unavailable"] {
            let projection = runtime
                .projection(&cfg, &HashMap::new(), &QuotaCache::default(), now)
                .unwrap();
            let view = projection.view(now).unwrap();
            assert_eq!(view.freshness, expected);
            assert_eq!(view.targets[0].blocked, Some(true));
            assert_eq!(view.expires_at_ms, Some(1922000));
            let expired = projection.view(reset).unwrap();
            assert_eq!(expired.targets[0].blocked, None);
            assert_eq!(expired.targets[0].waiting_for_usage, None);
            runtime.meridian.write().unwrap().forget_reading(now);
        }
    }

    #[test]
    fn status_expires_no_credit_policy_without_windows() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        let seats = json!([{"id":"a", "type":"chatgpt", "fetchedAt":1681000,
                            "creditsPolicy":"never", "windows":[]}]);
        let (runtime, cfg) = gpt_status_fixture(now, seats);
        let project = |at| {
            runtime
                .projection(&cfg, &HashMap::new(), &QuotaCache::default(), at)
                .unwrap()
        };
        let projection = project(now);
        let boundary = now + Duration::from_secs(1);
        let view = projection.view(boundary).unwrap();
        assert_eq!(view.targets[0].waiting_for_usage, Some(false));
        assert_eq!(view.expires_at_ms, Some(1801001));
        let later = boundary + Duration::from_millis(1);
        assert_eq!(
            projection.view(later).unwrap().targets[0].waiting_for_usage,
            None
        );
        let refreshed = project(later).view(later).unwrap();
        assert_eq!(refreshed.targets[0].waiting_for_usage, Some(true));
        assert_eq!(refreshed.targets[1].waiting_for_usage, Some(false));
    }

    #[test]
    fn status_stale_plan_spent_does_not_invent_a_block() {
        let read = SystemTime::UNIX_EPOCH + Duration::from_secs(1800);
        let seats = json!([{"id": "a", "type": "chatgpt", "fetchedAt": 1799000,
            "creditsPolicy": "never", "planSpent": true,
            "windows": [{"type": "five_hour", "utilization": 0.1},
                        {"type": "seven_day", "utilization": 0.1}]}]);
        let (runtime, cfg) = gpt_status_fixture(read, seats);
        let view = |at| {
            runtime
                .projection(&cfg, &HashMap::new(), &QuotaCache::default(), at)
                .unwrap()
                .view(at)
                .unwrap()
        };
        assert_eq!(view(read).targets[0].blocked, Some(true));
        let boundary = view(read + Duration::from_secs(120));
        assert_eq!(boundary.targets[0].blocked, Some(true));
        assert_eq!(boundary.expires_at_ms, Some(1920001));
        let stale = view(read + Duration::from_secs(121));
        assert_eq!(stale.freshness, "stale");
        assert_eq!(stale.targets[0].windows.len(), 2);
        assert_eq!(stale.targets[0].blocked, None);
    }

    #[test]
    fn retired_key_cannot_supply_a_budget() {
        let now = SystemTime::now();
        let account = meridian_account("test");
        let context = HostedContext {
            transport: HostedConnection::new(
                HostedProvider::Openrouter,
                "fixture-api",
                Some("http://127.0.0.1:8000"),
            )
            .unwrap(),
            account: account.clone(),
            generation: 1,
            catalog: RwLock::default(),
            key: RwLock::new(Some((
                now,
                json!({"data": {"limit": null, "usage_monthly": 5}}),
            ))),
        };
        let cache = QuotaCache::default();
        let reading = || context.active_usage(&cache, Some(10.), now);
        assert!(reading().is_none());
        assert!(cache.invalidate(&account, 1, now));
        assert_eq!(reading().unwrap().0.buckets[0].remaining_percent, Some(50.));
        assert!(cache.retire(&account, 1, now));
        assert!(reading().is_none());
        assert!(cache.invalidate(&account, 2, now));
        assert!(reading().is_none());
    }

    #[test]
    fn failing_reads_back_off() {
        let delays = |interval: u64, first: u64| {
            [0, 1, 2, 3, 9, u32::MAX].map(|failures| {
                let secs = Duration::from_secs;
                pause(secs(interval), secs(first), failures).as_secs()
            })
        };
        // One failed read is made up for before the last good one is stale.
        assert_eq!(delays(30, 30), [30, 30, 60, 120, 120, 120]);
        assert_eq!(delays(60, 30), [60, 30, 60, 120, 120, 120]);
        assert_eq!(delays(60, 8), [60, 8, 16, 32, 120, 120]);
    }
}

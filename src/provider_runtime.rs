use crate::{
    Proxy,
    hosted::{HostedConnection, HostedError, HostedProvider, ModelCapabilities, Protocol},
    quota::{Freshness, Observation, QuotaAccountKey, QuotaSnapshot, ReadError},
    settings::{Connection, ConnectionProvider, Settings},
};
use rig_core::providers::openai::OpenAIConfig;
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
}

impl HostedContext {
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
        let included = provider != HostedProvider::Openrouter
            && connection.included_only_confirmed
            && fixture.is_some();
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
        let mut identity = String::from("hosted-v1-");
        for byte in digest.finalize() {
            write!(identity, "{byte:02x}").expect("writing to a String cannot fail");
        }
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

#[derive(Clone, Default)]
pub struct ProviderRuntime {
    hosted: Arc<RwLock<HashMap<QuotaAccountKey, Arc<HostedContext>>>>,
    native: Arc<RwLock<HashMap<NativeKey, NativeView>>>,
    paid_go: Arc<Mutex<HashSet<QuotaAccountKey>>>,
}

impl ProviderRuntime {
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
        check_budget(connection)?;
        self.hosted
            .read()
            .unwrap()
            .get(&identity)
            .cloned()
            .ok_or("catalog_pending")
    }

    pub fn native(&self, connection: &Connection) -> Option<NativeSnapshot> {
        let key = NativeKey::for_connection(connection)?;
        let view = self.native.read().unwrap().get(&key).cloned()?;
        view.read().unwrap().clone()
    }

    pub fn record_paid_go(&self, account: QuotaAccountKey) {
        self.paid_go.lock().unwrap().insert(account);
    }

    pub async fn run(&self, proxy: &Proxy) {
        let catalogs = Arc::new(Semaphore::new(8));
        let quota = Arc::new(Semaphore::new(8));
        let mut tasks = JoinSet::new();
        let mut hosted_tasks = HashMap::new();
        let mut native_tasks = HashMap::new();
        let mut generation = 0;
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            while tasks.try_join_next().is_some() {}
            let Ok(settings) = crate::settings::load() else {
                continue;
            };
            let (hosted, native) = desired(&settings);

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
                    });
                    entries.insert(account.clone(), context.clone());
                    let task = tasks.spawn(refresh_hosted(
                        context,
                        proxy.quota.clone(),
                        spec.fixture.is_some(),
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
        }
    }
}

/// Nothing reads what a connection spent yet, so a budget cannot be checked.
fn check_budget(connection: &Connection) -> Result<(), &'static str> {
    match connection.monthly_budget_usd {
        Some(_) => Err("budget_unverified"),
        None => Ok(()),
    }
}

fn desired(settings: &Settings) -> (HashMap<QuotaAccountKey, HostedSpec>, HashSet<NativeKey>) {
    let mut hosted = HashMap::new();
    let mut native = HashSet::new();
    for route in settings.routes.values() {
        for target in route.all_targets() {
            let Some(connection) = settings.connections.get(&target.connection) else {
                continue;
            };
            if let Some(key) = NativeKey::for_connection(connection) {
                native.insert(key);
            }
            if let Ok(spec) = HostedSpec::new(connection, connection.allow_paid && route.allow_paid)
            {
                hosted.insert(spec.account.clone(), spec);
            }
        }
    }
    (hosted, native)
}

async fn refresh_hosted(
    context: Arc<HostedContext>,
    quota: crate::quota::QuotaCache,
    fixture: bool,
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
            if !fixture {
                return;
            }
            let interval = if context.transport.provider() == HostedProvider::Ollama {
                Duration::from_secs(60)
            } else {
                Duration::from_secs(30)
            };
            loop {
                let transport = context.transport.clone();
                let quota_reads = quota_reads.clone();
                quota
                    .get_or_refresh(
                        context.account.clone(),
                        context.generation,
                        SystemTime::now(),
                        interval,
                        SystemTime::now,
                        move || async move {
                            let _permit = quota_reads
                                .acquire()
                                .await
                                .expect("runtime owns quota semaphore");
                            transport.quota().await.map_err(|error| ReadError {
                                retry_at: match error {
                                    HostedError::Throttled { retry_at }
                                    | HostedError::Exhausted { retry_at } => retry_at,
                                    _ => None,
                                },
                            })
                        },
                    )
                    .await;
                tokio::time::sleep(interval).await;
            }
        }
    );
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
}

use crate::{
    Proxy, api_error,
    hosted::{HostedConnection, HostedError, HostedProvider, Protocol},
    quota::{QuotaAccountKey, QuotaSnapshot, ReadError, Scope, Window},
    route_policy::{self, BillingEligibility, Candidate},
    session_routes::{Reservation, SessionKey, Target},
    settings::{ConnectionProvider, NamedTarget, RouteMode, Settings},
};
use axum::{
    Json,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use std::{
    hash::{BuildHasher, Hash, Hasher},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

enum Transport {
    Hosted(HostedConnection),
    Native(crate::settings::Provider),
    MeridianFixture { profile: String, generation: String },
    ChatgptFixture(Box<rig_core::providers::openai::OpenAIConfig>),
}
static PAID_GO_ACCOUNTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<QuotaAccountKey>>,
> = std::sync::LazyLock::new(Default::default);

struct OptionTarget {
    spec: NamedTarget,
    transport: Transport,
    candidate: Candidate,
    snapshot: QuotaSnapshot,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn generation(key: &str) -> String {
    static HASHER: std::sync::OnceLock<std::collections::hash_map::RandomState> =
        std::sync::OnceLock::new();
    format!(
        "{:016x}",
        HASHER.get_or_init(Default::default).hash_one(key)
    )
}
fn fixture_generation(identity: &str) -> String {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    "rproxy-native-fixture-v1".hash(&mut hash);
    identity.hash(&mut hash);
    format!("native-fixture-{:016x}", hash.finish())
}
fn error(status: StatusCode, message: &str) -> Response {
    api_error(status, "api_error", message)
}
fn mode_name(mode: RouteMode) -> &'static str {
    match mode {
        RouteMode::Default => "default",
        RouteMode::Pinned => "pinned",
        RouteMode::Intelligent => "intelligent",
        RouteMode::Saving => "saving",
    }
}
fn grants(item: &OptionTarget) -> Vec<Reservation> {
    item.snapshot
        .buckets
        .iter()
        .filter(|b| {
            matches!(&b.scope, Scope::Account)
                || matches!(&b.scope, Scope::Models(m) if m.contains(&item.spec.model))
        })
        .filter_map(|b| {
            let allowance = match b.window {
                Window::FiveHour => Some(item.candidate.policy.five_hour),
                Window::Weekly => Some(item.candidate.policy.weekly),
                Window::Monthly => Some(item.candidate.policy.monthly),
                Window::Unknown => item.candidate.policy.other,
            }?;
            Some(Reservation {
                bucket: b.id.clone(),
                allowance,
                reset_at: b
                    .reset_at
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs()),
            })
        })
        .collect()
}
fn target(item: &OptionTarget, alias: &str, mode: RouteMode) -> Target {
    Target::new(
        &item.spec.connection,
        &item.candidate.reservation_account,
        &item.spec.model,
        item.spec.effort.as_deref().unwrap_or(""),
        mode_name(mode),
        alias,
    )
}
fn choose(
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    skip: Option<usize>,
) -> Option<usize> {
    let candidates: Vec<_> = items
        .iter()
        .map(|x| {
            let mut c = x.candidate.clone();
            if skip.is_some_and(|s| {
                items[s].candidate.reservation_account == c.reservation_account
                    && items[s].spec.model == x.spec.model
            }) {
                c.billing = BillingEligibility::Excluded;
            }
            c
        })
        .collect();
    let snapshots: Vec<_> = items.iter().map(|x| x.snapshot.clone()).collect();
    route_policy::select_route(mode, &candidates, &snapshots, counts, SystemTime::now()).selected
}
async fn prepare(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    mode: RouteMode,
    requires_tools: bool,
) -> Vec<OptionTarget> {
    let Some(route) = settings.routes.get(name) else {
        return vec![];
    };
    if mode == RouteMode::Pinned && route.targets(mode).len() != 1 {
        return vec![];
    }
    let mut out = Vec::new();
    for spec in route.targets(mode) {
        let Some(c) = settings.connections.get(&spec.connection) else {
            continue;
        };
        if mode != RouteMode::Default {
            let fixture = match c.provider {
                ConnectionProvider::Meridian => {
                    if let Some(profile) = &c.profile
                        && spec.model != "auto"
                    {
                        crate::meridian::fixture_quota_identity(proxy, profile)
                            .await
                            .map(|(generation, observation)| {
                                (
                                    format!("meridian:{}:{}", profile, generation),
                                    observation,
                                    Transport::MeridianFixture {
                                        profile: profile.clone(),
                                        generation,
                                    },
                                )
                            })
                    } else {
                        None
                    }
                }
                ConnectionProvider::Chatgpt => {
                    if let Some(config) = crate::chatgpt::fixture_config() {
                        crate::chatgpt::fixture_quota_identity(&config).await.map(
                            |(identity, observation)| {
                                (
                                    format!("chatgpt:{}", identity),
                                    observation,
                                    Transport::ChatgptFixture(Box::new(config)),
                                )
                            },
                        )
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some((identity, observation, transport)) = fixture {
                let id = fixture_generation(&identity);
                let account = QuotaAccountKey {
                    provider: format!("{:?}", c.provider),
                    account: id.clone(),
                    workspace: None,
                };
                let snapshot = QuotaSnapshot {
                    account: account.clone(),
                    generation: 1,
                    buckets: observation.buckets,
                    freshness: observation.freshness,
                    blocks: vec![],
                };
                out.push(OptionTarget {
                    spec: spec.clone(),
                    transport,
                    candidate: Candidate {
                        account,
                        reservation_account: id,
                        model: spec.model.clone(),
                        billing: BillingEligibility::Included,
                        policy: route.policy.clone(),
                    },
                    snapshot,
                });
                continue;
            }
        }
        let native = match c.provider {
            ConnectionProvider::Meridian if c.profile.is_none() => {
                Some(crate::settings::Provider::Meridian)
            }
            ConnectionProvider::Chatgpt => Some(crate::settings::Provider::Chatgpt),
            _ => None,
        };
        if let Some(provider) = native {
            // Authentication scope cannot yet be pinned safely across requests.
            if mode != RouteMode::Default {
                continue;
            }
            let account = QuotaAccountKey {
                provider: provider.to_string(),
                account: spec.connection.clone(),
                workspace: None,
            };
            let snapshot = QuotaSnapshot {
                account: account.clone(),
                generation: 0,
                buckets: vec![],
                freshness: crate::quota::Freshness::Unavailable,
                blocks: vec![],
            };
            out.push(OptionTarget {
                spec: spec.clone(),
                transport: Transport::Native(provider),
                candidate: Candidate {
                    account,
                    reservation_account: spec.connection.clone(),
                    model: spec.model.clone(),
                    billing: BillingEligibility::Included,
                    policy: route.policy.clone(),
                },
                snapshot,
            });
            continue;
        }
        let provider = match c.provider {
            ConnectionProvider::Ollama => HostedProvider::Ollama,
            ConnectionProvider::OpencodeGo => HostedProvider::Go,
            _ => continue,
        };
        // Live included-only billing cannot be tied to a verified workspace yet.
        // Synthetic fixture credentials provide an isolated proof context.
        let paid = c.allow_paid && route.allow_paid;
        let fixture = std::env::var("RPROXY_QUOTA_TEST_BASE_URL").ok();
        if !paid && !(c.included_only_confirmed && fixture.is_some()) {
            continue;
        }
        let Some(key) = c.key_env().and_then(|v| std::env::var(v).ok()) else {
            continue;
        };
        let Ok(transport) = HostedConnection::new(provider, &key, fixture.as_deref()) else {
            continue;
        };
        let Ok(catalog) = transport.catalog().await else {
            continue;
        };
        let eligible = match provider {
            HostedProvider::Ollama => {
                catalog
                    .get("models")
                    .and_then(Value::as_array)
                    .is_some_and(|models| {
                        models.iter().any(|m| {
                            m.get("name").and_then(Value::as_str) == Some(spec.model.as_str())
                        })
                    })
            }
            HostedProvider::Go => {
                catalog
                    .get("data")
                    .and_then(Value::as_array)
                    .is_some_and(|models| {
                        models.iter().any(|m| {
                            m.get("id").and_then(Value::as_str) == Some(spec.model.as_str())
                                && m.get("type").and_then(Value::as_str) == Some("chat")
                                && ["input", "output"].iter().all(|side| {
                                    m.pointer(&format!("/modalities/{side}"))
                                        .and_then(Value::as_array)
                                        .is_some_and(|a| {
                                            a.iter().any(|v| v.as_str() == Some("text"))
                                        })
                                })
                                && (!requires_tools
                                    || m.pointer("/capabilities/tools/supported")
                                        .and_then(Value::as_bool)
                                        == Some(true))
                                && spec.effort.as_ref().is_none_or(|effort| {
                                    m.pointer("/capabilities/reasoning/effort")
                                        .or_else(|| m.pointer("/capabilities/reasoning/efforts"))
                                        .and_then(Value::as_array)
                                        .is_some_and(|a| {
                                            a.iter().any(|v| v.as_str() == Some(effort))
                                        })
                                })
                        })
                    })
            }
        };
        if !eligible {
            continue;
        }
        let id = generation(&format!("{:?}:{}", provider, key));
        let account = QuotaAccountKey {
            provider: format!("{:?}", provider),
            account: id.clone(),
            workspace: None,
        };
        if provider == HostedProvider::Go
            && !paid
            && PAID_GO_ACCOUNTS.lock().unwrap().contains(&account)
        {
            continue;
        }
        let snapshot = if fixture.is_some() {
            let fetcher = transport.clone();
            proxy
                .quota
                .get_or_refresh(
                    account.clone(),
                    1,
                    SystemTime::now(),
                    Duration::from_secs(if provider == HostedProvider::Ollama {
                        60
                    } else {
                        30
                    }),
                    SystemTime::now,
                    move || async move {
                        fetcher.quota().await.map_err(|err| ReadError {
                            retry_at: match err {
                                HostedError::Throttled { retry_at }
                                | HostedError::GoQuota { retry_at } => retry_at,
                                _ => None,
                            },
                        })
                    },
                )
                .await
        } else {
            QuotaSnapshot {
                account: account.clone(),
                generation: 1,
                buckets: vec![],
                freshness: crate::quota::Freshness::Unavailable,
                blocks: vec![],
            }
        };
        out.push(OptionTarget {
            spec: spec.clone(),
            transport: Transport::Hosted(transport),
            candidate: Candidate {
                account,
                reservation_account: id,
                model: spec.model.clone(),
                billing: if c.allow_paid && route.allow_paid {
                    BillingEligibility::PaidAllowed
                } else {
                    BillingEligibility::Included
                },
                policy: route.policy.clone(),
            },
            snapshot,
        });
    }
    out
}
fn portable(payload: &Map<String, Value>) -> bool {
    if ["previous_response_id", "conversation", "prompt"]
        .iter()
        .any(|k| payload.get(*k).is_some_and(|v| !v.is_null()))
        || payload.get("store") == Some(&Value::Bool(true))
    {
        return false;
    }
    let Some(input) = payload.get("input") else {
        // A Messages tool result may depend on an upstream-only call.
        fn has_tool(value: &Value) -> bool {
            match value {
                Value::Array(values) => values.iter().any(has_tool),
                Value::Object(object) => {
                    object
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|t| matches!(t, "tool_use" | "tool_result"))
                        || object.values().any(has_tool)
                }
                _ => false,
            }
        }
        return payload
            .get("messages")
            .is_some_and(|v| v.is_array() && !has_tool(v));
    };
    if input.is_string() {
        return true;
    }
    let Some(items) = input.as_array() else {
        return false;
    };
    let mut calls = std::collections::HashSet::new();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some(
                "item_reference" | "reasoning" | "custom_tool_call" | "custom_tool_call_output",
            ) => return false,
            Some("function_call") => {
                let Some(id) = item.get("call_id").and_then(Value::as_str) else {
                    return false;
                };
                calls.insert(id);
            }
            Some("function_call_output")
                if !item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| calls.contains(id)) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}
fn definitive(err: &HostedError) -> bool {
    matches!(
        err,
        HostedError::InvalidRequest
            | HostedError::Unauthorized
            | HostedError::Forbidden
            | HostedError::Payment
            | HostedError::Throttled { .. }
            | HostedError::GoQuota { .. }
    )
}
fn retryable(err: &HostedError, payload: &Map<String, Value>) -> bool {
    matches!(
        err,
        HostedError::Throttled { .. } | HostedError::GoQuota { .. }
    ) && portable(payload)
}
fn upstream_error(err: HostedError) -> Response {
    let (status, message) = match err {
        HostedError::InvalidRequest => (StatusCode::BAD_REQUEST, "Upstream rejected the request."),
        HostedError::Unauthorized | HostedError::Forbidden => {
            (StatusCode::BAD_GATEWAY, "Upstream authorization failed.")
        }
        HostedError::Payment => (
            StatusCode::PAYMENT_REQUIRED,
            "Upstream payment is required.",
        ),
        HostedError::Throttled { .. } | HostedError::GoQuota { .. } => (
            StatusCode::TOO_MANY_REQUESTS,
            "Upstream quota is exhausted.",
        ),
        _ => (StatusCode::BAD_GATEWAY, "Upstream request failed."),
    };
    error(status, message)
}
fn metadata(headers: &HeaderMap) -> Option<(SessionKey, bool)> {
    let id = headers.get("x-rproxy-session")?.to_str().ok()?;
    let state = headers.get("x-rproxy-session-state")?.to_str().ok()?;
    let client = headers
        .get("x-rproxy-client")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("client");
    if id.is_empty() || id.len() > 256 || client.is_empty() || client.len() > 64 {
        return None;
    }
    Some((
        SessionKey::new(client, id),
        match state {
            "new" => false,
            "continue" => true,
            _ => return None,
        },
    ))
}
async fn send(
    proxy: &Proxy,
    item: &OptionTarget,
    uri: &Uri,
    headers: &HeaderMap,
    mut payload: Map<String, Value>,
) -> Result<Response, HostedError> {
    payload.insert("model".into(), Value::String(item.spec.model.clone()));
    if let Some(effort) = &item.spec.effort {
        payload.insert("reasoning".into(), json!({"effort":effort}));
    }
    let protocol = if uri.path() == "/v1/messages" {
        Protocol::Messages
    } else {
        Protocol::Responses
    };
    let fixture_response = match &item.transport {
        Transport::MeridianFixture {
            profile,
            generation,
        } => {
            let mut pinned = headers.clone();
            crate::strip_hop_headers(&mut pinned);
            let Ok(value) = axum::http::HeaderValue::from_str(profile) else {
                return Err(HostedError::InvalidResponse);
            };
            pinned.insert("x-meridian-profile", value);
            let target = crate::settings::Target {
                provider: crate::settings::Provider::Meridian,
                model: item.spec.model.clone(),
            };
            let response = crate::routing::attempt(
                proxy,
                &target,
                "named",
                uri,
                &pinned,
                payload.clone(),
                None,
            )
            .await
            .expect("no target is skipped")
            .0;
            if (response.status().is_success()
                || response.status() == StatusCode::TOO_MANY_REQUESTS)
                && !crate::meridian::fixture_profile_matches(
                    response.headers(),
                    profile,
                    generation,
                )
            {
                return Err(HostedError::InvalidResponse);
            }
            Some(response)
        }
        Transport::ChatgptFixture(config) => Some(
            crate::chatgpt::fixture_responses_with_config(
                &item.spec.model,
                headers,
                payload.clone(),
                config.as_ref().clone(),
            )
            .await,
        ),
        _ => None,
    };
    if let Some(mut response) = fixture_response {
        response.headers_mut().remove("x-meridian-served-profile");
        response
            .headers_mut()
            .remove("x-meridian-credential-generation");
        return match response.status() {
            StatusCode::TOO_MANY_REQUESTS
                if response
                    .extensions()
                    .get::<crate::routing::NoFallback>()
                    .is_none() =>
            {
                Err(HostedError::Throttled { retry_at: None })
            }
            StatusCode::BAD_REQUEST => Err(HostedError::InvalidRequest),
            StatusCode::UNAUTHORIZED => Err(HostedError::Unauthorized),
            StatusCode::FORBIDDEN => Err(HostedError::Forbidden),
            StatusCode::PAYMENT_REQUIRED => Err(HostedError::Payment),
            status if status.is_success() => Ok(response),
            _ => Err(HostedError::InvalidResponse),
        };
    }
    if let Transport::Native(provider) = &item.transport {
        let target = crate::settings::Target {
            provider: *provider,
            model: item.spec.model.clone(),
        };
        return Ok(
            crate::routing::attempt(proxy, &target, "named", uri, headers, payload, None)
                .await
                .expect("no target is skipped")
                .0,
        );
    }
    let Transport::Hosted(transport) = &item.transport else {
        unreachable!()
    };
    let session = headers
        .get("x-opencode-session")
        .or_else(|| headers.get("session-id"))
        .or_else(|| headers.get("session_id"))
        .or_else(|| headers.get("x-session-affinity"))
        .or_else(|| headers.get("x-rproxy-session"))
        .and_then(|v| v.to_str().ok());
    let response = match transport
        .inference(protocol, Value::Object(payload), session)
        .await
    {
        Ok(response) => response,
        Err(err) => {
            if let HostedError::GoQuota { retry_at } = &err {
                proxy.quota.block(
                    &item.candidate.account,
                    item.snapshot.generation,
                    None,
                    *retry_at,
                    SystemTime::now(),
                );
            }
            return Err(err);
        }
    };
    let status = response.status();
    let content_type = response.headers().get("content-type").cloned();
    let mut observer = crate::hosted::PaidObserver::default();
    let observe_paid = transport.provider() == HostedProvider::Go
        && item.candidate.billing == BillingEligibility::Included;
    let account = item.candidate.account.clone();
    let stream = response.bytes_stream().inspect(move |chunk| {
        if observe_paid && chunk.as_ref().is_ok_and(|bytes| observer.observe(bytes)) {
            PAID_GO_ACCOUNTS.lock().unwrap().insert(account.clone());
        }
    });
    let mut result = Response::new(Body::from_stream(stream));
    *result.status_mut() = status;
    result.headers_mut().insert(
        "x-rproxy-route",
        axum::http::HeaderValue::from_static("named"),
    );
    result.headers_mut().insert(
        "x-rproxy-provider",
        axum::http::HeaderValue::from_static(match transport.provider() {
            HostedProvider::Go => "opencode-go",
            HostedProvider::Ollama => "ollama-cloud",
        }),
    );
    if let Ok(model) = axum::http::HeaderValue::from_str(&item.spec.model) {
        result.headers_mut().insert("x-rproxy-model", model);
    }
    if let Some(value) = content_type {
        result.headers_mut().insert("content-type", value);
    }
    Ok(result)
}
pub async fn inference(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
) -> Response {
    let requested_metadata = metadata(headers);
    let existing_mode = requested_metadata
        .as_ref()
        .and_then(|(key, _)| proxy.sessions.as_ref()?.get_at(key, now()))
        .and_then(|binding| match binding.target.mode.as_str() {
            "default" => Some(RouteMode::Default),
            "pinned" => Some(RouteMode::Pinned),
            "intelligent" => Some(RouteMode::Intelligent),
            "saving" => Some(RouteMode::Saving),
            _ => None,
        });
    let mode = existing_mode.unwrap_or_else(|| settings.effective_mode(name, None));
    let requires_tools = payload
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let mut items = prepare(proxy, settings, name, mode, requires_tools).await;
    let coding_id = [
        "x-opencode-session",
        "session-id",
        "session_id",
        "x-session-affinity",
        "x-rproxy-session",
    ]
    .iter()
    .any(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| !s.is_empty() && s.len() <= 256)
    });
    if !coding_id {
        items.retain(
            |i| !matches!(&i.transport, Transport::Hosted(t) if t.provider() == HostedProvider::Go),
        );
    }
    if uri.path() == "/v1/messages" && !crate::routing::messages_alias(settings, name) {
        return error(StatusCode::BAD_REQUEST, "This route requires Responses.");
    }
    if uri.path() == "/v1/responses"
        && !crate::routing::messages_alias(settings, name)
        && !portable(&payload)
    {
        return error(
            StatusCode::BAD_REQUEST,
            "This route requires portable history.",
        );
    }
    let metadata = if mode == RouteMode::Default {
        None
    } else {
        metadata(headers)
    };
    if metadata.is_none() && mode != RouteMode::Default {
        items = prepare(proxy, settings, name, RouteMode::Default, requires_tools).await;
        if !coding_id {
            items.retain(|i| !matches!(&i.transport, Transport::Hosted(t) if t.provider() == HostedProvider::Go));
        }
    }
    if items.is_empty() {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No eligible route is available.",
        );
    }
    let Some((key, continuation)) = metadata else {
        let Some(i) = choose(&items, RouteMode::Default, &Default::default(), None) else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No eligible route is available.",
            );
        };
        return match send(proxy, &items[i], uri, headers, payload.clone()).await {
            Ok(response)
                if response.status() == StatusCode::TOO_MANY_REQUESTS
                    && response
                        .extensions()
                        .get::<crate::routing::NoFallback>()
                        .is_none()
                    && portable(&payload) =>
            {
                if let Some(next) = choose(&items, RouteMode::Default, &Default::default(), Some(i))
                {
                    send(proxy, &items[next], uri, headers, payload)
                        .await
                        .unwrap_or_else(upstream_error)
                } else {
                    response
                }
            }
            Ok(response) => response,
            Err(err) if retryable(&err, &payload) => {
                if let Some(next) = choose(&items, RouteMode::Default, &Default::default(), Some(i))
                {
                    send(proxy, &items[next], uri, headers, payload)
                        .await
                        .unwrap_or_else(upstream_error)
                } else {
                    upstream_error(err)
                }
            }
            Err(err) => upstream_error(err),
        };
    };
    let Some(sessions) = &proxy.sessions else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Session routing is unavailable.",
        );
    };
    let _guard = sessions.acquire_start(&key).await;
    let mut created = false;
    let binding = sessions.begin_or_resume(
        &key,
        name,
        mode_name(mode),
        continuation,
        now(),
        |counts, old| {
            if let Some(old) = old {
                return items
                    .iter()
                    .find(|x| target(x, name, mode) == old.target)
                    .map(|item| (old.target.clone(), grants(item)));
            }
            created = true;
            let i = choose(&items, mode, counts, None)?;
            Some((target(&items[i], name, mode), grants(&items[i])))
        },
    );
    let Ok(binding) = binding else {
        return error(
            StatusCode::CONFLICT,
            "Session route is unavailable; start a new session.",
        );
    };
    let Some(mut i) = items
        .iter()
        .position(|x| target(x, name, mode) == binding.target)
    else {
        return error(
            StatusCode::CONFLICT,
            "Session route changed; start a new session.",
        );
    };
    let result = send(proxy, &items[i], uri, headers, payload.clone()).await;
    match result {
        Ok(response) => {
            if sessions.commit(&key, now()).is_err() {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save session route.",
                );
            }
            response
        }
        Err(err) => {
            let retry = retryable(&err, &payload);
            if created && retry && mode != RouteMode::Pinned {
                let replacement = sessions.replace_failed_start(&key, now(), |counts| {
                    let next = choose(&items, mode, counts, Some(i))?;
                    Some((target(&items[next], name, mode), grants(&items[next])))
                });
                match replacement {
                    Ok(binding) => {
                        if let Some(next) = items
                            .iter()
                            .position(|x| target(x, name, mode) == binding.target)
                        {
                            i = next;
                            match send(proxy, &items[i], uri, headers, payload).await {
                                Ok(response) => {
                                    if sessions.commit(&key, now()).is_ok() {
                                        return response;
                                    }
                                    return error(
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        "Could not save session route.",
                                    );
                                }
                                Err(next_error) => {
                                    if definitive(&next_error) {
                                        let _ = sessions.release_failed_start(&key);
                                    }
                                    return upstream_error(next_error);
                                }
                            }
                        }
                    }
                    Err(_) => {
                        let _ = sessions.release_failed_start(&key);
                    }
                }
            }
            if created && definitive(&err) {
                let _ = sessions.release_failed_start(&key);
            }
            upstream_error(err)
        }
    }
}
pub async fn sessions(State(proxy): State<Proxy>) -> impl IntoResponse {
    let Some(sessions) = &proxy.sessions else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"Session routing is unavailable"})),
        );
    };
    let entries: Vec<_> = sessions.list_at(now()).into_iter().map(|(_,b)| json!({"alias":b.target.alias,"connection":b.target.connection,"model":b.target.model,"effort":b.target.effort,"mode":b.target.mode,"last_activity":b.last_activity})).collect();
    (StatusCode::OK, Json(json!({"sessions":entries})))
}
pub async fn explain(State(proxy): State<Proxy>, uri: Uri) -> impl IntoResponse {
    let parsed = rig_reqwest::reqwest::Url::parse(&format!(
        "http://localhost/{}",
        uri.query().map(|q| format!("?{q}")).unwrap_or_default()
    ))
    .ok();
    let pairs: Vec<_> = parsed
        .as_ref()
        .map(|u| {
            u.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let alias = pairs
        .iter()
        .find(|(k, _)| k == "alias")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let Ok(settings) = crate::settings::load() else {
        return Json(json!({"alias":alias,"decision":"unavailable","candidates":[]}));
    };
    if !settings.routes.contains_key(alias) {
        return Json(json!({"alias":alias,"decision":"unavailable","candidates":[]}));
    }
    let requested = pairs
        .iter()
        .find(|(k, _)| k == "mode")
        .and_then(|(_, v)| match v.as_str() {
            "default" => Some(RouteMode::Default),
            "pinned" => Some(RouteMode::Pinned),
            "intelligent" => Some(RouteMode::Intelligent),
            "saving" => Some(RouteMode::Saving),
            _ => None,
        });
    let mode = settings.effective_mode(alias, requested);
    let items = prepare(&proxy, &settings, alias, mode, false).await;
    let candidates: Vec<_> = items.iter().map(|x| x.candidate.clone()).collect();
    let snapshots: Vec<_> = items.iter().map(|x| x.snapshot.clone()).collect();
    let decide = |counts: &crate::session_routes::Counts| {
        route_policy::select_route(mode, &candidates, &snapshots, counts, SystemTime::now())
    };
    let decision = if let Some(sessions) = &proxy.sessions {
        sessions.preview(now(), decide)
    } else {
        decide(&Default::default())
    };
    let rows: Vec<_> = items.iter().zip(decision.assessments.iter()).map(|(item,a)| json!({"connection":item.spec.connection,"model":item.spec.model,"effort":item.spec.effort,"classification":format!("{:?}",a.class).to_lowercase(),"reason":a.reason,"limiting_buckets":a.limiting_buckets})).collect();
    Json(
        json!({"alias":alias,"mode":mode_name(mode),"decision":decision.selected.map(|i| json!({"connection":items[i].spec.connection,"model":items[i].spec.model})).unwrap_or(Value::Null),"candidates":rows}),
    )
}

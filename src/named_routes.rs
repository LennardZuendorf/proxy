use crate::{
    Proxy, api_error,
    hosted::{HostedConnection, HostedError, HostedProvider, Protocol},
    provider_runtime::{NativeTransport, unavailable},
    quota::{Freshness, QuotaAccountKey, QuotaSnapshot, Scope, Window},
    route_policy::{self, BillingEligibility, Candidate},
    session_routes::{Reservation, SessionKey, Target},
    settings::{ConnectionProvider, NamedTarget, RouteConfig, RouteMode, Settings},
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
use std::time::{Instant, SystemTime, UNIX_EPOCH};

enum Transport {
    Hosted(HostedConnection),
    Native(crate::settings::Provider),
    MeridianFixture { profile: String, generation: String },
    ChatgptFixture(Box<rig_core::providers::openai::OpenAIConfig>),
}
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
    proxy: &Proxy,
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
    let snapshots: Vec<_> = items
        .iter()
        .map(|x| {
            proxy
                .quota
                .snapshot(
                    &x.candidate.account,
                    x.snapshot.generation,
                    SystemTime::now(),
                )
                .unwrap_or_else(|| x.snapshot.clone())
        })
        .collect();
    route_policy::select_route(mode, &candidates, &snapshots, counts, SystemTime::now()).selected
}
#[derive(Clone, Copy)]
struct Requirements<'a> {
    protocol: Protocol,
    tools: bool,
    binding: Option<&'a Target>,
}

struct Prepared<'a> {
    items: Vec<OptionTarget>,
    excluded: Vec<(usize, &'a NamedTarget, &'static str)>,
}

fn prepare<'a>(
    proxy: &Proxy,
    settings: &'a Settings,
    name: &str,
    mode: RouteMode,
    requirements: Requirements<'_>,
) -> Prepared<'a> {
    let mut prepared = Prepared {
        items: vec![],
        excluded: vec![],
    };
    let Some(route) = settings.routes.get(name) else {
        return prepared;
    };
    let targets = route.targets(mode);
    for (index, spec) in targets.iter().enumerate() {
        let eligible = if mode == RouteMode::Pinned && targets.len() != 1 {
            Err("invalid_pin")
        } else if requirements.protocol == Protocol::Messages
            && !crate::routing::messages_alias(settings, name)
        {
            Err("protocol_unsupported")
        } else {
            prepare_target(proxy, settings, route, spec, mode, requirements)
        };
        match eligible {
            Ok(item) => prepared.items.push(item),
            Err(reason) => prepared.excluded.push((index, spec, reason)),
        }
    }
    prepared
}

fn prepare_target(
    proxy: &Proxy,
    settings: &Settings,
    route: &RouteConfig,
    spec: &NamedTarget,
    mode: RouteMode,
    requirements: Requirements<'_>,
) -> Result<OptionTarget, &'static str> {
    let connection = settings
        .connections
        .get(&spec.connection)
        .ok_or("connection_missing")?;
    let now = SystemTime::now();
    let (transport, snapshot, identity, billing) = match connection.provider {
        ConnectionProvider::Ollama | ConnectionProvider::OpencodeGo => {
            let paid = connection.allow_paid && route.allow_paid;
            let context = proxy.providers.hosted(connection, paid)?;
            let identity = format!("{}:{}", context.account.account, context.generation);
            let bound = requirements.binding.is_some_and(|target| {
                target.connection == spec.connection
                    && target.account == identity
                    && target.model == spec.model
                    && target.effort == spec.effort.as_deref().unwrap_or("")
            });
            context.compatible(
                &spec.model,
                requirements.tools,
                spec.effort.as_deref(),
                bound,
                Instant::now(),
            )?;
            let snapshot = proxy
                .quota
                .snapshot(&context.account, context.generation, now)
                .unwrap_or_else(|| unavailable(context.account.clone(), context.generation));
            let billing = if paid {
                BillingEligibility::PaidAllowed
            } else {
                BillingEligibility::Included
            };
            (
                Transport::Hosted(context.transport.clone()),
                snapshot,
                identity,
                billing,
            )
        }
        provider if mode != RouteMode::Default => {
            if provider == ConnectionProvider::Meridian && spec.model == "auto" {
                return Err("model_unverified");
            }
            let native = proxy
                .providers
                .native(connection)
                .ok_or("account_unverified")?;
            let snapshot = native.quota(now);
            let identity = snapshot.account.account.clone();
            let transport = match native.transport {
                NativeTransport::Meridian {
                    profile,
                    generation,
                } => Transport::MeridianFixture {
                    profile,
                    generation,
                },
                NativeTransport::Chatgpt(config) => Transport::ChatgptFixture(config),
            };
            (transport, snapshot, identity, BillingEligibility::Included)
        }
        ConnectionProvider::Meridian if connection.profile.is_some() => {
            return Err("account_unverified");
        }
        provider => {
            let provider = match provider {
                ConnectionProvider::Meridian => crate::settings::Provider::Meridian,
                ConnectionProvider::Chatgpt => crate::settings::Provider::Chatgpt,
                _ => unreachable!(),
            };
            let identity = spec.connection.clone();
            let account = QuotaAccountKey {
                provider: provider.to_string(),
                account: identity.clone(),
                workspace: None,
            };
            (
                Transport::Native(provider),
                unavailable(account, 0),
                identity,
                BillingEligibility::Included,
            )
        }
    };
    Ok(OptionTarget {
        spec: spec.clone(),
        transport,
        candidate: Candidate {
            account: snapshot.account.clone(),
            reservation_account: identity,
            model: spec.model.clone(),
            billing,
            policy: route.policy.clone(),
        },
        snapshot,
    })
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
fn session_identity(headers: &HeaderMap) -> Result<SessionKey, ()> {
    if headers.get_all("x-rproxy-session").iter().count() != 1
        || headers.get_all("x-rproxy-client").iter().count() > 1
    {
        return Err(());
    }
    let id = headers
        .get("x-rproxy-session")
        .ok_or(())?
        .to_str()
        .map_err(|_| ())?;
    let client = match headers.get("x-rproxy-client") {
        Some(header) => header.to_str().map_err(|_| ())?,
        None => "client",
    };
    if id.is_empty() || id.len() > 256 || client.is_empty() || client.len() > 64 {
        return Err(());
    }
    Ok(SessionKey::new(client, id))
}

fn metadata(headers: &HeaderMap) -> Result<Option<(SessionKey, bool)>, ()> {
    let Some(state) = headers.get("x-rproxy-session-state") else {
        return Ok(None);
    };
    if headers.get_all("x-rproxy-session-state").iter().count() != 1 {
        return Err(());
    }
    let continuation = match state.to_str().map_err(|_| ())? {
        "continue" => true,
        "new" => false,
        _ => return Err(()),
    };
    Ok(Some((session_identity(headers)?, continuation)))
}

pub(crate) fn explicit_continuation(headers: &HeaderMap) -> bool {
    matches!(metadata(headers), Ok(Some((_, true))))
}

fn bound(mut response: Response) -> Response {
    response.headers_mut().insert(
        "x-rproxy-session-bound",
        axum::http::HeaderValue::from_static("1"),
    );
    response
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
        response.headers_mut().remove("x-rproxy-session-bound");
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
        let mut response =
            crate::routing::attempt(proxy, &target, "named", uri, headers, payload, None)
                .await
                .expect("no target is skipped")
                .0;
        response.headers_mut().remove("x-rproxy-session-bound");
        return Ok(response);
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
    let providers = proxy.providers.clone();
    let stream = response.bytes_stream().inspect(move |chunk| {
        if observe_paid && chunk.as_ref().is_ok_and(|bytes| observer.observe(bytes)) {
            providers.record_paid_go(account.clone());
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
    let requested_metadata = match metadata(headers) {
        Ok(value) => value,
        Err(()) => return error(StatusCode::BAD_REQUEST, "Invalid session metadata."),
    };
    let _guard = if let (Some((key, _)), Some(sessions)) = (&requested_metadata, &proxy.sessions) {
        Some(sessions.acquire_start(key).await)
    } else {
        None
    };
    let existing = requested_metadata
        .as_ref()
        .and_then(|(key, _)| proxy.sessions.as_ref()?.get_at(key, now()));
    if requested_metadata
        .as_ref()
        .is_some_and(|(_, continuation)| *continuation)
        && existing.as_ref().is_none_or(|binding| !binding.committed)
    {
        return error(
            StatusCode::CONFLICT,
            "Session route is unavailable; start a new session.",
        );
    }
    let protocol = uri.path().to_string();
    if existing.as_ref().is_some_and(|binding| {
        binding.target.alias != name
            || binding
                .target
                .protocol
                .as_ref()
                .is_some_and(|stored| stored != &protocol)
    }) {
        return error(
            StatusCode::CONFLICT,
            "Session route changed; start a new session.",
        );
    }
    let existing_mode = existing
        .as_ref()
        .and_then(|binding| match binding.target.mode.as_str() {
            "default" => Some(RouteMode::Default),
            "pinned" => Some(RouteMode::Pinned),
            "intelligent" => Some(RouteMode::Intelligent),
            "saving" => Some(RouteMode::Saving),
            _ => None,
        });
    let mode = if requested_metadata.is_some() {
        existing_mode.unwrap_or_else(|| settings.effective_mode(name, None))
    } else {
        RouteMode::Default
    };
    let requirements = Requirements {
        protocol: if uri.path() == "/v1/messages" {
            Protocol::Messages
        } else {
            Protocol::Responses
        },
        tools: payload
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty()),
        binding: existing.as_ref().map(|binding| &binding.target),
    };
    let mut items = prepare(proxy, settings, name, mode, requirements).items;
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
        requested_metadata
    };
    if items.is_empty() {
        return if existing.is_some() {
            error(
                StatusCode::CONFLICT,
                "Session route is unavailable; start a new session.",
            )
        } else {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No eligible route is available.",
            )
        };
    }
    let Some((key, continuation)) = metadata else {
        let Some(i) = choose(proxy, &items, RouteMode::Default, &Default::default(), None) else {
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
                if let Some(next) = choose(
                    proxy,
                    &items,
                    RouteMode::Default,
                    &Default::default(),
                    Some(i),
                ) {
                    send(proxy, &items[next], uri, headers, payload)
                        .await
                        .unwrap_or_else(upstream_error)
                } else {
                    response
                }
            }
            Ok(response) => response,
            Err(err) if retryable(&err, &payload) => {
                if let Some(next) = choose(
                    proxy,
                    &items,
                    RouteMode::Default,
                    &Default::default(),
                    Some(i),
                ) {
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
                    .find(|x| {
                        let mut t = target(x, name, mode);
                        t.protocol = old.target.protocol.clone();
                        t == old.target
                            && old.target.protocol.as_ref().is_none_or(|p| p == &protocol)
                    })
                    .map(|item| (old.target.clone(), grants(item)));
            }
            created = true;
            let i = choose(proxy, &items, mode, counts, None)?;
            {
                let mut t = target(&items[i], name, mode);
                t.protocol = Some(protocol.clone());
                Some((t, grants(&items[i])))
            }
        },
    );
    let Ok(binding) = binding else {
        return error(
            StatusCode::CONFLICT,
            "Session route is unavailable; start a new session.",
        );
    };
    let Some(mut i) = items.iter().position(|x| {
        let mut t = target(x, name, mode);
        t.protocol = binding.target.protocol.clone();
        t == binding.target
            && binding
                .target
                .protocol
                .as_ref()
                .is_none_or(|p| p == &protocol)
    }) else {
        return error(
            StatusCode::CONFLICT,
            "Session route changed; start a new session.",
        );
    };
    let result = send(proxy, &items[i], uri, headers, payload.clone()).await;
    match result {
        Ok(response) if response.status().is_success() => {
            if sessions.commit(&key, now()).is_err() {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save session route.",
                );
            }
            bound(response)
        }
        Ok(response) => response,
        Err(err) => {
            let retry = retryable(&err, &payload);
            if created && retry && mode != RouteMode::Pinned {
                let replacement = sessions.replace_failed_start(&key, now(), |counts| {
                    let next = choose(proxy, &items, mode, counts, Some(i))?;
                    {
                        let mut t = target(&items[next], name, mode);
                        t.protocol = Some(protocol.clone());
                        Some((t, grants(&items[next])))
                    }
                });
                match replacement {
                    Ok(binding) => {
                        if let Some(next) = items.iter().position(|x| {
                            let mut t = target(x, name, mode);
                            t.protocol = binding.target.protocol.clone();
                            t == binding.target
                                && binding
                                    .target
                                    .protocol
                                    .as_ref()
                                    .is_none_or(|p| p == &protocol)
                        }) {
                            i = next;
                            match send(proxy, &items[i], uri, headers, payload).await {
                                Ok(response) if response.status().is_success() => {
                                    if sessions.commit(&key, now()).is_ok() {
                                        return bound(response);
                                    }
                                    return error(
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        "Could not save session route.",
                                    );
                                }
                                Ok(response) => return response,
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
pub async fn binding(State(proxy): State<Proxy>, uri: Uri, headers: HeaderMap) -> Response {
    let Ok(key) = session_identity(&headers) else {
        return error(StatusCode::BAD_REQUEST, "Invalid session identity.");
    };
    let Ok(query) = rig_reqwest::reqwest::Url::parse(&format!(
        "http://localhost/?{}",
        uri.query().unwrap_or_default()
    )) else {
        return error(StatusCode::BAD_REQUEST, "Invalid binding query.");
    };
    let mut alias = None;
    let mut protocol = None;
    for (name, value) in query.query_pairs() {
        match (name.as_ref(), value.as_ref()) {
            ("alias", value) if alias.is_none() && !value.is_empty() => {
                alias = Some(value.to_owned());
            }
            ("protocol", "messages") if protocol.is_none() => protocol = Some("/v1/messages"),
            ("protocol", "responses") if protocol.is_none() => protocol = Some("/v1/responses"),
            _ => return error(StatusCode::BAD_REQUEST, "Invalid binding query."),
        }
    }
    let (Some(alias), Some(protocol)) = (alias, protocol) else {
        return error(
            StatusCode::BAD_REQUEST,
            "A route alias and protocol are required.",
        );
    };
    let Some(sessions) = &proxy.sessions else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Session routing is unavailable.",
        );
    };
    let Ok(settings) = crate::settings::load() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid rproxy settings.",
        );
    };
    let state = match sessions.get_at(&key, now()) {
        Some(binding)
            if !settings.routes.contains_key(&alias)
                || binding.target.alias != alias
                || binding
                    .target
                    .protocol
                    .as_deref()
                    .is_some_and(|p| p != protocol) =>
        {
            "conflict"
        }
        Some(binding) if binding.committed => "bound",
        Some(_) => "pending",
        None if settings.routes.contains_key(&alias)
            && settings.effective_mode(&alias, None) != RouteMode::Default =>
        {
            "unbound"
        }
        None => "unmanaged",
    };
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({ "state": state })),
    )
        .into_response()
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
    let protocol = match pairs
        .iter()
        .find(|(k, _)| k == "protocol")
        .map(|(_, v)| v.as_str())
    {
        Some("messages") => Protocol::Messages,
        Some("responses") => Protocol::Responses,
        None if crate::routing::messages_alias(&settings, alias) => Protocol::Messages,
        _ => Protocol::Responses,
    };
    let requirements = Requirements {
        protocol,
        tools: pairs
            .iter()
            .any(|(key, value)| key == "tools" && value == "true"),
        binding: None,
    };
    let Prepared { items, excluded } = prepare(&proxy, &settings, alias, mode, requirements);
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
    let mut rows: Vec<_> = items.iter().zip(&decision.assessments).map(|(item, assessment)| {
        let freshness = item.snapshot.freshness;
        let reason = if assessment.reason == "unknown_quota" && freshness == Freshness::Stale {
            "stale_quota"
        } else {
            assessment.reason
        };
        json!({
            "connection": item.spec.connection, "model": item.spec.model, "effort": item.spec.effort,
            "classification": format!("{:?}", assessment.class).to_lowercase(), "reason": reason,
            "quota_freshness": format!("{freshness:?}").to_lowercase(),
            "limiting_buckets": assessment.limiting_buckets,
        })
    }).collect();
    for (index, spec, reason) in excluded {
        rows.insert(
            index,
            json!({
                "connection": spec.connection, "model": spec.model, "effort": spec.effort,
                "classification": "excluded", "reason": reason, "quota_freshness": "unavailable",
                "limiting_buckets": [],
            }),
        );
    }
    Json(
        json!({"alias":alias,"mode":mode_name(mode),"decision":decision.selected.map(|i| json!({"connection":items[i].spec.connection,"model":items[i].spec.model})).unwrap_or(Value::Null),"candidates":rows}),
    )
}

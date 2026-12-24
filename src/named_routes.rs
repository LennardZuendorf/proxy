use crate::{
    Proxy, api_error,
    hosted::{HostedConnection, HostedError, HostedProvider, Protocol, validate_provider_body},
    portability,
    provider_runtime::{NativeTransport, unavailable},
    quota::{Freshness, QuotaAccountKey, QuotaSnapshot},
    route_policy::{self, BillingEligibility, Candidate, Classification, RouteDecision},
    routing::SentModel,
    session_routes::{Reservation, SessionKey, Target},
    settings::{ConnectionProvider, RouteConfig, RouteMode, RouteTarget, Settings},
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
use std::collections::HashMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

enum Transport {
    Hosted(HostedConnection),
    Native(crate::settings::Provider),
    MeridianFixture { profile: String, generation: String },
    ChatgptFixture(Box<rig_core::providers::openai::OpenAIConfig>),
}
struct OptionTarget {
    /// Position in the route's target list, which `spread` counts turns by.
    index: usize,
    /// The `x-rproxy-route` value of a native target.
    branch: &'static str,
    spec: RouteTarget,
    provider: ConnectionProvider,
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
        RouteMode::Spread => "spread",
    }
}
fn mode_from(name: &str) -> Option<RouteMode> {
    match name {
        "default" => Some(RouteMode::Default),
        "pinned" => Some(RouteMode::Pinned),
        "intelligent" => Some(RouteMode::Intelligent),
        "saving" => Some(RouteMode::Saving),
        "spread" => Some(RouteMode::Spread),
        _ => None,
    }
}
fn grants(item: &OptionTarget) -> Vec<Reservation> {
    item.snapshot
        .buckets
        .iter()
        .filter(|b| route_policy::applicable(&b.scope, &item.spec.model))
        .filter_map(|b| {
            let allowance = route_policy::allowance(&item.candidate.policy, b.window)?;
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
/// Assess the targets against the latest cached usage, leaving out those tried.
fn decide(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    tried: &[usize],
) -> RouteDecision {
    let candidates: Vec<_> = items
        .iter()
        .map(|x| {
            let mut c = x.candidate.clone();
            if tried.iter().any(|&s| {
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
    route_policy::select_route(mode, &candidates, &snapshots, counts, SystemTime::now())
}
fn choose(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    tried: &[usize],
) -> Option<usize> {
    decide(proxy, items, mode, counts, tried).selected
}
/// The target whose turn it is in `spread` mode, else the decision's choice.
fn spread_choice(
    items: &[OptionTarget],
    decision: &RouteDecision,
    spread: impl FnOnce(&[(usize, u32)]) -> Option<usize>,
) -> Option<usize> {
    let pool: Vec<_> = decision
        .pool
        .iter()
        .map(|&(i, weight)| (items[i].index, weight))
        .collect();
    if pool.is_empty() {
        return decision.selected;
    }
    let index = spread(&pool)?;
    items.iter().position(|item| item.index == index)
}
/// The `YYYY-MM-DDTHH:MM:SSZ` form of a Unix time.
fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Civil date from a day count, in 400-year eras that start on 1 March.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
/// The limit error for a route on which every target is exhausted. `None` when a
/// target is usable, or is out for another reason.
fn exhausted(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    configured: usize,
) -> Option<Response> {
    let assessments = decide(proxy, items, mode, &Default::default(), &[]).assessments;
    if items.len() != configured
        || assessments
            .iter()
            .any(|a| a.class != Classification::Exhausted)
    {
        return None;
    }
    let now = SystemTime::now();
    let reset = assessments
        .iter()
        .filter_map(|a| a.reset_at)
        .filter(|&at| at > now)
        .min();
    let mut message = "Every target on this route is exhausted.".to_owned();
    if let Some(at) = reset.and_then(|at| at.duration_since(UNIX_EPOCH).ok()) {
        message = format!("{message} The earliest reset is {}.", utc(at.as_secs()));
    }
    let mut response = api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", &message);
    if let Some(wait) = reset.and_then(|at| at.duration_since(now).ok()) {
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        response.headers_mut().insert("retry-after", seconds.into());
    }
    Some(response)
}
#[derive(Clone, Copy)]
struct Requirements<'a> {
    protocol: Protocol,
    tools: bool,
    binding: Option<&'a Target>,
}

struct Prepared<'a> {
    items: Vec<OptionTarget>,
    excluded: Vec<(usize, &'a RouteTarget, &'static str)>,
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
    let targets = route.for_mode(mode);
    for (index, spec) in targets.iter().enumerate() {
        let eligible = if mode == RouteMode::Pinned && targets.len() != 1 {
            Err("invalid_pin")
        } else if requirements.protocol == Protocol::Messages && !settings.speaks_messages(name) {
            Err("protocol_unsupported")
        } else {
            prepare_target(proxy, settings, route, spec, mode, requirements).map(|item| {
                OptionTarget {
                    index,
                    branch: match index {
                        _ if !settings.is_v0_alias(name) => "named",
                        0 => "primary",
                        _ => "fallback",
                    },
                    ..item
                }
            })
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
    spec: &RouteTarget,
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
            let identity = context.account.account.clone();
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
        ConnectionProvider::Openrouter => return Err("provider_unavailable"),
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
        index: 0,
        branch: "named",
        spec: spec.clone(),
        provider: connection.provider,
        transport,
        candidate: Candidate {
            account: snapshot.account.clone(),
            reservation_account: identity,
            model: spec.model.clone(),
            billing,
            policy: route.policy.clone(),
            weight: spec.weight,
            reserve: spec.reserve,
        },
        snapshot,
    })
}

pub(crate) fn retry_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
}
fn upstream_error(err: HostedError) -> Response {
    // Credential, configuration and unreadable-response failures must not move
    // the request, even where they are reported to the client as a 502.
    let no_fallback = matches!(
        err,
        HostedError::Unauthorized | HostedError::Forbidden | HostedError::InvalidResponse
    );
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
        HostedError::Server(status) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            "Upstream request failed.",
        ),
        _ => (StatusCode::BAD_GATEWAY, "Upstream request failed."),
    };
    let mut response = error(status, message);
    if no_fallback {
        response.extensions_mut().insert(crate::routing::NoFallback);
    }
    response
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
/// The body this target is sent.
fn outgoing(item: &OptionTarget, mut payload: Map<String, Value>) -> Map<String, Value> {
    payload.insert("model".into(), Value::String(item.spec.model.clone()));
    if let Some(effort) = &item.spec.effort {
        payload.insert("reasoning".into(), json!({"effort":effort}));
    }
    payload
}
/// False when rproxy itself would reject the body for this target.
fn accepts(item: &OptionTarget, protocol: Protocol, payload: &Map<String, Value>) -> bool {
    let body = outgoing(item, payload.clone());
    match &item.transport {
        Transport::Hosted(transport) => {
            validate_provider_body(transport.provider(), protocol, &Value::Object(body)).is_ok()
        }
        Transport::ChatgptFixture(_) | Transport::Native(crate::settings::Provider::Chatgpt) => {
            crate::chatgpt::accepts(&body)
        }
        Transport::Native(crate::settings::Provider::Meridian)
        | Transport::MeridianFixture { .. } => true,
    }
}
async fn send(
    proxy: &Proxy,
    item: &OptionTarget,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
) -> Result<Response, HostedError> {
    let payload = outgoing(item, payload);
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
                &[],
            )
            .await
            .expect("nothing was sent before");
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
            status
                if status.is_server_error()
                    && response
                        .extensions()
                        .get::<crate::routing::NoFallback>()
                        .is_none() =>
            {
                Err(HostedError::Server(status.as_u16()))
            }
            _ => Err(HostedError::InvalidResponse),
        };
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
        .or_else(|| headers.get("x-claude-code-session-id"))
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
/// A rejection after which the upstream is certainly not working on the request.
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
/// The response for the client, and whether it is a definitive rejection. `None`
/// when a native target turns out to be one of `sent`, the models its connection
/// already got for this request.
async fn redispatch(
    proxy: &Proxy,
    item: &OptionTarget,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
    sent: &[String],
) -> Option<(Response, bool)> {
    if let Transport::Native(provider) = &item.transport {
        let target = crate::settings::Target {
            provider: *provider,
            model: item.spec.model.clone(),
        };
        let payload = outgoing(item, payload);
        let response =
            crate::routing::attempt(proxy, &target, item.branch, uri, headers, payload, sent)
                .await?;
        return Some((response, false));
    }
    Some(match send(proxy, item, uri, headers, payload).await {
        Ok(response) => (response, false),
        Err(err) => {
            let definitive = definitive(&err);
            (upstream_error(err), definitive)
        }
    })
}
async fn dispatch(
    proxy: &Proxy,
    item: &OptionTarget,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
) -> (Response, bool) {
    redispatch(proxy, item, uri, headers, payload, &[])
        .await
        .expect("nothing was sent before")
}
/// The next untried eligible target in the mode's order that accepts the body,
/// if the history may move to it.
fn next_target(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    tried: &[usize],
    protocol: Protocol,
    payload: &Map<String, Value>,
) -> Option<usize> {
    let mut excluded = tried.to_vec();
    let next = loop {
        let next = choose(proxy, items, mode, counts, &excluded)?;
        if accepts(&items[next], protocol, payload) {
            break next;
        }
        excluded.push(next);
    };
    let same_provider = items[*tried.last()?].provider == items[next].provider;
    portability::portable(payload, same_provider).then_some(next)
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
        // In 0.3.0 session headers meant nothing on an alias.
        _ if settings.is_v0_alias(name) => None,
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
        && existing.is_none()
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
        .and_then(|binding| mode_from(&binding.target.mode));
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
    let configured = settings
        .routes
        .get(name)
        .map_or(0, |route| route.for_mode(mode).len());
    let coding_id = [
        "x-opencode-session",
        "session-id",
        "session_id",
        "x-session-affinity",
        "x-rproxy-session",
        "x-claude-code-session-id",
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
    if uri.path() == "/v1/messages" && !settings.speaks_messages(name) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "This route requires the Responses API. Run Connect to update your client.",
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
        let decision = decide(proxy, &items, RouteMode::Default, &Default::default(), &[]);
        let Some(mut i) = decision.selected else {
            return exhausted(proxy, &items, RouteMode::Default, configured).unwrap_or_else(|| {
                error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "No eligible route is available.",
                )
            });
        };
        // Skipping an exhausted first target is a move. History that cannot move
        // goes to that target, which answers with its own limit error. A target
        // that cannot carry the request at all is never the first one.
        if let Some(first) = items
            .iter()
            .position(|x| accepts(x, requirements.protocol, &payload))
            && first < i
            && decision.assessments[first].class == Classification::Exhausted
            && !portability::portable(&payload, items[first].provider == items[i].provider)
        {
            i = first;
        }
        // Without session headers a pinned route is dispatched in default order.
        let pinned = settings.effective_mode(name, None) == RouteMode::Pinned;
        let mut tried = vec![i];
        let mut sent: HashMap<&str, Vec<String>> = HashMap::new();
        let (mut response, _) = dispatch(proxy, &items[i], uri, headers, payload.clone()).await;
        while !pinned && crate::routing::retryable(&response) {
            let Some(next) = next_target(
                proxy,
                &items,
                RouteMode::Default,
                &Default::default(),
                &tried,
                requirements.protocol,
                &payload,
            ) else {
                break;
            };
            if let Some(SentModel(model)) = response.extensions().get() {
                let models = sent.entry(&items[i].spec.connection).or_default();
                models.push(model.clone());
            }
            tried.push(next);
            let item = &items[next];
            let models = sent.get(item.spec.connection.as_str());
            if let Some((reply, _)) = redispatch(
                proxy,
                item,
                uri,
                headers,
                payload.clone(),
                models.map_or(&[], Vec::as_slice),
            )
            .await
            {
                (i, response) = (next, reply);
            }
        }
        return response;
    };
    let Some(sessions) = &proxy.sessions else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Session routing is unavailable.",
        );
    };
    let mut created = false;
    let mut none_usable = false;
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
            let decision = decide(proxy, &items, mode, counts, &[]);
            let next = spread_choice(&items, &decision, |pool| proxy.spread.pick(name, pool));
            none_usable = next.is_none();
            let i = next?;
            {
                let mut t = target(&items[i], name, mode);
                t.protocol = Some(protocol.clone());
                Some((t, grants(&items[i])))
            }
        },
    );
    let Ok(binding) = binding else {
        if none_usable {
            return exhausted(proxy, &items, mode, configured).unwrap_or_else(|| {
                error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "No eligible route is available.",
                )
            });
        }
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
    let mut tried = vec![i];
    let (mut response, mut rejected) =
        dispatch(proxy, &items[i], uri, headers, payload.clone()).await;
    // Only the request that created the binding may move it, and only before
    // any output reaches the client.
    while created && mode != RouteMode::Pinned && crate::routing::retryable(&response) {
        let mut next = None;
        let replaced = sessions.replace_failed_start(&key, now(), |counts| {
            let n = next_target(
                proxy,
                &items,
                mode,
                counts,
                &tried,
                requirements.protocol,
                &payload,
            )?;
            next = Some(n);
            let mut t = target(&items[n], name, mode);
            t.protocol = Some(protocol.clone());
            Some((t, grants(&items[n])))
        });
        let (Ok(_), Some(next)) = (replaced, next) else {
            break;
        };
        i = next;
        tried.push(i);
        (response, rejected) = dispatch(proxy, &items[i], uri, headers, payload.clone()).await;
    }
    if response.status().is_success() {
        if sessions.commit(&key, now()).is_err() {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save session route.",
            );
        }
        return bound(response);
    }
    // An ambiguous failure keeps its reservation: the upstream may still be working.
    if !binding.committed && rejected {
        let _ = sessions.release_failed_start_reservations(&key);
    }
    response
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
    let route = settings
        .resolve(&alias)
        .map(|(name, _)| name)
        .filter(|name| !settings.is_v0_alias(name));
    let state = match sessions.get_at(&key, now()) {
        Some(binding)
            if route != Some(&binding.target.alias)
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
        None if route
            .is_some_and(|name| settings.effective_mode(name, None) != RouteMode::Default) =>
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
    let Some((alias, _)) = settings.resolve(alias) else {
        return Json(json!({"alias":alias,"decision":"unavailable","candidates":[]}));
    };
    let requested = pairs
        .iter()
        .find(|(k, _)| k == "mode")
        .and_then(|(_, v)| mode_from(v));
    let mode = settings.effective_mode(alias, requested);
    let protocol = match pairs
        .iter()
        .find(|(k, _)| k == "protocol")
        .map(|(_, v)| v.as_str())
    {
        Some("messages") => Protocol::Messages,
        Some("responses") => Protocol::Responses,
        None if settings.speaks_messages(alias) => Protocol::Messages,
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
    let selected = spread_choice(&items, &decision, |pool| proxy.spread.peek(alias, pool));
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
        json!({"alias":alias,"mode":mode_name(mode),"decision":selected.map(|i| json!({"connection":items[i].spec.connection,"model":items[i].spec.model})).unwrap_or(Value::Null),"candidates":rows}),
    )
}

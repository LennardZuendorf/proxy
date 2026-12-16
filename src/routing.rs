use crate::{
    Proxy, api_error, chatgpt, meridian, rig_meridian,
    settings::{self, Provider, Target},
    strip_hop_headers,
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, Uri, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};

/// Auth/configuration errors detected locally are never retried with another credential.
#[derive(Clone)]
pub(crate) struct NoFallback;

fn retryable(response: &Response) -> bool {
    response.extensions().get::<NoFallback>().is_none()
        && matches!(
            response.status().as_u16(),
            429 | 500 | 502 | 503 | 504 | 529
        )
}

// Only self-contained history can be replayed to a different provider. A tool result
// by itself points to a call made on the original provider.
fn stored_history(payload: &Map<String, Value>) -> bool {
    ["previous_response_id", "conversation"]
        .iter()
        .any(|key| payload.get(*key).is_some_and(|v| !v.is_null()))
        || payload.get("store") == Some(&Value::Bool(true))
        || payload
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item["type"] == "item_reference"))
}

fn portable_history(payload: &Map<String, Value>) -> bool {
    if stored_history(payload) {
        return false;
    }
    let Some(items) = payload.get("input").and_then(Value::as_array) else {
        return payload.get("input").is_some_and(Value::is_string);
    };
    let mut calls = std::collections::HashSet::new();
    for item in items {
        match item["type"].as_str() {
            Some("reasoning") if !item["encrypted_content"].is_null() => return false,
            Some("function_call" | "custom_tool_call") => {
                if let Some(id) = item["call_id"].as_str() {
                    calls.insert(id);
                }
            }
            Some("function_call_output" | "custom_tool_call_output")
                if !item["call_id"]
                    .as_str()
                    .is_some_and(|id| calls.contains(id)) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn upstream_headers(mut headers: HeaderMap, proxy: &Proxy) -> HeaderMap {
    strip_hop_headers(&mut headers);
    for name in [
        "host",
        "content-length",
        "authorization",
        "x-api-key",
        "cookie",
        "x-rproxy-client",
        "x-rproxy-session",
        "x-rproxy-session-state",
    ] {
        headers.remove(name);
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(key) = &proxy.api_key {
        headers.insert("x-api-key", key.clone());
    }
    headers
}

async fn meridian_responses(
    proxy: &Proxy,
    model: &str,
    uri: &Uri,
    headers: HeaderMap,
    mut payload: Map<String, Value>,
) -> Response {
    payload.insert("model".into(), Value::String(model.to_owned()));
    let path = uri.path_and_query().expect("routed URI");
    let mut request = Request::post(format!("http://{}{path}", proxy.meridian))
        .body(Body::from(
            serde_json::to_vec(&payload).expect("JSON object serializes"),
        ))
        .expect("validated Meridian socket address");
    *request.headers_mut() = headers;
    match proxy.client.request(request).await {
        Ok(response) => {
            let (mut parts, body) = response.into_parts();
            strip_hop_headers(&mut parts.headers);
            Response::from_parts(parts, Body::new(body))
        }
        Err(_) => api_error(
            StatusCode::BAD_GATEWAY,
            "api_error",
            "Could not reach Meridian.",
        ),
    }
}

pub(crate) async fn attempt(
    proxy: &Proxy,
    target: &Target,
    branch: &'static str,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
    skip: Option<&Target>,
) -> Option<(Response, Option<Target>)> {
    if target.model != "auto" && skip == Some(target) {
        return None;
    }
    let (provider, model, mut response) = match target.provider {
        Provider::Meridian => {
            if let Err(status) = proxy.ready_meridian().await {
                return Some((
                    api_error(
                        status,
                        "api_error",
                        "Meridian is unavailable. Check its address and credentials.",
                    ),
                    None,
                ));
            }
            let model = if target.model == "auto" {
                match meridian::probe(&proxy.client, proxy.meridian, proxy.api_key.as_ref(), None)
                    .await
                {
                    Ok(model) => model,
                    Err(err) => {
                        return Some((
                            api_error(
                                meridian::catalog_status(&err),
                                "api_error",
                                "Could not resolve a Meridian Opus model. Check the upstream catalog and credentials.",
                            ),
                            None,
                        ));
                    }
                }
            } else {
                target.model.clone()
            };
            if skip.is_some_and(|prior| prior.provider == target.provider && prior.model == model) {
                return None;
            }
            let headers = upstream_headers(headers.clone(), proxy);
            let response = if uri.path() == "/v1/messages" {
                rig_meridian::forward(proxy.meridian, &model, uri.clone(), headers, payload).await
            } else {
                meridian_responses(proxy, &model, uri, headers, payload).await
            };
            if response.status() == StatusCode::BAD_GATEWAY {
                proxy
                    .meridian_verified
                    .store(false, std::sync::atomic::Ordering::Release);
            }
            ("meridian", model, response)
        }
        Provider::Chatgpt => {
            if skip == Some(target) {
                return None;
            }
            (
                "chatgpt",
                target.model.clone(),
                chatgpt::responses(&target.model, headers, payload).await,
            )
        }
    };
    response.headers_mut().remove("x-rproxy-session-bound");
    response
        .headers_mut()
        .insert("x-rproxy-route", HeaderValue::from_static(branch));
    response
        .headers_mut()
        .insert("x-rproxy-provider", HeaderValue::from_static(provider));
    if let Ok(value) = HeaderValue::from_str(&model) {
        response.headers_mut().insert("x-rproxy-model", value);
    }
    Some((
        response,
        Some(Target {
            provider: target.provider,
            model,
        }),
    ))
}

pub(crate) async fn inference(
    State(proxy): State<Proxy>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(&body) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Expected a JSON object.",
        );
    };
    let Some(name) = payload.get("model").and_then(Value::as_str) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Expected a model string.",
        );
    };
    let Ok(mut settings) = settings::load() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "configuration_error",
            "Invalid rproxy settings. Run rproxy settings to inspect them.",
        );
    };
    if settings.routes.contains_key(name) {
        return crate::named_routes::inference(
            &proxy,
            &settings,
            name,
            &uri,
            &headers,
            payload.clone(),
        )
        .await;
    }
    if crate::named_routes::explicit_continuation(&headers) {
        return api_error(
            StatusCode::CONFLICT,
            "api_error",
            "Session route changed; start a new session.",
        );
    }
    let Some(alias) = settings.aliases.remove(name) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            "Unknown model alias.",
        );
    };
    let Some(primary_target) = alias.primary.as_ref() else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "configuration_error",
            &format!("Alias {name} is unmapped. Run rproxy provider connect."),
        );
    };
    if uri.path() == "/v1/messages" && !alias.messages() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "This alias requires the Responses API. Run Connect to update your client.",
        );
    }
    let Some(fallback) = &alias.fallback else {
        return attempt(
            &proxy,
            primary_target,
            "primary",
            &uri,
            &headers,
            payload,
            None,
        )
        .await
        .unwrap()
        .0;
    };
    if primary_target.provider != fallback.provider && stored_history(&payload) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "A cross-provider alias requires full Responses history, store: false and no stored item references.",
        );
    }
    // Opaque state cannot also be used with a different model of the same provider.
    let can_retry = uri.path() == "/v1/messages" || portable_history(&payload);
    let (primary, resolved_primary) = attempt(
        &proxy,
        primary_target,
        "primary",
        &uri,
        &headers,
        payload.clone(),
        None,
    )
    .await
    .unwrap();
    if can_retry
        && retryable(&primary)
        && let Some((response, _)) = attempt(
            &proxy,
            fallback,
            "fallback",
            &uri,
            &headers,
            payload,
            resolved_primary.as_ref(),
        )
        .await
    {
        return response;
    }
    primary
}

pub(crate) fn alias_names(settings: &settings::Settings) -> std::collections::BTreeSet<&str> {
    settings
        .aliases
        .iter()
        .filter(|(_, alias)| alias.primary.is_some())
        .map(|(name, _)| name)
        .chain(settings.routes.keys())
        .map(String::as_str)
        .collect()
}

/// A named route can use native Messages only when every configured target has
/// the same Messages-capable provider. Mixed routes use portable Responses.
pub(crate) fn messages_alias(settings: &settings::Settings, name: &str) -> bool {
    if let Some(route) = settings.routes.get(name) {
        let mut providers = route
            .preferred
            .iter()
            .chain(route.saving.iter().flatten())
            .filter_map(|target| {
                settings
                    .connections
                    .get(&target.connection)
                    .map(|c| c.provider)
            });
        let Some(first) = providers.next() else {
            return false;
        };
        return first != settings::ConnectionProvider::Chatgpt && providers.all(|p| p == first);
    }
    settings
        .aliases
        .get(name)
        .is_some_and(|alias| alias.messages())
}

pub(crate) async fn models() -> Response {
    match settings::load() {
        Ok(settings) => Json(
            json!({"object":"list", "data": alias_names(&settings).into_iter().map(|name|
            json!({"id":name,"object":"model","owned_by":"rproxy"})).collect::<Vec<_>>()}),
        )
        .into_response(),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "configuration_error",
            "Invalid rproxy settings.",
        ),
    }
}

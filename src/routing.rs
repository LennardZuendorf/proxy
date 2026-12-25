use crate::{
    Proxy, api_error, chatgpt, meridian, named_routes, rig_meridian,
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

/// The model a native provider was asked for, with `auto` resolved.
#[derive(Clone)]
pub(crate) struct SentModel(pub(crate) String);

pub(crate) fn retryable(response: &Response) -> bool {
    response.extensions().get::<NoFallback>().is_none()
        && named_routes::retry_status(response.status().as_u16())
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

/// Send to a native provider. `None` when the model is one of `sent`, those this
/// connection already got for the request. Only `auto` can hide such a repeat.
pub(crate) async fn attempt(
    proxy: &Proxy,
    target: &Target,
    branch: &'static str,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
    sent: &[String],
) -> Option<Response> {
    if sent.contains(&target.model) {
        return None;
    }
    let (provider, model, mut response) = match target.provider {
        Provider::Meridian => {
            if let Err(status) = proxy.ready_meridian().await {
                return Some(api_error(
                    status,
                    "api_error",
                    "Meridian is unavailable. Check its address and credentials.",
                ));
            }
            let model = if target.model == "auto" {
                match meridian::probe(&proxy.client, proxy.meridian, proxy.api_key.as_ref(), None)
                    .await
                {
                    Ok(model) => model,
                    Err(err) => {
                        return Some(api_error(
                            meridian::catalog_status(&err),
                            "api_error",
                            "Could not resolve a Meridian Opus model. Check the upstream catalog and credentials.",
                        ));
                    }
                }
            } else {
                target.model.clone()
            };
            if sent.contains(&model) {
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
        Provider::Chatgpt => (
            "chatgpt",
            target.model.clone(),
            chatgpt::responses(&target.model, headers, payload).await,
        ),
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
    response.extensions_mut().insert(SentModel(model));
    Some(response)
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
    let Ok(settings) = settings::load() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "configuration_error",
            "Invalid rproxy settings. Run rproxy settings to inspect them.",
        );
    };
    let route = settings.resolve(name);
    // These have never held a session, so no client can continue one on them.
    let sessionless =
        route.is_none_or(|(name, route)| route.targets.is_empty() || settings.is_v0_alias(name));
    if sessionless && named_routes::explicit_continuation(&headers) {
        return api_error(
            StatusCode::CONFLICT,
            "api_error",
            "Session route changed; start a new session.",
        );
    }
    let Some((name, route)) = route else {
        return api_error(
            StatusCode::NOT_FOUND,
            "not_found_error",
            "Unknown model alias.",
        );
    };
    if route.targets.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "configuration_error",
            &format!("Alias {name} is unmapped. Run rproxy provider connect."),
        );
    }
    named_routes::inference(&proxy, &settings, name, &uri, &headers, payload).await
}

pub(crate) async fn models() -> Response {
    match settings::load() {
        Ok(settings) => Json(json!({"object":"list", "data": settings.mapped().map(|name|
            json!({"id":name,"object":"model","owned_by":"rproxy"})).collect::<Vec<_>>()}))
        .into_response(),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "configuration_error",
            "Invalid rproxy settings.",
        ),
    }
}

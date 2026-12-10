//! Native Messages route. Rig builds and sends the provider
//! request. OMP consumes Meridian's original SSE stream and executes its tools.
use std::{net::SocketAddr, sync::LazyLock};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, Uri, header},
    response::Response,
};
use rig_core::{
    completion::CompletionRequest,
    http_client::HttpClientExt,
    providers::anthropic::{AnthropicConfig, Dialect, compatible},
    wire::{Body as WireBody, Mode, Wire},
};
use rig_reqwest::{ReqwestClient, reqwest};
use serde_json::{Map, Value};

use crate::{api_error, strip_hop_headers};

// Meridian implements Messages and owns its model's thinking/session policy.
// A gateway dialect avoids Rig injecting hosted-Anthropic thinking betas.
const MERIDIAN: Dialect = compatible(
    "meridian",
    "http://127.0.0.1:3456",
    "MERIDIAN_API_KEY",
    None,
);

static CLIENT: LazyLock<Result<ReqwestClient, reqwest::Error>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map(ReqwestClient::from)
});

pub(crate) async fn forward(
    addr: SocketAddr,
    model: &str,
    uri: Uri,
    mut headers: HeaderMap,
    mut payload: Map<String, Value>,
) -> Response {
    let bad_request =
        |message| api_error(StatusCode::BAD_REQUEST, "invalid_request_error", message);
    let unavailable = |message| api_error(StatusCode::BAD_GATEWAY, "api_error", message);

    // main has already discarded client credentials and injected the optional
    // Meridian credential. Give Rig ownership of the provider headers.
    let key = headers.remove("x-api-key");
    let mut config = AnthropicConfig::with_key(
        &MERIDIAN,
        key.as_ref().and_then(|v| v.to_str().ok()).unwrap_or(""),
    )
    .with_base_url(format!("http://{addr}"));
    if let Some(version) = headers.remove("anthropic-version") {
        let Ok(version) = version.to_str() else {
            return bad_request("Invalid anthropic-version header.");
        };
        config = config.with_version(version);
    }
    for value in headers.get_all("anthropic-beta") {
        let Ok(value) = value.to_str() else {
            return bad_request("Invalid anthropic-beta header.");
        };
        for beta in value.split(',').map(str::trim).filter(|b| !b.is_empty()) {
            config = config.with_beta(beta);
        }
    }
    headers.remove("anthropic-beta");
    headers.remove(header::CONTENT_TYPE);

    let mode = if payload.get("stream") == Some(&Value::Bool(true)) {
        Mode::Streaming
    } else {
        Mode::Unary
    };
    let implicit_tool_choice = mode == Mode::Streaming
        && !payload.contains_key("tool_choice")
        && payload
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty());
    payload.shift_remove("model");
    let Some(max_tokens) = payload.shift_remove("max_tokens").and_then(|v| v.as_u64()) else {
        return bad_request("Expected an integer max_tokens.");
    };
    if payload
        .get("messages")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        return bad_request("Expected at least one message.");
    }

    // Already-native blocks include signatures, cache breakpoints and opaque
    // tool IDs. Rig's raw provider options carry these without translating
    // them to agent-owned chat history (which may normalize tool identifiers).
    let request = CompletionRequest::from(Vec::new())
        .max_tokens(max_tokens)
        .additional_params(Value::Object(payload));
    let wire = config.completion(model);
    let Ok(encoded) = wire.encode(request, mode) else {
        return bad_request("Rig could not encode this Anthropic Messages request.");
    };
    let (mut parts, WireBody::Bytes(body)) = encoded.request.into_parts() else {
        return unavailable("Unexpected Rig request body.");
    };
    // Rig spells out the implicit tool choice for streamed requests. Preserve
    // OMP's original omission so Meridian sees the identical request shape.
    let body = if implicit_tool_choice {
        let mut native: Map<String, Value> =
            serde_json::from_slice(&body).expect("Rig encoded an Anthropic Messages object");
        native.shift_remove("tool_choice");
        serde_json::to_vec(&native).expect("a parsed object serializes")
    } else {
        body
    };
    if key.is_none() {
        parts.headers.remove("x-api-key");
    }
    parts.headers.extend(headers);
    if let Some(path) = uri.path_and_query() {
        let mut target = parts.uri.into_parts();
        target.path_and_query = Some(path.clone());
        parts.uri = Uri::from_parts(target).expect("validated Meridian URI and client path");
    }

    let Ok(client) = CLIENT.as_ref() else {
        return unavailable("Could not initialize the Rig HTTP transport.");
    };
    let request = axum::http::Request::from_parts(parts, Bytes::from(body));
    match client.send_streaming(request).await {
        Ok(response) => {
            let (mut parts, chunks) = response.into_parts();
            strip_hop_headers(&mut parts.headers);
            Response::from_parts(parts, Body::from_stream(chunks))
        }
        Err(error) => {
            let Some(status) = error.non_success_status() else {
                return unavailable("Rig could not reach Meridian.");
            };
            // Rig retains up to 64 KiB of a non-success reply body.
            let mut response = Response::new(Body::from(
                error.non_success_body().unwrap_or("").to_owned(),
            ));
            *response.status_mut() = status;
            if let Some(headers) = error.non_success_headers() {
                *response.headers_mut() = headers.clone();
                strip_hop_headers(response.headers_mut());
                response.headers_mut().remove(header::CONTENT_LENGTH);
            }
            response
        }
    }
}

//! Encodes inference for the hosted providers. Rig builds the address, the
//! credential and the body. The client's own fields reach the provider as sent.
use crate::hosted::{HostedError, HostedProvider, Protocol};
use axum::{body::Bytes, http};
use rig_core::{
    completion::CompletionRequest,
    providers::{
        anthropic::{AnthropicConfig, wire as messages},
        openai::{
            OpenAIConfig,
            responses_api::wire::Responses,
            wire::{Dialect, Quirks},
        },
    },
    wire::{Body, Mode, Wire},
};
use serde_json::{Map, Value, json};

const NAME: &str = "rproxy-hosted";

// Dialects of our own, because Rig's named ones add fields for their provider.
const MESSAGES: messages::Dialect = {
    let mut dialect = messages::compatible(NAME, "", "", None);
    // All hosted providers take a bearer token, not `x-api-key`.
    dialect.quirks.auth = messages::Auth::OptionalBearer;
    dialect
};
const RESPONSES: Dialect = {
    let mut quirks = Quirks::openai();
    // Otherwise Rig adds to the client's `include`.
    quirks.responses.reasoning_ciphertext = false;
    Dialect::gateway(NAME, "", "").with_quirks(quirks)
};

/// The request for `body`, which carries the model. Sends nothing.
pub(crate) fn encode(
    provider: HostedProvider,
    protocol: Protocol,
    key: &str,
    base: &str,
    body: Map<String, Value>,
) -> Result<http::Request<Bytes>, HostedError> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let prefix = match (provider, protocol) {
        (HostedProvider::Go, Protocol::Responses) => "/inference/go/openai",
        (HostedProvider::Go, Protocol::Messages) => "/inference/go/anthropic",
        (HostedProvider::Ollama | HostedProvider::Openrouter, _) => "",
    };
    let root = format!("{base}{prefix}");
    let encoded = match protocol {
        Protocol::Responses => {
            let config =
                OpenAIConfig::with_key(&RESPONSES, key).with_base_url(format!("{root}/v1"));
            let mode = if body.get("stream") == Some(&Value::Bool(true)) {
                Mode::Streaming
            } else {
                Mode::Unary
            };
            Responses::new(config, model).encode(responses_request(&body), mode)
        }
        Protocol::Messages => {
            let wire = AnthropicConfig::with_key(&MESSAGES, key)
                .with_base_url(root)
                .with_version("2023-06-01")
                .completion(model);
            // Unary only means that Rig leaves `stream` and `tool_choice` alone.
            // The reply is not read through Rig.
            let whole = native("anthropic.messages", body.clone());
            if let Ok(encoded) = wire.encode(whole, Mode::Unary) {
                Ok(encoded)
            } else {
                // Rig refuses cache markers that Anthropic itself would, such as a
                // fifth one. Other providers may take them, so the body goes out
                // directly and the provider decides.
                let bytes = serde_json::to_vec(&body).map_err(|_| HostedError::InvalidRequest)?;
                let empty = native("anthropic.messages", Map::new());
                wire.encode(empty, Mode::Unary).map(|mut encoded| {
                    *encoded.request.body_mut() = Body::Bytes(bytes);
                    encoded
                })
            }
        }
    }
    .map_err(|_| HostedError::InvalidRequest)?;
    let (parts, Body::Bytes(bytes)) = encoded.request.into_parts() else {
        return Err(HostedError::InvalidRequest);
    };
    Ok(http::Request::from_parts(
        parts,
        restore(protocol, &body, bytes)?.into(),
    ))
}

/// A Rig request that carries `fields` as provider options, which Rig merges
/// into the body unread. Its typed tools would drop and add fields.
fn native(api: &str, fields: Map<String, Value>) -> CompletionRequest {
    let mut request = CompletionRequest::from(Vec::new());
    request.provider_options = serde_json::from_value(json!({ (NAME): { (api): fields } }))
        .expect("an object of sections");
    request
}

fn responses_request(body: &Map<String, Value>) -> CompletionRequest {
    let mut fields = body.clone();
    let listed = |input: &Value| input.as_array().is_some_and(|items| !items.is_empty());
    let other = fields.get("input").filter(|input| !listed(input)).cloned();
    if other.is_some() || !fields.contains_key("input") {
        // Rig requires a list with an item. The real input replaces it below.
        fields.insert("input".into(), json!([{}]));
    }
    let request = native("openai.responses", fields);
    match other {
        Some(input) => request.additional_params(json!({ "input": input })),
        None => request,
    }
}

/// Take out what Rig adds when the client left it out, and put back an explicit
/// `stream` that Rig drops from a Responses request.
fn restore(
    protocol: Protocol,
    sent: &Map<String, Value>,
    bytes: Vec<u8>,
) -> Result<Vec<u8>, HostedError> {
    let required: &[&str] = match protocol {
        Protocol::Responses => &["input"],
        Protocol::Messages => &["messages", "max_tokens"],
    };
    let stream = sent
        .get("stream")
        .filter(|value| protocol == Protocol::Responses && **value != true);
    if stream.is_none() && required.iter().all(|name| sent.contains_key(*name)) {
        return Ok(bytes);
    }
    let mut body: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|_| HostedError::InvalidRequest)?;
    for name in required {
        if !sent.contains_key(*name) {
            body.shift_remove(*name);
        }
    }
    if let Some(stream) = stream {
        body.insert("stream".into(), stream.clone());
    }
    serde_json::to_vec(&body).map_err(|_| HostedError::InvalidRequest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::named_routes::set_effort;

    const PROVIDERS: [HostedProvider; 3] = [
        HostedProvider::Ollama,
        HostedProvider::Go,
        HostedProvider::Openrouter,
    ];
    const KEY: &str = "fixture-key";
    const BASE: &str = "http://127.0.0.1:9";

    fn request(provider: HostedProvider, protocol: Protocol, body: &Value) -> http::Request<Bytes> {
        let body = body.as_object().unwrap().clone();
        encode(provider, protocol, KEY, BASE, body).unwrap()
    }
    fn encoded(protocol: Protocol, body: &Value) -> Value {
        serde_json::from_slice(request(HostedProvider::Openrouter, protocol, body).body()).unwrap()
    }
    fn unchanged(protocol: Protocol, body: &Value) {
        for provider in PROVIDERS {
            let request = request(provider, protocol, body);
            let sent: Value = serde_json::from_slice(request.body()).unwrap();
            assert_eq!(&sent, body, "{provider:?}");
        }
    }

    fn responses_body() -> Value {
        json!({
            "model": "vendor/model", "stream": true, "store": false, "instructions": "Be brief.",
            "max_output_tokens": 64, "temperature": 1.0, "top_p": 1e-7, "include": ["fixture"],
            "reasoning": {"effort": "low", "summary": "auto"}, "tool_choice": "auto",
            "metadata": {"a": null}, "unknown_field": {"nested": [1, 2.50, null]},
            "tools": [
                {"type": "function", "name": "read", "parameters": {"anyOf": [{"type": "object"}]},
                 "cache_control": {"type": "ephemeral"}},
                {"type": "function", "name": "write", "description": "", "strict": null, "parameters": {}},
                {"type": "function", "name": "strict", "strict": true, "parameters": null},
                {"type": "custom", "name": "patch", "format": {"type": "grammar", "syntax": "lark"}},
                {"type": "web_search", "unknown": true},
            ],
            "input": [
                {"role": "user", "content": [
                    {"type": "input_text", "text": "hi", "cache_control": {"type": "ephemeral"}},
                    {"type": "input_image", "image_url": "data:image/png;base64,AA=="}]},
                {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque=="},
                {"type": "function_call", "id": "fc_1", "call_id": "call:1/odd", "name": "read", "arguments": "{ }"},
                {"type": "function_call_output", "call_id": "call:1/odd", "output": "ok"},
                {"type": "custom_tool_call", "call_id": "c2", "name": "patch", "input": "x"},
            ],
        })
    }
    fn messages_body() -> Value {
        json!({
            "model": "vendor/model", "stream": true, "max_tokens": 64, "temperature": 1.0,
            "cache_control": {"type": "ephemeral"}, "metadata": {"user_id": "fixture"},
            "thinking": {"type": "adaptive"}, "output_config": {"effort": "low"},
            "unknown_field": {"nested": [1, 2.50, null]},
            "system": [{"type": "text", "text": "Be brief.", "cache_control": {"type": "ephemeral", "ttl": "1h"}}],
            "tools": [
                {"name": "read", "input_schema": {"oneOf": [{"type": "object"}]}, "unknown": true},
                {"type": "web_search_20250305", "name": "web_search"},
            ],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "t", "signature": "opaque=="},
                    {"type": "redacted_thinking", "data": "opaque=="},
                    {"type": "tool_use", "id": "call:1/odd", "name": "read", "input": {}}]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "call:1/odd", "content": "", "is_error": false,
                     "cache_control": {"type": "ephemeral"}},
                    {"type": "text", "text": " "}]},
            ],
        })
    }
    fn with(mut body: Value, field: &str, value: Value) -> Value {
        body[field] = value;
        body
    }
    fn without(mut body: Value, field: &str) -> Value {
        body.as_object_mut().unwrap().shift_remove(field);
        body
    }

    #[test]
    fn responses_bodies_are_unchanged() {
        let body = responses_body();
        unchanged(Protocol::Responses, &body);
        for stream in [json!(false), Value::Null] {
            unchanged(Protocol::Responses, &with(body.clone(), "stream", stream));
        }
        for input in [json!("hello"), json!([])] {
            unchanged(Protocol::Responses, &with(body.clone(), "input", input));
        }
        for tools in [json!([]), Value::Null] {
            unchanged(Protocol::Responses, &with(body.clone(), "tools", tools));
        }
        for field in ["stream", "input", "tools"] {
            unchanged(Protocol::Responses, &without(body.clone(), field));
        }
    }

    #[test]
    fn messages_bodies_are_unchanged() {
        let body = messages_body();
        unchanged(Protocol::Messages, &body);
        unchanged(
            Protocol::Messages,
            &with(body.clone(), "stream", json!(false)),
        );
        for tools in [json!([]), Value::Null] {
            let body = with(body.clone(), "tools", tools);
            unchanged(
                Protocol::Messages,
                &with(body, "tool_choice", json!({"type": "none"})),
            );
        }
        for field in ["stream", "tools", "max_tokens", "messages"] {
            unchanged(Protocol::Messages, &without(body.clone(), field));
        }
    }

    #[test]
    fn cache_markers_that_rig_refuses_still_go_out() {
        let block = json!({"type": "text", "text": "x", "cache_control": {"type": "ephemeral"}});
        let content = Value::Array(vec![block; 5]);
        let body = with(
            messages_body(),
            "messages",
            json!([{"role": "user", "content": content}]),
        );
        unchanged(Protocol::Messages, &body);
        let request = request(HostedProvider::Ollama, Protocol::Messages, &body);
        assert_eq!(request.uri(), "http://127.0.0.1:9/v1/messages");
        assert_eq!(request.headers()["authorization"], "Bearer fixture-key");
    }

    #[test]
    fn addresses_and_credentials() {
        for (provider, protocol, path) in [
            (HostedProvider::Ollama, Protocol::Responses, "/v1/responses"),
            (HostedProvider::Ollama, Protocol::Messages, "/v1/messages"),
            (
                HostedProvider::Go,
                Protocol::Responses,
                "/inference/go/openai/v1/responses",
            ),
            (
                HostedProvider::Go,
                Protocol::Messages,
                "/inference/go/anthropic/v1/messages",
            ),
            (
                HostedProvider::Openrouter,
                Protocol::Responses,
                "/v1/responses",
            ),
            (
                HostedProvider::Openrouter,
                Protocol::Messages,
                "/v1/messages",
            ),
        ] {
            let (body, version) = match protocol {
                Protocol::Responses => (responses_body(), None),
                Protocol::Messages => (messages_body(), Some("2023-06-01")),
            };
            let request = request(provider, protocol, &body);
            assert_eq!(request.method(), "POST");
            assert_eq!(request.uri(), format!("{BASE}{path}").as_str());
            let mut names: Vec<_> = request.headers().keys().map(|k| k.as_str()).collect();
            names.sort_unstable();
            let mut expected = vec!["authorization", "content-type"];
            expected.extend(version.map(|_| "anthropic-version"));
            expected.sort_unstable();
            assert_eq!(names, expected);
            assert_eq!(request.headers()["authorization"], "Bearer fixture-key");
            let sent = request.headers().get("anthropic-version");
            assert_eq!(sent.map(|v| v.to_str().unwrap()), version);
            assert!(!format!("{request:?}").contains(KEY));
        }
    }

    #[test]
    fn effort_keeps_other_reasoning_fields() {
        let mut body = responses_body();
        set_effort(Protocol::Responses, body.as_object_mut().unwrap(), "high");
        let sent = encoded(Protocol::Responses, &body);
        assert_eq!(
            sent["reasoning"],
            json!({"effort": "high", "summary": "auto"})
        );
        assert_eq!(sent.get("output_config"), None);
        for reasoning in [Value::Null, json!({})] {
            let mut body = with(responses_body(), "reasoning", reasoning);
            set_effort(Protocol::Responses, body.as_object_mut().unwrap(), "high");
            assert_eq!(body["reasoning"], json!({"effort": "high"}));
        }
    }

    #[test]
    fn effort_uses_output_config() {
        let format = json!({"type": "json_schema", "schema": {}});
        let mut body = with(
            messages_body(),
            "output_config",
            json!({"effort": "low", "format": format}),
        );
        set_effort(Protocol::Messages, body.as_object_mut().unwrap(), "high");
        let sent = encoded(Protocol::Messages, &body);
        assert_eq!(
            sent["output_config"],
            json!({"effort": "high", "format": format})
        );
        assert_eq!(sent.get("reasoning"), None);
    }
}

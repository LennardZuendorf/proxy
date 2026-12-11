//! OMP speaks the native Responses protocol. Rig owns the ChatGPT dialect's
//! request encoding and authentication. Forwarding the resulting SSE body
//! preserves provider tool IDs, encrypted reasoning and cancellation.

use axum::{
    Json,
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use rig_core::{
    completion::CompletionRequest,
    http_client::HttpClientExt,
    providers::{
        chatgpt as provider,
        openai::{OpenAIConfig, responses_api::wire::Responses},
    },
    wire::{Body as WireBody, Mode, Wire},
};
use serde_json::{Value, json};
use std::env;

#[cfg(target_os = "macos")]
mod keychain {
    use rig_core::{
        error::BoxError,
        providers::auth::{FileTokenStore, StoreLock, TokenStore},
        wasm_compat::WasmBoxedFuture,
    };
    use security_framework::passwords;
    use security_framework_sys::base::errSecItemNotFound;
    use std::{io, path::PathBuf};

    // Existing installations use this Keychain service and refresh-lock directory.
    const SERVICE: &str = "genius-proxy";

    pub struct KeychainStore(FileTokenStore);

    impl KeychainStore {
        pub fn new() -> io::Result<Self> {
            let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("Missing HOME"))?;
            let dir = PathBuf::from(home).join("Library/Caches/genius-proxy/auth-locks");
            Ok(Self(FileTokenStore::new(dir)))
        }
    }

    impl TokenStore for KeychainStore {
        fn load<'a>(
            &'a self,
            key: &'a str,
        ) -> WasmBoxedFuture<'a, Result<Option<String>, BoxError>> {
            Box::pin(async move {
                match passwords::get_generic_password(SERVICE, key) {
                    Ok(bytes) => Ok(Some(String::from_utf8(bytes)?)),
                    Err(err) if err.code() == errSecItemNotFound => Ok(None),
                    Err(err) => Err(err.into()),
                }
            })
        }

        fn save<'a>(
            &'a self,
            key: &'a str,
            value: &'a str,
        ) -> WasmBoxedFuture<'a, Result<(), BoxError>> {
            Box::pin(async move {
                Ok(passwords::set_generic_password(
                    SERVICE,
                    key,
                    value.as_bytes(),
                )?)
            })
        }

        fn delete<'a>(&'a self, key: &'a str) -> WasmBoxedFuture<'a, Result<(), BoxError>> {
            Box::pin(async move {
                match passwords::delete_generic_password(SERVICE, key) {
                    Ok(()) => Ok(()),
                    Err(err) if err.code() == errSecItemNotFound => Ok(()),
                    Err(err) => Err(err.into()),
                }
            })
        }

        // Reuse Rig's cross-process refresh lock. Only the lock file lives here.
        fn lock<'a>(&'a self, key: &'a str) -> WasmBoxedFuture<'a, Result<StoreLock, BoxError>> {
            self.0.lock(key)
        }
    }

    pub fn authenticator() -> io::Result<rig_core::providers::chatgpt::auth::Authenticator> {
        use rig_core::providers::{
            auth::DeviceCodeHandler,
            chatgpt::auth::{AuthSource, Authenticator},
        };
        Ok(Authenticator::new(
            AuthSource::OAuth,
            KeychainStore::new()?,
            DeviceCodeHandler::default(),
            false,
        )
        .with_app_name("rproxy"))
    }
}

pub async fn login() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    {
        use provider::auth::{SignInMethod, SignInPrompt};
        keychain::authenticator()?
            .sign_in(
                &rig_reqwest::shared(),
                SignInMethod::detect(false),
                |prompt| match prompt {
                    SignInPrompt::Browser(page) if !page.browser_launched => {
                        eprintln!("Open this sign-in page: {}", page.authorize_url)
                    }
                    SignInPrompt::Browser(_) => {
                        eprintln!("Complete ChatGPT sign-in in your browser.")
                    }
                    SignInPrompt::BrowserUnavailable(_) => eprintln!(
                        "Browser callback unavailable. Follow Rig's device sign-in prompt."
                    ),
                },
            )
            .await
            .map_err(|_| "ChatGPT sign-in failed. Try the login command again.")?;
        println!("ChatGPT sign-in saved in macOS Keychain.");
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    Err("Interactive ChatGPT login requires macOS Keychain. Supply CHATGPT_ACCESS_TOKEN on this platform.".into())
}

fn error(status: StatusCode, kind: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error":{"type":kind,"message":message}})),
    )
        .into_response()
}

async fn config() -> Result<OpenAIConfig, Response> {
    if env::var_os("CHATGPT_ACCESS_TOKEN").is_some() {
        return OpenAIConfig::from_env_with(&provider::DIALECT).map_err(|_| {
            error(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "Invalid ChatGPT credential configuration.",
            )
        });
    }

    #[cfg(target_os = "macos")]
    {
        let auth = keychain::authenticator().map_err(|_| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "configuration_error",
                "Could not access the ChatGPT sign-in configuration.",
            )
        })?;
        let context = auth.auth_context(&rig_reqwest::shared()).await.map_err(|err| {
            match err {
                rig_core::providers::auth::AuthError::Message(_) => error(StatusCode::UNAUTHORIZED,"authentication_error","Run rproxy login chatgpt, then retry."),
                _ => error(StatusCode::BAD_GATEWAY,"authentication_error","Could not load or refresh ChatGPT sign-in. Check access to Keychain and the network."),
            }
        })?;
        let mut config = OpenAIConfig::with_key(&provider::DIALECT, context.api_key);
        if let Some(account) = context.account_id {
            config = config.with_account_id(account);
        }
        Ok(config)
    }
    #[cfg(not(target_os = "macos"))]
    Err(error(
        StatusCode::UNAUTHORIZED,
        "authentication_error",
        "Set CHATGPT_ACCESS_TOKEN to a ChatGPT subscription access token.",
    ))
}

fn native_request(mut payload: serde_json::Map<String, Value>) -> CompletionRequest {
    // Rig's Responses wire reads native input items from the per-provider
    // options before it builds the conversation. Preserve tool IDs and
    // encrypted reasoning exactly as the client sent them.
    let input = payload.remove("input").expect("validated input");
    let max_tokens = payload.remove("max_output_tokens").and_then(|v| v.as_u64());
    payload.remove("model");
    let mut request = CompletionRequest::from(Vec::new())
        .additional_params(Value::Object(payload))
        .max_tokens(max_tokens);
    request.provider_options = serde_json::from_value(json!({
        "chatgpt": {"openai.responses": {"input":input}}
    }))
    .expect("static provider and section names");
    request
}

pub async fn responses(
    model: &str,
    headers: &HeaderMap,
    mut payload: serde_json::Map<String, Value>,
) -> Response {
    if payload.get("stream") != Some(&Value::Bool(true)) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "The ChatGPT subscription route requires stream: true.",
        );
    }

    let session = payload
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .or_else(|| headers.get("session-id").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("session_id").and_then(|v| v.to_str().ok()))
        .map(str::to_owned);
    match payload.get_mut("input") {
        Some(value @ Value::String(_)) => {
            *value = json!([{"role":"user","content":value.take()}]);
        }
        Some(Value::Array(items)) if !items.is_empty() => {}
        _ => {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "Supply nonempty Responses input.",
            );
        }
    }
    let mut request = native_request(payload);
    request.options.cache_key = session;
    let config = match config().await {
        Ok(config) => config,
        Err(mut response) => {
            response.extensions_mut().insert(crate::routing::NoFallback);
            return response;
        }
    };
    let Ok(encoded) = Responses::new(config, model).encode(request, Mode::Streaming) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Rig could not encode this Responses request for ChatGPT.",
        );
    };
    let (parts, WireBody::Bytes(bytes)) = encoded.request.into_parts() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_error",
            "Expected a JSON request from Rig.",
        );
    };
    let upstream = Request::from_parts(parts, Bytes::from(bytes));
    match rig_reqwest::shared().send_streaming(upstream).await {
        Ok(reply) => {
            let (mut parts, stream) = reply.into_parts();
            crate::strip_hop_headers(&mut parts.headers);
            parts
                .headers
                .entry(header::CONTENT_TYPE)
                .or_insert(HeaderValue::from_static("text/event-stream"));
            Response::from_parts(parts, Body::from_stream(stream))
        }
        Err(err) => {
            let Some(status) = err.non_success_status() else {
                return error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    "Could not reach ChatGPT.",
                );
            };
            let mut response =
                Response::new(Body::from(err.non_success_body().unwrap_or("").to_owned()));
            *response.status_mut() = status;
            if let Some(headers) = err.non_success_headers() {
                for name in [
                    header::CONTENT_TYPE,
                    header::RETRY_AFTER,
                    header::HeaderName::from_static("x-request-id"),
                ] {
                    if let Some(value) = headers.get(&name) {
                        response.headers_mut().insert(name, value.clone());
                    }
                }
            }
            response
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rig_encodes_native_tool_input() {
        let config = OpenAIConfig::with_key(&provider::DIALECT, "fixture");
        let body = json!({"stream":true,"instructions":"Read the file.","prompt_cache_key":"s",
            "store":false,"tools":[{"type":"function","name":"read","parameters":{"type":"object","properties":{}}}],
            "input":[{"role":"user","content":[{"type":"input_text","text":"read"}]}]});
        let mut req = native_request(body.as_object().unwrap().clone());
        req.options.cache_key = Some("s".to_owned());
        let w = Responses::new(config, "fixture-responses-model");
        let result = w.encode(req, Mode::Streaming);
        result.expect("synthetic tool request");
    }
}

fn presence_status(result: Result<(), i32>, not_found: i32) -> &'static str {
    match result {
        Ok(()) => "saved_login_present",
        Err(code) if code == not_found => "saved_login_unknown",
        Err(_) => "saved_login_unknown",
    }
}

pub fn saved_login_status() -> &'static str {
    // Debug builds expose an isolated test boundary; release builds always query the store.
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("RPROXY_TEST_LOGIN_STATUS") {
        return match value.to_str() {
            Some("present") => "saved_login_present",
            Some("absent") => "saved_login_absent",
            _ => "saved_login_unknown",
        };
    }
    #[cfg(target_os = "macos")]
    {
        use security_framework::item::{ItemClass, ItemSearchOptions};
        use security_framework_sys::base::errSecItemNotFound;
        let result = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service("genius-proxy")
            .account(provider::PROVIDER_NAME)
            .limit(1)
            .skip_authenticated_items(true)
            .search()
            .map(|_| ())
            .map_err(|e| e.code());
        // Items requiring authentication are skipped and may appear absent.
        presence_status(result, errSecItemNotFound)
    }
    #[cfg(not(target_os = "macos"))]
    {
        presence_status(Err(0), 1)
    }
}

#[cfg(test)]
mod presence_tests {
    use super::presence_status;
    #[test]
    fn maps_presence_without_accessing_credentials() {
        assert_eq!(presence_status(Ok(()), -1), "saved_login_present");
        assert_eq!(presence_status(Err(-1), -1), "saved_login_unknown");
        assert_eq!(presence_status(Err(-2), -1), "saved_login_unknown");
    }
}

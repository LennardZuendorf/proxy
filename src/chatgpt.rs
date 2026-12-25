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

pub(crate) async fn config() -> Result<OpenAIConfig, Response> {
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

fn valid_fixture_config(config: &OpenAIConfig) -> bool {
    let Some(account) = config.account_id.as_deref() else {
        return false;
    };
    if account.is_empty()
        || account.len() > 256
        || !account
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return false;
    }
    let token = config.api_key.expose();
    if !token.starts_with("fixture-") || token.len() <= "fixture-".len() {
        return false;
    }
    let Ok(uri) = config.base_url.parse::<axum::http::Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("http")
        && matches!(uri.host(), Some("127.0.0.1" | "[::1]" | "::1"))
        && uri.port_u16().is_some()
        && uri
            .authority()
            .is_some_and(|authority| !authority.as_str().contains('@'))
}

/// Resolve fixture credentials from the environment only, without invoking authentication.
pub(crate) fn fixture_config() -> Option<OpenAIConfig> {
    env::var_os("RPROXY_CODEX_FIXTURE")?;
    env::var_os("CHATGPT_ACCESS_TOKEN")?;
    let config = OpenAIConfig::from_env_with(&provider::DIALECT).ok()?;
    valid_fixture_config(&config).then_some(config)
}

/// Whether ChatGPT takes this body, or what is wrong with it. Sends nothing.
pub(crate) fn accepts(body: &Value) -> Result<(), &'static str> {
    check(body.get("stream"), body.get("input"))
}

fn check(stream: Option<&Value>, input: Option<&Value>) -> Result<(), &'static str> {
    if stream != Some(&Value::Bool(true)) {
        return Err("The ChatGPT subscription route requires stream: true.");
    }
    match input {
        Some(Value::String(_)) => Ok(()),
        Some(Value::Array(items)) if !items.is_empty() => Ok(()),
        _ => Err("Supply nonempty Responses input."),
    }
}

fn validate_payload(payload: &mut serde_json::Map<String, Value>) -> Result<(), &'static str> {
    check(payload.get("stream"), payload.get("input"))?;
    if let Some(value @ Value::String(_)) = payload.get_mut("input") {
        *value = json!([{"role":"user","content":value.take()}]);
    }
    Ok(())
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
    if let Err(message) = validate_payload(&mut payload) {
        return error(StatusCode::BAD_REQUEST, "invalid_request_error", message);
    }
    let config = match config().await {
        Ok(config) => config,
        Err(mut response) => {
            response.extensions_mut().insert(crate::routing::NoFallback);
            return response;
        }
    };
    responses_with_config(model, headers, payload, config).await
}

pub(crate) async fn responses_with_config(
    model: &str,
    headers: &HeaderMap,
    payload: serde_json::Map<String, Value>,
    config: OpenAIConfig,
) -> Response {
    responses_with_transport(model, headers, payload, config, false).await
}

pub(crate) async fn fixture_responses_with_config(
    model: &str,
    headers: &HeaderMap,
    payload: serde_json::Map<String, Value>,
    config: OpenAIConfig,
) -> Response {
    if env::var_os("RPROXY_CODEX_FIXTURE").is_none() || !valid_fixture_config(&config) {
        return error(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "Invalid ChatGPT fixture configuration.",
        );
    }
    responses_with_transport(model, headers, payload, config, true).await
}

async fn responses_with_transport(
    model: &str,
    headers: &HeaderMap,
    mut payload: serde_json::Map<String, Value>,
    config: OpenAIConfig,
    fixture: bool,
) -> Response {
    if let Err(message) = validate_payload(&mut payload) {
        return error(StatusCode::BAD_REQUEST, "invalid_request_error", message);
    }

    let session = payload
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .or_else(|| headers.get("session-id").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("session_id").and_then(|v| v.to_str().ok()))
        .map(str::to_owned);
    let mut request = native_request(payload);
    request.options.cache_key = session;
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
    static FIXTURE_CLIENT: std::sync::LazyLock<
        Result<rig_reqwest::ReqwestClient, rig_reqwest::reqwest::Error>,
    > = std::sync::LazyLock::new(|| {
        rig_reqwest::reqwest::Client::builder()
            .no_proxy()
            .redirect(rig_reqwest::reqwest::redirect::Policy::none())
            .retry(rig_reqwest::reqwest::retry::never())
            .build()
            .map(rig_reqwest::ReqwestClient::from)
    });
    let result = if fixture {
        let client = match FIXTURE_CLIENT.as_ref() {
            Ok(client) => client,
            Err(_) => {
                return error(
                    StatusCode::BAD_GATEWAY,
                    "api_error",
                    "Could not initialize fixture transport.",
                );
            }
        };
        client.send_streaming(upstream).await
    } else {
        rig_reqwest::shared().send_streaming(upstream).await
    };
    match result {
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

/// Fixture-only quota evidence. Real app-server credentials are never sent here.
pub(crate) async fn fixture_quota(
    config: &OpenAIConfig,
    selector: &str,
) -> Result<crate::quota::Observation, ()> {
    use std::{process::Stdio, time::Duration};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        process::Command,
    };
    let path = env::var_os("RPROXY_CODEX_FIXTURE").ok_or(())?;
    let account = config.account_id.as_deref().ok_or(())?;
    if !valid_fixture_config(config) || selector != account {
        return Err(());
    }
    let mut child = Command::new(path)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ())?;
    let mut input = child.stdin.take().ok_or(())?;
    let mut output = BufReader::new(child.stdout.take().ok_or(())?);
    let exchange = async {
        async fn call(
            input: &mut tokio::process::ChildStdin,
            output: &mut BufReader<tokio::process::ChildStdout>,
            value: Value,
            id: u64,
        ) -> Result<Value, ()> {
            let mut line = serde_json::to_vec(&value).map_err(|_| ())?;
            line.push(b'\n');
            input.write_all(&line).await.map_err(|_| ())?;
            input.flush().await.map_err(|_| ())?;
            let mut reply = Vec::new();
            // Bound fixture output and reject notifications or unrelated replies.
            let n = (&mut *output)
                .take(65537)
                .read_until(b'\n', &mut reply)
                .await
                .map_err(|_| ())?;
            if n == 0 || n > 65536 {
                return Err(());
            }
            let result: Value = serde_json::from_slice(&reply).map_err(|_| ())?;
            if result.get("id").and_then(Value::as_u64) != Some(id) || result.get("error").is_some()
            {
                return Err(());
            }
            result.get("result").cloned().ok_or(())
        }
        call(&mut input, &mut output, json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"rproxy","version":"1"},"capabilities":{"experimentalApi":true}}}), 1).await?;
        input
            .write_all(b"{\"method\":\"initialized\"}\n")
            .await
            .map_err(|_| ())?;
        call(&mut input, &mut output, json!({"id":2,"method":"account/login/start","params":{"type":"chatgptAuthTokens","accessToken":config.api_key.expose(),"chatgptAccountId":account}}), 2).await?;
        let result = call(
            &mut input,
            &mut output,
            json!({"id":3,"method":"account/rateLimits/read"}),
            3,
        )
        .await?;
        if result.get("fixtureAccountId").and_then(Value::as_str) != Some(account) {
            return Err(());
        }
        parse_fixture_limits(&result)
    };
    tokio::time::timeout(Duration::from_secs(3), exchange)
        .await
        .map_err(|_| ())?
}

fn parse_fixture_limits(result: &Value) -> Result<crate::quota::Observation, ()> {
    use crate::quota::{Freshness, Observation, QuotaBucket, Scope, Units, classify_window};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let now = SystemTime::now();
    let mut buckets = Vec::new();
    let mut parse = |name: &str, value: &Value| -> Result<(), ()> {
        for (window_name, window) in [
            ("primary", value.get("primary")),
            ("secondary", value.get("secondary")),
        ] {
            let Some(window) = window.filter(|v| !v.is_null()) else {
                continue;
            };
            let minutes = window
                .get("windowDurationMins")
                .and_then(Value::as_u64)
                .filter(|v| *v > 0)
                .ok_or(())?;
            let duration = Duration::from_secs(minutes.checked_mul(60).ok_or(())?);
            let used = window
                .get("usedPercent")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
                .ok_or(())?;
            let reset = window
                .get("resetsAt")
                .and_then(Value::as_u64)
                .and_then(|v| UNIX_EPOCH.checked_add(Duration::from_secs(v)))
                .ok_or(())?;
            let freshness = if reset <= now {
                Freshness::Stale
            } else {
                Freshness::Fresh
            };
            buckets.push(QuotaBucket {
                id: format!("{name}:{window_name}"),
                scope: Scope::Account,
                window: classify_window(Some(duration), false),
                duration: Some(duration),
                units: Units::Percent,
                remaining_percent: Some(100.0 - used),
                observed_at: now,
                reset_at: Some(reset),
                freshness,
            });
        }
        Ok(())
    };
    if let Some(keyed) = result
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    {
        for (name, value) in keyed {
            parse(name, value)?;
        }
    } else {
        parse("legacy", result.get("rateLimits").ok_or(())?)?;
    }
    if buckets.is_empty() {
        return Err(());
    }
    let freshness = if buckets.iter().any(|b| b.freshness == Freshness::Stale) {
        Freshness::Stale
    } else if !buckets
        .iter()
        .any(|b| b.window == crate::quota::Window::FiveHour)
        || !buckets
            .iter()
            .any(|b| b.window == crate::quota::Window::Weekly)
    {
        Freshness::Unavailable
    } else {
        Freshness::Fresh
    };
    Ok(Observation {
        buckets,
        freshness,
        observed_at: now,
    })
}

/// An opaque identity binds quota evidence to the exact synthetic fixture context.
pub(crate) async fn fixture_quota_identity(
    config: &OpenAIConfig,
) -> Option<(String, crate::quota::Observation)> {
    let account = config.account_id.as_deref()?;
    let observation = fixture_quota(config, account).await.ok()?;
    Some((fixture_generation(config, account), observation))
}

fn fixture_generation(config: &OpenAIConfig, account: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    config.api_key.expose().hash(&mut hash);
    account.hash(&mut hash);
    config.base_url.hash(&mut hash);
    format!("chatgpt-fixture-{:016x}", hash.finish())
}

#[cfg(test)]
mod fixture_tests {
    use super::*;
    use crate::quota::{Freshness, Window};
    use std::time::{SystemTime, UNIX_EPOCH};
    fn window(minutes: u64, reset: u64) -> Value {
        json!({"windowDurationMins":minutes,"usedPercent":50,"resetsAt":reset})
    }
    #[test]
    fn fixture_limits_partial_and_stale_are_not_healthy() {
        let future = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let partial =
            parse_fixture_limits(&json!({"rateLimits":{"primary":window(300,future)}})).unwrap();
        assert_eq!(partial.freshness, Freshness::Unavailable);
        assert_eq!(partial.buckets[0].window, Window::FiveHour);
        let stale = parse_fixture_limits(
            &json!({"rateLimits":{"primary":window(300,1),"secondary":window(10080,future)}}),
        )
        .unwrap();
        assert_eq!(stale.freshness, Freshness::Stale);
        assert_eq!(stale.buckets[1].window, Window::Weekly);
        assert!(parse_fixture_limits(&json!({"rateLimits":{"primary":window(0,future)}})).is_err());
    }
    #[test]
    fn fixture_configuration_rejects_nonlocal_or_unsafe_context() {
        let mut config = OpenAIConfig::with_key(&provider::DIALECT, "fixture-token")
            .with_account_id("fixture-account");
        config.base_url = "http://127.0.0.1:8000".into();
        assert!(valid_fixture_config(&config));
        config.base_url = "http://localhost:8000".into();
        assert!(!valid_fixture_config(&config));
        config.base_url = "http://127.0.0.1:8000".into();
        config.account_id = Some("unsafe/account".into());
        assert!(!valid_fixture_config(&config));
        config.account_id = Some("fixture-account".into());
        config.api_key = "real-token".into();
        assert!(!valid_fixture_config(&config));
    }
    #[tokio::test]
    async fn malformed_requests_return_400_before_authentication() {
        let headers = HeaderMap::new();
        let payload = json!({"input":"hello"}).as_object().unwrap().clone();
        assert_eq!(
            responses("model", &headers, payload).await.status(),
            StatusCode::BAD_REQUEST
        );
        let payload = json!({"stream":true,"input":[]})
            .as_object()
            .unwrap()
            .clone();
        assert_eq!(
            responses("model", &headers, payload).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    #[test]
    fn identity_changes_with_credential_and_account() {
        let first = OpenAIConfig::with_key(&provider::DIALECT, "fixture-one");
        let second = OpenAIConfig::with_key(&provider::DIALECT, "fixture-two");
        let identity = fixture_generation(&first, "fixture-account-one");
        assert_eq!(identity, fixture_generation(&first, "fixture-account-one"));
        assert_ne!(identity, fixture_generation(&second, "fixture-account-one"));
        assert_ne!(identity, fixture_generation(&first, "fixture-account-two"));
    }
    #[tokio::test]
    async fn mismatched_selector_never_starts_fixture() {
        let config = OpenAIConfig::with_key(&provider::DIALECT, "fixture-token")
            .with_account_id("fixture-account");
        assert!(fixture_quota(&config, "different").await.is_err());
    }
}

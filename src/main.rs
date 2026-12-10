mod chatgpt;
mod meridian;
mod rig_meridian;

use std::{env, error::Error, future::IntoFuture, net::SocketAddr};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{
        HeaderMap, HeaderValue, StatusCode, Uri,
        header::{CONNECTION, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
    routing::post,
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Value, json};

type HttpClient = Client<HttpConnector, Body>;

#[derive(Clone)]
struct Proxy {
    client: HttpClient,
    meridian: SocketAddr,
    model: String,
    api_key: Option<HeaderValue>,
}

fn address(variable: &str, default: &str) -> Result<SocketAddr, Box<dyn Error>> {
    let value = match env::var(variable) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => default.into(),
        Err(error) => return Err(error.into()),
    };
    let address: SocketAddr = value.parse().map_err(|_| format!("invalid {variable}"))?;
    if !address.ip().is_loopback() {
        return Err(format!("{variable} must be a loopback socket address").into());
    }
    Ok(address)
}

// A peer can nominate additional hop-by-hop fields in any Connection header.
fn strip_hop_headers(headers: &mut HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|name| name.trim().to_owned())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

fn api_error(status: StatusCode, kind: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"type": "error", "error": {"type": kind, "message": message}})),
    )
        .into_response()
}

async fn messages(
    State(proxy): State<Proxy>,
    uri: Uri,
    mut headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(&body) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Expected a JSON object.",
        );
    };
    match payload.get("model").and_then(Value::as_str) {
        Some("genius") => {}
        Some(_) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "not_found_error",
                "Unknown model alias.",
            );
        }
        None => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "Expected a model string.",
            );
        }
    }
    strip_hop_headers(&mut headers);
    for name in [
        "host",
        "content-length",
        "authorization",
        "x-api-key",
        "cookie",
    ] {
        headers.remove(name);
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(key) = proxy.api_key {
        headers.insert("x-api-key", key);
    }
    rig_meridian::forward(proxy.meridian, &proxy.model, uri, headers, payload).await
}

async fn run(owned: &mut Option<tokio::process::Child>) -> Result<(), Box<dyn Error>> {
    let listen = address("PROXY_ADDR", "127.0.0.1:8788")?;
    let meridian = address("MERIDIAN_ADDR", "127.0.0.1:3456")?;
    if listen == meridian {
        return Err("PROXY_ADDR and MERIDIAN_ADDR must differ".into());
    }
    if meridian.port() == 0 {
        return Err("MERIDIAN_ADDR requires a nonzero port.".into());
    }
    let configured = match env::var("GENIUS_MODEL") {
        Ok(id) => Some(id),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("Invalid GENIUS_MODEL.".into()),
    };
    if configured.as_ref().is_some_and(|id| id.trim().is_empty()) {
        return Err("GENIUS_MODEL must contain a model ID.".into());
    }
    let api_key = match env::var("MERIDIAN_API_KEY") {
        Ok(value) if !value.is_empty() => {
            let mut key = HeaderValue::from_str(&value).map_err(|_| "Invalid MERIDIAN_API_KEY.")?;
            key.set_sensitive(true);
            Some(key)
        }
        Ok(_) | Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("Invalid MERIDIAN_API_KEY.".into()),
    };
    let listener = tokio::net::TcpListener::bind(listen).await?;
    if listener.local_addr()? == meridian {
        return Err("Proxy listener collides with MERIDIAN_ADDR.".into());
    }
    let client = Client::builder(TokioExecutor::new())
        .retry_canceled_requests(false)
        .build_http();
    let model = meridian::prepare(
        &client,
        meridian,
        api_key.as_ref(),
        configured.as_deref(),
        owned,
    )
    .await?;
    eprintln!(
        "Listening on http://{} for genius -> {model} via {meridian}",
        listener.local_addr()?
    );
    let proxy = Proxy {
        client,
        meridian,
        model,
        api_key,
    };
    let app = Router::new()
        .route("/v1/messages", post(messages))
        .route("/v1/responses", post(chatgpt::responses))
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .with_state(proxy.clone());
    let server = axum::serve(listener, app).into_future();
    tokio::pin!(server);
    if let Some(child) = owned {
        let status = tokio::select! {
            result = &mut server => return Ok(result?),
            status = child.wait() => status?,
        };
        // A competing Meridian can already serve the catalog while our CLI is
        // still printing the existing instance's dashboard before it exits.
        if !status.success()
            || meridian::probe(
                &proxy.client,
                meridian,
                proxy.api_key.as_ref(),
                Some(&proxy.model),
            )
            .await
            .is_err()
        {
            return Err(format!("Meridian child exited ({status})").into());
        }
        *owned = None;
        eprintln!("Using externally started Meridian at {meridian}");
    }
    server.await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    if let Some(command) = args.next() {
        const HELP: &str = "Usage: rproxy [login chatgpt]

Run without arguments to start the router. Use login chatgpt to connect your account.";
        if command == "--help" || command == "-h" {
            println!("{HELP}");
            return Ok(());
        }
        if command == "--version" || command == "-V" {
            println!("rproxy {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if command == "login"
            && args.next().is_some_and(|provider| provider == "chatgpt")
            && args.next().is_none()
        {
            return chatgpt::login().await;
        }
        return Err(HELP.into());
    }
    // Register before spawning so signals during discovery and startup also reap the child.
    #[cfg(unix)]
    let shutdown = {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        async move {
            tokio::select! { _ = interrupt.recv() => (), _ = terminate.recv() => () }
        }
    };
    #[cfg(not(unix))]
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    let mut owned = None;
    let result = tokio::select! {
        biased;
        _ = shutdown => Ok(()),
        result = run(&mut owned) => result,
    };
    if let Some(mut child) = owned {
        meridian::stop(&mut child).await?;
    }
    result
}

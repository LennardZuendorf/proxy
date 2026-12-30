mod alias_cli;
mod chatgpt;
mod config_cli;
mod connect;
mod hosted;
mod install;
mod menu;
mod meridian;
mod meridian_install;
mod meridian_usage;
mod migrate;
mod named_routes;
mod ollama_cloud;
mod opencode_go;
mod openrouter;
mod policy_setup;
mod portability;
mod provider_runtime;
mod provider_setup;
mod quota;
mod quota_identity;
mod rig_hosted;
mod rig_meridian;
mod route_cli;
mod route_policy;
mod routing;
mod service;
mod session_routes;
mod settings;
mod settings_shape;
mod settings_v0;
mod status;

use std::{
    env,
    error::Error,
    fmt::Display,
    future::IntoFuture,
    io::{self, Write},
    net::SocketAddr,
};

use axum::{
    Json, Router,
    body::Body,
    extract::DefaultBodyLimit,
    http::{HeaderMap, HeaderValue, StatusCode, header::CONNECTION},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::json;
use settings::Provider;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, oneshot};

type HttpClient = Client<HttpConnector, Body>;

#[derive(Clone)]
struct Proxy {
    status: status::StatusStore,
    client: HttpClient,
    meridian: SocketAddr,
    meridian_verified: Arc<AtomicBool>,
    ensure_meridian: mpsc::Sender<oneshot::Sender<Result<(), StatusCode>>>,
    api_key: Option<HeaderValue>,
    sessions: Option<Arc<session_routes::SessionRoutes>>,
    quota: quota::QuotaCache,
    providers: provider_runtime::ProviderRuntime,
    spread: route_policy::Spread,
}

impl Proxy {
    async fn ready_meridian(&self) -> Result<(), StatusCode> {
        if self.meridian_verified.load(Ordering::Acquire) && !meridian::gone(self.meridian).await {
            return Ok(());
        }
        let (reply, result) = oneshot::channel();
        self.ensure_meridian
            .send(reply)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        result.await.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE))
    }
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

const MERIDIAN_ADDR: &str = "127.0.0.1:3456";

fn meridian_key() -> Result<Option<HeaderValue>, &'static str> {
    match env::var("MERIDIAN_API_KEY") {
        Ok(value) if !value.is_empty() => {
            let mut key = HeaderValue::from_str(&value).map_err(|_| "Invalid MERIDIAN_API_KEY.")?;
            key.set_sensitive(true);
            Ok(Some(key))
        }
        Ok(_) | Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => Err("Invalid MERIDIAN_API_KEY."),
    }
}

fn http_client() -> HttpClient {
    Client::builder(TokioExecutor::new())
        .retry_canceled_requests(false)
        .build_http()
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

/// Print a line. A reader that went away must not end a command that still has work to do.
pub(crate) fn say(line: impl Display) {
    let _ = writeln!(io::stdout(), "{line}");
}

/// Print the error of a command for people. Returned from `main` it would be printed with
/// Debug, which escapes the quotes in paths and in commands to run.
fn explained(result: Result<(), Box<dyn Error>>) -> Result<(), Box<dyn Error>> {
    if let Err(error) = result {
        let _ = writeln!(io::stderr(), "Error: {error}");
        std::process::exit(1);
    }
    Ok(())
}

pub(crate) type EnsureMeridian = mpsc::Sender<oneshot::Sender<Result<(), StatusCode>>>;

async fn run(
    owned: &mut Option<tokio::process::Child>,
    control: &service::Control,
    status: status::StatusStore,
    ensure_meridian: EnsureMeridian,
    mut requests: mpsc::Receiver<oneshot::Sender<Result<(), StatusCode>>>,
) -> Result<(), Box<dyn Error>> {
    let listen = address("PROXY_ADDR", "127.0.0.1:8788")?;
    let meridian = address("MERIDIAN_ADDR", MERIDIAN_ADDR)?;
    if listen == meridian {
        return Err("PROXY_ADDR and MERIDIAN_ADDR must differ".into());
    }
    if meridian.port() == 0 {
        return Err("MERIDIAN_ADDR requires a nonzero port.".into());
    }
    let snapshot = settings::Snapshot::read(settings::path()?)?;
    let settings = &snapshot.settings;
    let uses_meridian = settings
        .routes
        .values()
        .flat_map(settings::RouteConfig::all_targets)
        .filter_map(|target| settings.connections.get(&target.connection))
        .any(|connection| connection.provider == settings::ConnectionProvider::Meridian);
    let api_key = meridian_key()?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    if listener.local_addr()? == meridian {
        return Err("Proxy listener collides with MERIDIAN_ADDR.".into());
    }
    let client = http_client();
    let mut verified = false;
    if uses_meridian {
        match meridian::prepare(&client, meridian, api_key.as_ref(), owned).await {
            Ok(_) => verified = true,
            Err(error) if error.kind() != io::ErrorKind::InvalidData => {
                if let Some(mut child) = owned.take() {
                    meridian::stop(&mut child).await?;
                }
                eprintln!(
                    "Meridian unavailable at startup: {error}. Other routes remain available."
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
    let sessions = (|| -> io::Result<_> {
        let session_path = settings::path()?.with_file_name("session-routes.json");
        std::fs::create_dir_all(
            session_path
                .parent()
                .ok_or_else(|| io::Error::other("Invalid session path"))?,
        )?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        session_routes::SessionRoutes::open_at(session_path, now).map(Arc::new)
    })()
    .map_err(|_| eprintln!("Session routing unavailable; routes in default mode remain available."))
    .ok();
    let proxy = Proxy {
        status,
        sessions,
        quota: quota::QuotaCache::default(),
        providers: provider_runtime::ProviderRuntime::keeping_paid(service::paid_marker()),
        spread: route_policy::Spread::default(),
        ensure_meridian,
        client,
        meridian,
        api_key,
        meridian_verified: Arc::new(AtomicBool::new(verified)),
    };
    let mut provider_tasks = tokio::task::JoinSet::new();
    let provider_proxy = proxy.clone();
    provider_tasks.spawn(async move { provider_proxy.providers.run(&provider_proxy).await });
    let app = Router::new()
        .route("/v1/messages", post(routing::inference))
        .route("/v1/responses", post(routing::inference))
        .route("/v1/models", get(routing::models))
        .route("/internal/routes/explain", get(named_routes::explain))
        .route("/internal/routes/binding", get(named_routes::binding))
        .route("/internal/routes/sessions", get(named_routes::sessions))
        .route("/internal/quota", get(named_routes::quota))
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .layer(axum::middleware::from_fn(service::count_active))
        .with_state(proxy.clone());
    eprintln!(
        "Listening on http://{} for {} routes",
        listener.local_addr()?,
        settings.routes.len()
    );
    if snapshot.legacy.is_some() {
        eprintln!(
            "Settings are in the 0.3.0 format and keep working. Migration pending: run rproxy settings migrate."
        );
    }
    control.ready();
    let server = axum::serve(listener, app).into_future();
    tokio::pin!(server);
    loop {
        tokio::select! {
            result = &mut server => return Ok(result?),
            status = async { owned.as_mut().expect("guarded").wait().await }, if owned.is_some() => {
                let status = status?;
                *owned = None;
                proxy.meridian_verified.store(false, Ordering::Release);
                eprintln!("Meridian child exited ({status}); other routes remain available.");
            }
            Some(reply) = requests.recv() => {
                if reply.is_closed() { continue; }
                let ready = if proxy.meridian_verified.load(Ordering::Acquire)
                    && !meridian::gone(meridian).await
                {
                    Ok(())
                } else {
                    // Startup owns the child even when an edit adds the first Meridian route.
                    // Continue accepting HTTP while a cold Meridian boots.
                    let prepare = async {
                        if owned.is_some() {
                            meridian::catalog(&proxy.client, meridian, proxy.api_key.as_ref()).await.map(|_| ())
                        } else {
                            meridian::prepare(&proxy.client, meridian, proxy.api_key.as_ref(), owned).await
                        }
                    };
                    let result = tokio::select! {
                        result = &mut server => return Ok(result?),
                        result = prepare => result,
                    };
                    if result.is_ok() { proxy.meridian_verified.store(true, Ordering::Release); }
                    result.map_err(|error| meridian::catalog_status(&error))
                };
                let _ = reply.send(ready);
            }
        }
    }
}

/// Resolves when a supervised server's input closes, which happens when the
/// supervisor ends. Never resolves for a server without one.
async fn supervisor_gone(supervised: bool) {
    let (gone, closed) = oneshot::channel::<()>();
    if supervised {
        // Not a Tokio blocking task, which the runtime would wait for on exit.
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            let _ = gone.send(());
        });
        let _ = closed.await;
    } else {
        std::future::pending().await
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    // How `rproxy start` runs the background server: a supervisor, and under it a worker.
    let command = args.next();
    let worker = cfg!(unix) && command.as_ref().is_some_and(|name| name == "__worker");
    if let Some(command) = command.filter(|_| !worker) {
        #[cfg(unix)]
        if command == "__supervise" {
            return Ok(service::supervise().await?);
        }
        if command == "--help" || command == "-h" {
            say(status::help());
            return Ok(());
        }
        if command == "--version" || command == "-V" {
            println!("rproxy {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if command == "aliases" || command == "alias" {
            let values = args
                .map(|arg| arg.into_string().map_err(|_| "Invalid argument"))
                .collect::<Result<Vec<_>, _>>()?;
            return alias_cli::run(command.to_str().ok_or("Invalid command")?, &values);
        }
        if command == "models" {
            let values = args.collect::<Vec<_>>();
            return match values.as_slice() {
                [] => provider_setup::models(false).await,
                [flag] if flag == "--json" => provider_setup::models(true).await,
                _ => Err("Usage: rproxy models [--json]".into()),
            };
        }
        if command == "install" {
            let values = args
                .map(|arg| arg.into_string().map_err(|_| "Invalid argument"))
                .collect::<Result<Vec<_>, _>>()?;
            let mut client = None;
            let mut dry_run = false;
            for value in &values {
                if value == "--dry-run" && !dry_run {
                    dry_run = true;
                } else if client.is_none() && !value.starts_with('-') {
                    client = Some(value.as_str());
                } else {
                    return Err(install::USAGE.into());
                }
            }
            return install::run(client, dry_run).await;
        }
        if command == "provider" {
            let values = args.collect::<Vec<_>>();
            return match values.as_slice() {
                [action] if action == "connect" => provider_setup::command(None).await,
                [action, provider] if action == "connect" && provider == "meridian" => {
                    provider_setup::command(Some(Provider::Meridian)).await
                }
                [action, provider] if action == "connect" && provider == "chatgpt" => {
                    provider_setup::command(Some(Provider::Chatgpt)).await
                }
                _ => Err("Usage: rproxy provider connect [meridian|chatgpt]".into()),
            };
        }
        if command == "route" {
            return explained(route_cli::command(args).await);
        }
        if command == "policy" {
            return explained(policy_setup::command(args).await);
        }
        if command == "quota" {
            let args = args
                .map(|arg| arg.into_string().map_err(|_| "Invalid quota argument."))
                .collect::<Result<Vec<_>, _>>()?;
            return explained(quota_identity::command(args).await);
        }
        if command == "settings" {
            return explained(menu::run().await);
        }
        if command == "connection" || command == "mode" {
            let values = std::iter::once(command)
                .chain(args)
                .map(|arg| arg.into_string().map_err(|_| "Invalid argument"))
                .collect::<Result<Vec<_>, _>>()?;
            return explained(config_cli::command(values).await);
        }
        if command == "status" {
            let json = match (args.next(), args.next()) {
                (None, None) => false,
                (Some(flag), None) if flag == "--json" => true,
                _ => return explained(Err("Usage: rproxy status [--json]".into())),
            };
            return explained(service::show_status(json).await);
        }
        if let Some(action @ ("ensure" | "start" | "stop" | "restart")) = command.to_str()
            && args.len() == 0
        {
            return explained(service::command(action).await);
        }
        if command == "login" {
            const USAGE: &str =
                "Usage: rproxy login chatgpt | rproxy login meridian [--chatgpt [PROFILE]]";
            let args: Vec<_> = args.collect();
            return match args.as_slice() {
                [flag] if flag == "--help" || flag == "-h" => {
                    say(USAGE);
                    Ok(())
                }
                [provider] if provider == "chatgpt" => chatgpt::login().await,
                [provider] if provider == "meridian" => explained(meridian_install::login().await),
                [provider, flag, rest @ ..]
                    if provider == "meridian" && flag == "--chatgpt" && rest.len() <= 1 =>
                {
                    let profile = match rest.first() {
                        Some(profile) => {
                            profile.to_str().ok_or("Invalid Meridian profile name.")?
                        }
                        None => "rproxy-chatgpt",
                    };
                    explained(meridian_install::login_chatgpt(profile).await)
                }
                _ => explained(Err(USAGE.into())),
            };
        }
        if command == "meridian" {
            return explained(meridian_install::command(args).await);
        }
        return Err("Unknown command or invalid arguments. Run rproxy --help.".into());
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

    #[cfg(unix)]
    let control = if worker {
        meridian::join_server_group();
        service::Control::bind_worker()?
    } else {
        service::Control::bind()?
    };
    #[cfg(not(unix))]
    let control = service::Control::bind()?;
    let orphaned = supervisor_gone(worker);
    let status = status::StatusStore::default();
    let mut owned = None;
    let (ensure_meridian, requests) = mpsc::channel(16);
    let result = tokio::select! {
        biased;
        _ = shutdown => Ok(()),
        _ = orphaned => Ok(()),
        result = control.serve(&status, &ensure_meridian) => result.map_err(Into::into),
        result = run(&mut owned, &control, status.clone(), ensure_meridian.clone(), requests) => result,
    };
    if let Some(mut child) = owned {
        meridian::stop(&mut child).await?;
    }
    result
}

#[cfg(test)]
mod provider_setup_spec {
    #[test]
    fn suggestions_select_only_matching_families() {
        let ids = [
            "sonnet",
            "haiku",
            "unrelated-opus",
            "claude-opuslike-99",
            "auto",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let actual = crate::provider_setup::meridian_suggestions(&ids);
        assert_eq!(actual.len(), 2);
        assert_eq!(actual["responsive"], "sonnet");
        assert_eq!(actual["efficient"], "haiku");
    }
}

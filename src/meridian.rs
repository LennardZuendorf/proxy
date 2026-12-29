use std::{
    env,
    error::Error,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, StatusCode},
};
use serde_json::Value;
use tokio::{
    net::TcpStream,
    process::{Child, Command},
    time::{sleep, timeout},
};

use crate::{
    HttpClient,
    meridian_usage::{self, ProfileUsage},
};

/// Set in a supervised server: its Meridian stays in the server's process group,
/// which the supervisor ends after a crash.
static IN_SERVER_GROUP: AtomicBool = AtomicBool::new(false);

pub(crate) fn join_server_group() {
    IN_SERVER_GROUP.store(true, Ordering::Relaxed);
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct CatalogStatus(StatusCode);

impl std::fmt::Display for CatalogStatus {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "Meridian /v1/models returned {}. Check MERIDIAN_ADDR and MERIDIAN_API_KEY.",
            self.0
        )
    }
}
impl Error for CatalogStatus {}

pub(crate) fn catalog_status(error: &io::Error) -> StatusCode {
    error
        .get_ref()
        .and_then(|e| e.downcast_ref::<CatalogStatus>())
        .map_or(StatusCode::SERVICE_UNAVAILABLE, |status| status.0)
}

fn connection_refused(error: &(dyn Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(cause) = source {
        if cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::ConnectionRefused)
        {
            return true;
        }
        source = cause.source();
    }
    false
}

async fn inspect_catalog(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
) -> io::Result<Vec<String>> {
    let request = Request::get(format!("http://{addr}/v1/models"));
    let request = if let Some(key) = key {
        request.header("x-api-key", key)
    } else {
        request
    };
    let request = request
        .body(Body::empty())
        .expect("validated socket address");
    let response = client.request(request).await.map_err(|error| {
        if error.is_connect() && connection_refused(&error) {
            io::Error::from(io::ErrorKind::ConnectionRefused)
        } else {
            io::Error::other(format!("GET /v1/models on {addr} failed: {error}"))
        }
    })?;
    if response.status() != StatusCode::OK {
        let status = response.status();
        let kind = if status == StatusCode::NOT_FOUND {
            io::ErrorKind::InvalidData
        } else {
            io::ErrorKind::Other
        };
        return Err(io::Error::new(kind, CatalogStatus(status)));
    }
    let bytes = to_bytes(Body::new(response.into_body()), 1024 * 1024)
        .await
        .map_err(|_| io::Error::other("Meridian catalog exceeded 1 MiB or was interrupted"))?;
    let catalog: Value = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Meridian GET /v1/models returned invalid JSON",
        )
    })?;
    let entries = catalog["data"]
        .as_array()
        .filter(|_| catalog["object"] == "list")
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected Meridian /v1/models to return an OpenAI model list",
            )
        })?;
    entries
        .iter()
        .map(|entry| {
            entry["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Meridian catalog contains an invalid model ID",
                    )
                })
        })
        .collect()
}

pub(crate) async fn catalog(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
) -> io::Result<Vec<String>> {
    timeout(PROBE_TIMEOUT, inspect_catalog(client, addr, key))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timed out reading /v1/models from {addr}"),
            )
        })?
}

pub(crate) async fn probe(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    configured: Option<&str>,
) -> io::Result<String> {
    let ids = catalog(client, addr, key).await?;
    ids.into_iter()
        .find(|id| match configured {
            Some(configured) => id == configured,
            None => id == "opus" || id.starts_with("claude-opus-"),
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Requested Meridian model is absent from the model catalog.",
            )
        })
}

const USAGE_TIMEOUT: Duration = Duration::from_secs(15);

/// Read the usage of every profile, or say why it is unknown.
pub(crate) async fn usage(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
) -> Result<Vec<ProfileUsage>, &'static str> {
    const FAILED: &str = "Could not read usage from Meridian.";
    let read = async {
        let mut request = Request::get(format!("http://{addr}/v1/usage/quota/all"));
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let request = request
            .body(Body::empty())
            .expect("validated socket address");
        let response = client.request(request).await.map_err(|_| FAILED)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => {
                return Err("Update Meridian to 1.83.0 or newer to read usage.");
            }
            _ => return Err(FAILED),
        }
        let bytes = to_bytes(Body::new(response.into_body()), 1024 * 1024)
            .await
            .map_err(|_| FAILED)?;
        let value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
        meridian_usage::parse(&value, SystemTime::now())
            .map_err(|_| "Meridian sent usage that rproxy cannot read.")
    };
    timeout(USAGE_TIMEOUT, read).await.unwrap_or(Err(FAILED))
}

/// Read display-safe plan labels for the profiles in the quota report.
pub(crate) async fn profile_plans(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
) -> Option<meridian_usage::ProfilePlans> {
    let read = async {
        let mut request = Request::get(format!("http://{addr}/profiles/list"));
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let request = request
            .body(Body::empty())
            .expect("validated socket address");
        let response = client.request(request).await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let bytes = to_bytes(Body::new(response.into_body()), 1024 * 1024)
            .await
            .ok()?;
        let value = serde_json::from_slice(&bytes).ok()?;
        meridian_usage::profile_plans(&value)
    };
    timeout(PROBE_TIMEOUT, read).await.ok().flatten()
}

/// Where package managers put `meridian` and `node`.
fn package_folders() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let own = home.iter().flat_map(|home| {
        [".npm-global/bin", ".local/bin", ".linuxbrew/bin"].map(|folder| home.join(folder))
    });
    // Fixtures supply their own PATH and HOME. Keep system installs out of
    // both Meridian discovery and the child's search for Node.
    if env::var("RPROXY_TEST_SKIP_SYSTEM_PACKAGES").as_deref() == Ok("1") {
        return own.collect();
    }
    [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ]
    .map(PathBuf::from)
    .into_iter()
    .chain(own)
    .collect()
}

pub(crate) fn executable() -> Option<PathBuf> {
    package_executable("meridian").or_else(crate::meridian_install::installed)
}

/// A server started by a desktop app can have a PATH without package manager folders.
pub(crate) fn package_executable(name: &str) -> Option<PathBuf> {
    env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .chain(package_folders())
        .map(|folder| folder.join(name))
        .find(|candidate| runnable(candidate))
}

pub(crate) fn runnable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        file.is_file()
    }
}

pub(crate) fn with_package_path(command: &mut Command, executable: &Path) {
    let path = env::var_os("PATH").unwrap_or_default();
    let folders = executable
        .parent()
        .map(Path::to_owned)
        .into_iter()
        .chain(env::split_paths(&path))
        .chain(package_folders());
    if let Ok(path) = env::join_paths(folders) {
        command.env("PATH", path);
    }
}

/// Whether nothing listens where Meridian was.
pub(crate) async fn gone(addr: SocketAddr) -> bool {
    matches!(
        timeout(PROBE_TIMEOUT, TcpStream::connect(addr)).await,
        Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused
    )
}

/// The catalog, after asking the server to start Meridian when nothing listens.
pub(crate) async fn catalog_starting(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
) -> io::Result<Vec<String>> {
    let first = catalog(client, addr, key).await;
    let refused = matches!(&first, Err(e) if e.kind() == io::ErrorKind::ConnectionRefused);
    // The server keeps the Meridian it starts. Without one to start, do not start a server.
    if refused && executable().is_some() && start_through_server().await {
        return catalog(client, addr, key).await;
    }
    first
}

/// A server started from inside a coding agent inherits the agent's settings. Those
/// that point the agent at rproxy must not reach Meridian, which would ask Anthropic
/// for a route name as if it were a model.
pub(crate) fn drop_client_settings(command: &mut Command) {
    let ours = env::var("PROXY_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".into());
    let points_here = env::var("ANTHROPIC_BASE_URL")
        .is_ok_and(|url| url.trim_end_matches('/') == format!("http://{ours}"));
    let agent = env::var_os("CLAUDECODE").is_some();
    if !points_here && !agent {
        return;
    }
    for (name, _) in env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        let client = matches!(
            name,
            "CLAUDECODE" | "CLAUDE_CODE_ENTRYPOINT" | "CLAUDE_CODE_SESSION_ID"
        ) || points_here
            && (matches!(
                name,
                "ANTHROPIC_BASE_URL"
                    | "ANTHROPIC_AUTH_TOKEN"
                    | "ANTHROPIC_MODEL"
                    | "ANTHROPIC_SMALL_FAST_MODEL"
            ) || name.starts_with("ANTHROPIC_DEFAULT_"));
        if client {
            command.env_remove(name);
        }
    }
}

/// Have the server start Meridian. Says why when there can be no server.
pub(crate) async fn start_through_server() -> bool {
    crate::service::ensure_meridian()
        .await
        .unwrap_or_else(|reason| {
            eprintln!("{reason}");
            false
        })
}

pub async fn prepare(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    owned: &mut Option<Child>,
) -> io::Result<()> {
    match catalog(client, addr, key).await {
        Ok(_) => {
            eprintln!("Using existing Meridian at {addr}");
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
        Err(error) => return Err(error),
    }

    let found = executable();
    let program = found.clone().unwrap_or_else(|| "meridian".into());
    let mut command = Command::new(program);
    drop_client_settings(&mut command);
    // Meridian is a Node script. `node` sits beside it or where a package manager put it.
    if let Some(executable) = found.as_deref() {
        with_package_path(&mut command, executable);
    }
    command
        .env("MERIDIAN_HOST", addr.ip().to_string())
        .env("MERIDIAN_PORT", addr.port().to_string())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    if !IN_SERVER_GROUP.load(Ordering::Relaxed) {
        // A terminal's Ctrl-C then reaches only the server, which stops Meridian itself.
        command.process_group(0);
    }
    let child = command.spawn().map_err(|error| {
        let hint = format!("Could not launch Meridian: {error}. Run rproxy login meridian to set it up, or start your gateway on {addr}.");
        io::Error::new(error.kind(), hint)
    })?;
    let child = owned.insert(child);
    eprintln!(
        "Started Meridian on {addr} (pid {})",
        child.id().expect("new child")
    );
    let catalog_ready = async {
        loop {
            match catalog(client, addr, key).await {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    sleep(Duration::from_millis(150)).await
                }
                result => return result.map(|_| ()),
            }
        }
    };
    tokio::select! {
        biased;
        status = child.wait() => {
            let status = status?;
            // Meridian exits successfully if another instance wins the port during startup.
            if status.success() {
                catalog(client, addr, key).await?;
                *owned = None;
                eprintln!("Using externally started Meridian at {addr}");
                Ok(())
            } else {
                Err(io::Error::other(format!("Meridian exited before becoming ready ({status}). Check its startup output.")))
            }
        }
        result = timeout(STARTUP_TIMEOUT, catalog_ready) => result
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("Meridian on {addr} did not start within 30 seconds")))?,
    }
}

pub async fn stop(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let pid = child.id().expect("unreaped child") as libc::pid_t;
        // The unreaped Child handle keeps this pid from being recycled.
        // SAFETY: kill takes an integer pid and signal and uses no pointers.
        if unsafe { libc::kill(pid, libc::SIGTERM) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        if let Ok(status) = timeout(Duration::from_secs(5), child.wait()).await {
            return status.map(|_| ());
        }
    }
    child.kill().await
}

fn fixture_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn parse_fixture_quota(
    value: &Value,
    profile: &str,
    now: std::time::SystemTime,
) -> Option<(String, crate::quota::Observation)> {
    use crate::quota::{Freshness, Observation, QuotaBucket, Scope, Units, Window};
    use std::time::UNIX_EPOCH;
    if value.get("profile")?.as_str()? != profile {
        return None;
    }
    let generation = value.get("credentialGeneration")?.as_str()?;
    if !fixture_token(generation) {
        return None;
    }
    let mut buckets = Vec::new();
    let mut incomplete = false;
    for meter in value.get("buckets")?.as_array()? {
        let parsed = (|| {
            let id = meter.get("type")?.as_str()?;
            let (window, duration) = match id {
                "five_hour" => (Window::FiveHour, Duration::from_secs(5 * 3600)),
                "seven_day" => (Window::Weekly, Duration::from_secs(7 * 86400)),
                _ => return None,
            };
            let used = meter.get("utilization")?.as_f64()?;
            if !(0.0..=1.0).contains(&used) {
                return None;
            }
            let observed = UNIX_EPOCH
                .checked_add(Duration::from_millis(meter.get("observedAt")?.as_u64()?))?;
            let reset =
                UNIX_EPOCH.checked_add(Duration::from_millis(meter.get("resetsAt")?.as_u64()?))?;
            if observed > now || reset <= now {
                return None;
            }
            let freshness = if now.duration_since(observed).ok()? > Duration::from_secs(300) {
                Freshness::Stale
            } else {
                Freshness::Fresh
            };
            Some(QuotaBucket {
                id: id.into(),
                scope: Scope::Account,
                window,
                duration: Some(duration),
                units: Units::Percent,
                remaining_percent: Some((1.0 - used) * 100.0),
                observed_at: observed,
                reset_at: Some(reset),
                freshness,
            })
        })();
        if let Some(bucket) = parsed {
            buckets.push(bucket);
        } else {
            incomplete = true;
        }
    }
    if buckets.is_empty() {
        return None;
    }
    let freshness = if incomplete
        || buckets.len() != 2
        || buckets
            .iter()
            .filter(|b| b.window == Window::FiveHour)
            .count()
            != 1
        || buckets
            .iter()
            .filter(|b| b.window == Window::Weekly)
            .count()
            != 1
    {
        Freshness::Unavailable
    } else if buckets.iter().any(|b| b.freshness != Freshness::Fresh) {
        Freshness::Stale
    } else {
        Freshness::Fresh
    };
    Some((
        generation.to_owned(),
        Observation {
            buckets,
            freshness,
            observed_at: now,
        },
    ))
}

pub(crate) fn fixture_profile_matches(
    headers: &axum::http::HeaderMap,
    profile: &str,
    generation: &str,
) -> bool {
    headers.get_all("x-meridian-served-profile").iter().count() == 1
        && headers
            .get_all("x-meridian-credential-generation")
            .iter()
            .count()
            == 1
        && fixture_token(profile)
        && fixture_token(generation)
        && headers
            .get("x-meridian-served-profile")
            .and_then(|v| v.to_str().ok())
            == Some(profile)
        && headers
            .get("x-meridian-credential-generation")
            .and_then(|v| v.to_str().ok())
            == Some(generation)
}

pub(crate) async fn fixture_quota_identity(
    proxy: &crate::Proxy,
    profile: &str,
) -> Option<(String, crate::quota::Observation)> {
    if std::env::var("RPROXY_MERIDIAN_QUOTA_FIXTURE")
        .ok()
        .as_deref()
        != Some("1")
        || !proxy.meridian.ip().is_loopback()
        || !fixture_token(profile)
    {
        return None;
    }
    let key = proxy.api_key.as_ref()?;
    if !key.to_str().ok()?.starts_with("fixture-") {
        return None;
    }
    let read = async {
        let request = Request::get(format!(
            "http://{}/v1/usage/quota?profile={profile}",
            proxy.meridian
        ))
        .header("x-api-key", key)
        .body(Body::empty())
        .ok()?;
        let response = proxy.client.request(request).await.ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let bytes = to_bytes(Body::new(response.into_body()), 1024 * 1024)
            .await
            .ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        parse_fixture_quota(&value, profile, std::time::SystemTime::now())
    };
    timeout(PROBE_TIMEOUT, read).await.ok().flatten()
}

#[cfg(test)]
mod quota_fixture_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rejects_duplicate_receipts_and_duplicate_windows() {
        let mut headers = axum::http::HeaderMap::new();
        headers.append("x-meridian-served-profile", "p".parse().unwrap());
        headers.append("x-meridian-credential-generation", "g".parse().unwrap());
        assert!(fixture_profile_matches(&headers, "p", "g"));
        headers.append("x-meridian-served-profile", "p".parse().unwrap());
        assert!(!fixture_profile_matches(&headers, "p", "g"));
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let meter = json!({"type":"five_hour", "utilization":0.25, "observedAt":2000000000000u64, "resetsAt":2000003600000u64});
        let value =
            json!({"profile":"p", "credentialGeneration":"g", "buckets":[meter.clone(), meter]});
        assert_eq!(
            parse_fixture_quota(&value, "p", now).unwrap().1.freshness,
            crate::quota::Freshness::Unavailable
        );
    }
    #[test]
    fn accepts_matching_profile_and_valid_meter_only() {
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let value = json!({"profile":"p", "credentialGeneration":"fixture-gen", "buckets":[{"type":"five_hour","utilization":0.25,"observedAt":2000000000000u64,"resetsAt":2000003600000u64}]});
        let (generation, observation) = parse_fixture_quota(&value, "p", now).unwrap();
        assert_eq!(generation, "fixture-gen");
        assert_eq!(observation.buckets[0].remaining_percent, Some(75.0));
        assert!(parse_fixture_quota(&value, "other", now).is_none());
    }
}

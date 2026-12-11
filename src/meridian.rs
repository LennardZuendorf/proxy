use std::{error::Error, io, net::SocketAddr, process::Stdio, time::Duration};

use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, StatusCode},
};
use serde_json::Value;
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};

use crate::HttpClient;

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

    let mut command = Command::new("meridian");
    command
        .env("MERIDIAN_HOST", addr.ip().to_string())
        .env("MERIDIAN_PORT", addr.port().to_string())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().map_err(|error| {
        let hint = format!("Could not launch meridian from PATH: {error}. Install @rynfar/meridian or start Meridian on {addr}.");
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

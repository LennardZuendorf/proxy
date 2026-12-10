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
    configured: Option<&str>,
) -> io::Result<String> {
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
        return Err(io::Error::other(format!(
            "Meridian GET /v1/models on {addr} returned HTTP {}. Check MERIDIAN_ADDR and MERIDIAN_API_KEY.",
            response.status()
        )));
    }
    let bytes = to_bytes(Body::new(response.into_body()), 1024 * 1024)
        .await
        .map_err(|_| io::Error::other("Meridian catalog exceeded 1 MiB or was interrupted"))?;
    let catalog: Value = serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::other("Meridian GET /v1/models returned invalid JSON"))?;
    let entries = catalog["data"]
        .as_array()
        .filter(|_| catalog["object"] == "list")
        .ok_or_else(|| {
            io::Error::other("Expected Meridian /v1/models to return an OpenAI model list")
        })?;
    let mut ids = entries.iter().filter_map(|entry| entry["id"].as_str());
    let selected = match configured {
        Some(id) => ids.find(|&candidate| candidate == id),
        None => ids.find(|id| *id == "opus" || id.starts_with("claude-opus-")),
    };
    selected.map(str::to_owned).ok_or_else(|| {
        io::Error::other(match configured {
            Some(_) => "GENIUS_MODEL is absent from Meridian's /v1/models catalog",
            None => "Meridian advertised no Opus model. Inspect /v1/models and set GENIUS_MODEL.",
        })
    })
}

pub(crate) async fn probe(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    configured: Option<&str>,
) -> io::Result<String> {
    timeout(
        PROBE_TIMEOUT,
        inspect_catalog(client, addr, key, configured),
    )
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Timed out reading /v1/models from {addr}"),
        )
    })?
}

pub async fn prepare(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    configured: Option<&str>,
    owned: &mut Option<Child>,
) -> io::Result<String> {
    match probe(client, addr, key, configured).await {
        Ok(model) => {
            eprintln!("Using existing Meridian at {addr}");
            return Ok(model);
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
            match probe(client, addr, key, configured).await {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    sleep(Duration::from_millis(150)).await
                }
                result => return result,
            }
        }
    };
    tokio::select! {
        biased;
        status = child.wait() => {
            let status = status?;
            // Meridian exits successfully if another instance wins the port during startup.
            if status.success() {
                let model = probe(client, addr, key, configured).await?;
                *owned = None;
                eprintln!("Using externally started Meridian at {addr}");
                Ok(model)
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

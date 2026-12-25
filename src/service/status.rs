//! Passive adapter. Keep action locks, startup, settings and provider work out
//! of the status client. A missing socket alone cannot establish a stop.
use super::unix::Paths;
use crate::status::{MAX_BYTES, Snapshot, State};
use std::{
    fs::OpenOptions,
    io::{self, ErrorKind},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, timeout_at},
};

fn stopped(paths: &Paths) -> io::Result<Snapshot> {
    let owner = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&paths.owner);
    match owner {
        Ok(file) => {
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o077 != 0
            {
                return Err(ErrorKind::PermissionDenied.into());
            }
            // A shared probe never waits for boot or shutdown.
            match file.try_lock_shared() {
                Ok(()) => (),
                Err(std::fs::TryLockError::WouldBlock) => return Err(ErrorKind::WouldBlock.into()),
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(Snapshot::new(State::Stopped))
}

async fn frame(mut socket: UnixStream, op: u8, limit: usize) -> io::Result<Vec<u8>> {
    socket.write_u8(op).await?;
    let mut bytes = Vec::new();
    socket
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

async fn read(paths: &Paths) -> io::Result<Snapshot> {
    match std::fs::symlink_metadata(&paths.socket) {
        Ok(meta) if !std::os::unix::fs::FileTypeExt::is_socket(&meta.file_type()) => {
            return Err(ErrorKind::InvalidData.into());
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    let socket = match UnixStream::connect(&paths.socket).await {
        Ok(socket) => socket,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return stopped(paths);
        }
        Err(e) => return Err(e),
    };
    // S is the passive supervisor report (#40). Older listeners close
    // unknown opcodes without replying. J alone is authoritative on this base.
    let bytes = frame(socket, b'S', 4096).await?;
    if bytes.is_empty() {
        return worker(paths).await;
    }
    let mut before = Lifecycle::parse(&bytes)?;
    for _ in 0..2 {
        if before.service.state != State::Running {
            return Ok(before.state_only());
        }
        let mut live = worker(paths).await?;
        if live.service.state != State::Running {
            return Err(ErrorKind::InvalidData.into());
        }
        // Bracket the live read with the same worker generation. A restart
        // invalidates both the details and the readiness acknowledgement.
        let bytes = frame(UnixStream::connect(&paths.socket).await?, b'S', 4096).await?;
        let after = Lifecycle::parse(&bytes)?;
        if after.service.state != State::Running {
            return Ok(after.state_only());
        }
        if after.generation == before.generation {
            live.service = after.service;
            return Ok(live);
        }
        before = after;
    }
    Err(ErrorKind::InvalidData.into())
}

// Only this boundary needs supervisor metadata. Generation and stop intent
// stay on the private channel. #40 owns persisted state when it is offline.
#[derive(serde::Deserialize)]
struct Lifecycle {
    protocol: u8,
    generation: u64,
    #[serde(default)]
    explicitly_stopped: bool,
    #[serde(default)]
    can_start: serde_json::Value,
    #[serde(flatten)]
    service: crate::status::Service,
}

impl Lifecycle {
    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let mut report: Self = serde_json::from_slice(bytes)?;
        if report.protocol != 1 {
            return Err(ErrorKind::InvalidData.into());
        }
        if report.explicitly_stopped {
            report.service.state = State::Stopped;
            report.service.retry_at_ms = None;
        } else if report.service.state == State::Failed && report.can_start.as_bool() == Some(true)
        {
            report.service.can_start = Some(true);
        }
        Ok(report)
    }

    fn state_only(self) -> Snapshot {
        let mut snapshot = Snapshot::new(self.service.state);
        snapshot.service = self.service;
        snapshot
    }
}

async fn worker(paths: &Paths) -> io::Result<Snapshot> {
    let bytes = frame(UnixStream::connect(&paths.socket).await?, b'J', MAX_BYTES).await?;
    if !bytes.is_empty() {
        return Snapshot::decode(&bytes);
    }
    let reply = frame(UnixStream::connect(&paths.socket).await?, b'?', 1).await?;
    match reply.as_slice() {
        b"R" => Ok(Snapshot::new(State::Running)),
        b"B" => Ok(Snapshot::new(State::Starting)),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

pub(super) async fn observe() -> io::Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let paths = Paths::passive()?;
    timeout_at(deadline, read(&paths)).await?
}

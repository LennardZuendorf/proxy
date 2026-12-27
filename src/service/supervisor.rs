//! Keeps one server process running. It owns the profile's lock and control
//! socket, so both outlive a crash of the server, which listens on a socket of
//! its own and runs in its own process group together with its Meridian.
use super::unix::{Control, Paths, version};
use crate::{
    connect::stable_executable,
    status::{FailureCode, State, millis},
};
use serde_json::json;
use std::{
    env, io,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy},
    net::UnixStream,
    process::{Child, ChildStdin, Command},
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep, timeout},
};

/// Waits before each restart. A crash after the last one is final.
const BACKOFF: [u64; 5] = [1, 2, 4, 8, 16];
const CRASH_WINDOW: Duration = Duration::from_secs(600);
/// The server gives Meridian five seconds to end.
const SERVER_STOP_WAIT: Duration = Duration::from_secs(8);
const GROUP_STOP_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(80);

struct Server {
    /// Resolved once: the file behind a running program can be replaced or removed.
    executable: PathBuf,
    child: Option<Child>,
    /// The server's input. Held here because `wait` would otherwise close it.
    input: Option<ChildStdin>,
    /// The process group of `child`, which a reaped child no longer reports.
    group: Option<u32>,
    socket: PathBuf,
    state: State,
    generation: u64,
    /// Whether any server of this supervisor became ready.
    was_ready: bool,
    crashes: Vec<Instant>,
    failure: Option<(FailureCode, u64)>,
    retry: Option<(Instant, u64)>,
}

impl Server {
    fn spawn(&mut self) -> io::Result<()> {
        let mut command = Command::new(&self.executable);
        command
            .arg("__worker")
            // The pipe closes when this process ends, however it ends.
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = command.spawn()?;
        self.input = child.stdin.take();
        self.group = child.id();
        self.child = Some(child);
        self.state = State::Starting;
        self.generation += 1;
        self.retry = None;
        Ok(())
    }

    /// Start again. A server that cannot be started counts as one more crash.
    fn restart(&mut self) {
        if self.spawn().is_err() {
            self.crashed();
        }
    }

    fn report(&self) -> serde_json::Value {
        let mut report = json!({
            "protocol": 1,
            "supervised": true,
            "version": version(),
            "generation": self.generation,
            "state": self.state,
            "can_start": self.state == State::Failed,
        });
        if let Some((code, at_ms)) = self.failure {
            report["last_failure"] = json!({"code": code, "at_ms": at_ms});
        }
        if let Some((_, at_ms)) = self.retry {
            report["retry_at_ms"] = at_ms.into();
        }
        report
    }

    /// Plan the restart after a crash, or give up.
    fn crashed(&mut self) {
        let now = Instant::now();
        self.crashes.retain(|at| now - *at < CRASH_WINDOW);
        let now_ms = millis(SystemTime::now()).unwrap_or_default();
        match BACKOFF.get(self.crashes.len()) {
            Some(&seconds) => {
                self.state = State::Recovering;
                self.failure = Some((FailureCode::UnexpectedExit, now_ms));
                self.retry = Some((now + Duration::from_secs(seconds), now_ms + seconds * 1000));
            }
            None => {
                self.state = State::Failed;
                self.failure = Some((FailureCode::RestartLimit, now_ms));
                self.retry = None;
            }
        }
        self.crashes.push(now);
    }

    /// End the server and whatever is left in its process group.
    async fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if ask(&self.socket, b'Q').await == Some(b'Q') {
            let _ = timeout(SERVER_STOP_WAIT, child.wait()).await;
        }
        end_group(self.group).await;
        let _ = child.wait().await;
    }
}

/// One byte from the server. Nothing when it does not listen yet or does not answer.
async fn ask(socket: &PathBuf, op: u8) -> Option<u8> {
    let exchange = async {
        let mut server = UnixStream::connect(socket).await?;
        server.write_u8(op).await?;
        server.read_u8().await
    };
    timeout(Duration::from_secs(1), exchange).await.ok()?.ok()
}

/// Signal the group a server led, until nothing is left in it. The group number
/// stays reserved while it has a member.
async fn end_group(leader: Option<u32>) {
    let Some(group) = leader.and_then(|pid| libc::pid_t::try_from(pid).ok()) else {
        return;
    };
    // SAFETY: killpg takes integers and uses no pointers.
    let signal = |signal| unsafe { libc::killpg(group, signal) };
    if signal(libc::SIGTERM) != 0 {
        return;
    }
    let deadline = Instant::now() + GROUP_STOP_WAIT;
    while signal(0) == 0 && Instant::now() < deadline {
        sleep(POLL).await;
    }
    signal(libc::SIGKILL);
}

/// Answer one client, or pass it on to the server.
async fn relay(mut client: UnixStream, op: u8, socket: PathBuf) {
    let Ok(mut server) = UnixStream::connect(&socket).await else {
        return;
    };
    if server.write_u8(op).await.is_ok() {
        let _ = copy(&mut server, &mut client).await;
    }
}

async fn exited(child: &mut Option<Child>) -> io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        None => std::future::pending().await,
    }
}

/// Run until stopped. An error means the first server never became ready, so the
/// command that started this one can say that it did not start.
pub async fn run() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let control = Control::bind()?;
    let mut server = Server {
        executable: stable_executable(env::current_exe()?)?,
        child: None,
        input: None,
        group: None,
        socket: Paths::passive()?.for_worker().socket,
        state: State::Starting,
        generation: 0,
        was_ready: false,
        crashes: Vec::new(),
        failure: None,
        retry: None,
    };
    server.spawn()?;
    let mut ticks = tokio::time::interval(POLL);
    loop {
        tokio::select! {
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            accepted = control.listener.accept() => {
                let (mut client, _) = accepted?;
                let Ok(Ok(op)) = timeout(Duration::from_secs(1), client.read_u8()).await else {
                    continue;
                };
                match op {
                    b'S' => {
                        let report = server.report().to_string();
                        let _ = timeout(Duration::from_millis(100), client.write_all(report.as_bytes())).await;
                    }
                    b'Q' => {
                        let _ = client.write_u8(b'Q').await;
                        break;
                    }
                    // Without a server there is nothing to protect from an upgrade.
                    b'U' if server.child.is_none() => {
                        let _ = client.write_u8(b'Y').await;
                        break;
                    }
                    b'R' => {
                        if server.state == State::Failed {
                            server.crashes.clear();
                            server.restart();
                        }
                    }
                    // Answered here, so that it agrees with the report and never goes unanswered.
                    b'?' => {
                        let state = match server.state {
                            State::Running => b'R',
                            State::Failed => b'F',
                            _ => b'B',
                        };
                        let _ = client.write_u8(state).await;
                    }
                    _ if server.child.is_some() => {
                        tokio::spawn(relay(client, op, server.socket.clone()));
                    }
                    _ => (),
                }
            }
            status = exited(&mut server.child) => {
                server.child = None;
                let status = status?;
                end_group(server.group).await;
                // A clean exit was asked for: by a signal, or to make way for an upgrade.
                if status.success() {
                    return Ok(());
                }
                if !server.was_ready {
                    return Err(io::Error::other("The server did not become ready"));
                }
                server.crashed();
            }
            _ = sleep_until(server.retry) => server.restart(),
            _ = ticks.tick(), if server.state == State::Starting => {
                if ask(&server.socket, b'?').await == Some(b'R') {
                    server.state = State::Running;
                    server.was_ready = true;
                }
            }
        }
    }
    server.stop().await;
    Ok(())
}

async fn sleep_until(retry: Option<(Instant, u64)>) {
    match retry {
        Some((at, _)) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

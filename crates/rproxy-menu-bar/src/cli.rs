use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::time::{Instant, timeout_at};

use crate::status::{MAX_STATUS_BYTES, Snapshot, StatusError, parse_status};

// Leave time for child teardown and publishing the view within three seconds.
const STATUS_TIMEOUT: Duration = Duration::from_millis(2_800);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Start,
    Stop,
    Restart,
}

impl Action {
    fn argument(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadError {
    Launch,
    Read,
    Exit(Option<i32>),
    TimedOut,
    OutputTooLarge,
    Status(StatusError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessError {
    Launch,
    Wait,
    Exit(Option<i32>),
}

#[derive(Clone)]
pub struct Cli {
    executable: PathBuf,
    search_path: OsString,
}

impl Cli {
    pub fn resolve(path: Option<&OsStr>) -> Option<Self> {
        Self::resolve_with_fallbacks(
            path,
            &[Path::new("/opt/homebrew/bin"), Path::new("/usr/local/bin")],
        )
    }

    pub fn resolve_with_fallbacks(path: Option<&OsStr>, fallbacks: &[&Path]) -> Option<Self> {
        let directories: Vec<_> = path
            .into_iter()
            .flat_map(env::split_paths)
            .chain(fallbacks.iter().map(|directory| directory.to_path_buf()))
            .filter(|directory| directory.is_absolute())
            .collect();
        let executable = directories
            .iter()
            .map(|directory| directory.join("rproxy"))
            .find(|candidate| {
                fs::metadata(candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })?;
        // Finder can omit Homebrew directories from PATH. The CLI starts
        // providers such as Meridian by name, so they need the same search path.
        let search_path = env::join_paths(directories).ok()?;
        Some(Self {
            executable,
            search_path,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub async fn read_status(&self) -> Result<Snapshot, ReadError> {
        let deadline = Instant::now() + STATUS_TIMEOUT;
        let result = timeout_at(deadline, self.read_snapshot()).await;
        if Instant::now() >= deadline {
            return Err(ReadError::TimedOut);
        }
        result.map_err(|_| ReadError::TimedOut)?
    }

    async fn read_snapshot(&self) -> Result<Snapshot, ReadError> {
        let mut child = tokio::process::Command::new(&self.executable)
            .args(["status", "--json"])
            .env("PATH", &self.search_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ReadError::Launch)?;
        let stdout = child.stdout.take().ok_or(ReadError::Read)?;
        let mut output = Vec::new();
        stdout
            .take(MAX_STATUS_BYTES as u64 + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| ReadError::Read)?;
        if output.len() > MAX_STATUS_BYTES {
            return Err(ReadError::OutputTooLarge);
        }
        let exit = child.wait().await.map_err(|_| ReadError::Read)?;
        if !exit.success() {
            return Err(ReadError::Exit(exit.code()));
        }
        parse_status(&output).map_err(ReadError::Status)
    }

    pub fn run_action(&self, action: Action) -> Result<(), ProcessError> {
        let mut child = Command::new(&self.executable)
            .arg(action.argument())
            .env("PATH", &self.search_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ProcessError::Launch)?;
        let exit = child.wait().map_err(|_| ProcessError::Wait)?;
        if exit.success() {
            Ok(())
        } else {
            Err(ProcessError::Exit(exit.code()))
        }
    }
}

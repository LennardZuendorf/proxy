//! Local control channel. The listening process owns the instance lock through
//! Meridian shutdown. CLI commands stop it through its socket, never by PID.
#[cfg(unix)]
mod status;
#[cfg(unix)]
mod supervisor;
#[cfg(unix)]
pub use supervisor::run as supervise;

#[cfg(unix)]
pub async fn show_status(json: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    let snapshot = match status::observe().await {
        Ok(snapshot) => snapshot,
        Err(e) if !json && e.kind() == std::io::ErrorKind::WouldBlock => {
            crate::say("rproxy is starting or stopping");
            return Ok(());
        }
        Err(_) => {
            return Err(
                "Service status unavailable. Check the local service and profile permissions."
                    .into(),
            );
        }
    };
    if json {
        let bytes = snapshot
            .encode()
            .map_err(|_| "Could not encode service status.")?;
        std::io::stdout()
            .lock()
            .write_all(&bytes)
            .map_err(|_| "Could not write service status.")?;
    } else {
        crate::say(snapshot.human());
    }
    Ok(())
}

#[cfg(not(unix))]
pub async fn show_status(_: bool) -> Result<(), Box<dyn std::error::Error>> {
    Err("Service status requires macOS or Linux.".into())
}

#[cfg(unix)]
mod unix {
    use crate::say;
    use axum::{
        body::{Body, HttpBody},
        extract::Request,
        middleware::Next,
        response::Response,
    };
    use std::{
        env,
        fs::{self, File, OpenOptions},
        io::{self, ErrorKind, Read, Write},
        os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::UnixStream as BlockingStream,
            process::CommandExt,
        },
        path::{Path, PathBuf},
        pin::Pin,
        process::{Child, Command, Stdio},
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        task::{Context, Poll},
        thread,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };

    const START_WAIT: Duration = Duration::from_secs(40);
    const STOP_WAIT: Duration = Duration::from_secs(12);
    const POLL: Duration = Duration::from_millis(80);
    /// How long a new server waits for the owner lock. `status` and others take it for
    /// a moment to see whether it is free. A server holds it for longer than this.
    const LOOK_WAIT: Duration = Duration::from_millis(500);
    /// A server whose supervisor was killed takes this long to end its Meridian.
    const ORPHAN_WAIT: Duration = Duration::from_secs(8);
    /// Requests whose reply has not ended.
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);

    /// Set in a server that a supervisor runs.
    static SUPERVISED: AtomicBool = AtomicBool::new(false);

    #[derive(Clone)]
    pub(super) struct Paths {
        pub(super) socket: PathBuf,
        pub(super) owner: PathBuf,
        operations: PathBuf,
        /// Written by `stop`. It outlives the socket directory, which a system may clean.
        stopped: PathBuf,
    }

    impl Paths {
        /// The socket and lock of the server process that a supervisor runs.
        pub(super) fn for_worker(mut self) -> Self {
            self.socket.set_extension("worker");
            self.owner.set_extension("worker-owner");
            self
        }
    }

    impl Paths {
        fn new() -> io::Result<Self> {
            Self::discover(true)
        }
        pub(super) fn passive() -> io::Result<Self> {
            Self::discover(false)
        }
        fn discover(create: bool) -> io::Result<Self> {
            // Keep the socket path below the macOS sockaddr_un limit, even
            // with a long HOME or XDG_CONFIG_HOME. Scope it to the same user's
            // config and listen address so isolated profiles can coexist.
            let user = unsafe { libc::geteuid() };
            let dir = PathBuf::from(format!("/tmp/rproxy-{user}"));
            if create {
                match fs::DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => (),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e),
                }
            }
            match fs::symlink_metadata(&dir) {
                Err(e) if !create && e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(metadata)
                    if metadata.is_dir()
                        && metadata.uid() == user
                        && metadata.mode() & 0o077 == 0 => {}
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "Expected private directory {}",
                        dir.display()
                    )));
                }
            }
            let settings = crate::settings::path()?;
            let mut identity = settings.as_os_str().as_bytes().to_vec();
            identity.push(0);
            let listen = env::var("PROXY_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".into());
            identity.extend_from_slice(listen.as_bytes());
            let hash = identity.iter().fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
            });
            let base = dir.join(format!("{hash:016x}"));
            Ok(Self {
                socket: base.with_extension("sock"),
                owner: base.with_extension("owner"),
                operations: base.with_extension("lock"),
                stopped: settings.with_file_name(format!("stopped-{hash:016x}")),
            })
        }
    }

    /// A value that changes with each boot.
    #[cfg(target_os = "macos")]
    fn boot_id() -> String {
        let mut id = [0u8; 64];
        let mut len = id.len();
        // SAFETY: the name is NUL-terminated and `len` is the size of `id`.
        let read = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                id.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        let id = if read == 0 { &id[..len] } else { &[] };
        String::from_utf8_lossy(id)
            .trim_end_matches('\0')
            .to_owned()
    }

    #[cfg(not(target_os = "macos"))]
    fn boot_id() -> String {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map(|id| id.trim().to_owned())
            .unwrap_or_default()
    }

    /// Whether the user stopped this profile and did not restart the machine since.
    fn stopped_on_purpose(paths: &Paths) -> bool {
        fs::read_to_string(&paths.stopped).is_ok_and(|boot| boot == boot_id())
    }

    fn remember_stop(paths: &Paths) -> io::Result<()> {
        if let Some(parent) = paths.stopped.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&paths.stopped, boot_id())
    }

    fn forget_stop(paths: &Paths) -> io::Result<()> {
        match fs::remove_file(&paths.stopped) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Where a supervised server keeps what it learned about paid use, so that a
    /// restart nobody asked for does not forget it. Only for this boot.
    pub fn paid_marker() -> Option<(PathBuf, String)> {
        if !SUPERVISED.load(Ordering::Relaxed) {
            return None;
        }
        Some((paid_path(&Paths::passive().ok()?), boot_id()))
    }

    fn paid_path(paths: &Paths) -> PathBuf {
        let name = paths.stopped.file_name().unwrap_or_default();
        paths
            .stopped
            .with_file_name(name.to_string_lossy().replacen("stopped", "paid", 1))
    }

    fn forget_paid(paths: &Paths) {
        let _ = fs::remove_file(paid_path(paths));
    }

    fn lock_file(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
    }

    fn try_lock(file: &File) -> io::Result<bool> {
        match file.try_lock() {
            Ok(()) => Ok(true),
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub struct Control {
        pub(super) listener: UnixListener,
        ready: AtomicBool,
        paths: Paths,
        _owner: File,
    }

    impl Control {
        pub fn bind() -> io::Result<Self> {
            Self::bind_at(Paths::new()?, LOOK_WAIT)
        }

        pub fn bind_worker() -> io::Result<Self> {
            SUPERVISED.store(true, Ordering::Relaxed);
            Self::bind_at(Paths::new()?.for_worker(), ORPHAN_WAIT)
        }

        fn bind_at(paths: Paths, wait: Duration) -> io::Result<Self> {
            let owner = lock_file(&paths.owner)?;
            let deadline = Instant::now() + wait;
            while !try_lock(&owner)? {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        ErrorKind::AddrInUse,
                        "rproxy is already running or starting for this profile",
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            match fs::symlink_metadata(&paths.socket) {
                Ok(meta) if meta.file_type().is_socket() => fs::remove_file(&paths.socket)?,
                Ok(_) => {
                    return Err(io::Error::other(
                        "Unexpected file at rproxy control socket path",
                    ));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            let listener = UnixListener::bind(&paths.socket)?;
            Ok(Self {
                listener,
                ready: AtomicBool::new(false),
                paths,
                _owner: owner,
            })
        }

        pub fn ready(&self) {
            self.ready.store(true, Ordering::Release);
        }

        pub async fn serve(
            &self,
            status: &crate::status::StatusStore,
            meridian: &crate::EnsureMeridian,
        ) -> io::Result<()> {
            loop {
                let (mut client, _) = self.listener.accept().await?;
                let Ok(Ok(op)) =
                    tokio::time::timeout(Duration::from_secs(1), client.read_u8()).await
                else {
                    continue;
                };
                match op {
                    b'J' => {
                        let snapshot = if self.ready.load(Ordering::Acquire) {
                            status.snapshot()
                        } else {
                            crate::status::Snapshot::new(crate::status::State::Starting)
                        };
                        if let Ok(bytes) = snapshot.encode() {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(100),
                                client.write_all(&bytes),
                            )
                            .await;
                        }
                    }
                    b'2' => {
                        if self.ready.load(Ordering::Acquire) {
                            let _ = client.write_u8(b'2').await;
                        }
                    }
                    b'?' => {
                        let state = if self.ready.load(Ordering::Acquire) {
                            b'R'
                        } else {
                            b'B'
                        };
                        let _ = client.write_u8(state).await;
                    }
                    b'M' => {
                        // Meridian can take long to start. Keep answering others meanwhile.
                        let meridian = meridian.clone();
                        tokio::spawn(async move {
                            let (reply, result) = tokio::sync::oneshot::channel();
                            let ready = meridian.send(reply).await.is_ok()
                                && matches!(result.await, Ok(Ok(())));
                            let _ = client.write_u8(if ready { b'Y' } else { b'N' }).await;
                        });
                    }
                    b'Q' => {
                        let _ = client.write_u8(b'Q').await;
                        return Ok(());
                    }
                    // A newer release asks an idle server to make way.
                    b'U' => {
                        let idle = ACTIVE.load(Ordering::Acquire) == 0;
                        let _ = client.write_u8(if idle { b'Y' } else { b'N' }).await;
                        if idle {
                            return Ok(());
                        }
                    }
                    _ => (),
                }
            }
        }
    }

    impl Drop for Control {
        fn drop(&mut self) {
            // Still own the lock; a new server cannot have rebound the path.
            let _ = fs::remove_file(&self.paths.socket);
        }
    }

    fn query(paths: &Paths, op: u8) -> io::Result<Option<u8>> {
        let mut socket = match BlockingStream::connect(&paths.socket) {
            Ok(s) => s,
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut reply = [0];
        match socket
            .write_all(&[op])
            .and_then(|()| socket.read_exact(&mut reply))
        {
            Ok(()) => Ok(Some(reply[0])),
            // A server that is leaving closes without an answer.
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
                ) =>
            {
                Ok(None)
            }
            // One that is stopping or restarting its server answers late.
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Ok(Some(b'B'))
            }
            Err(e) => Err(e),
        }
    }

    /// Counts a request until its reply has been sent or dropped.
    struct Active;

    impl Drop for Active {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
        }
    }

    struct Counted {
        body: Body,
        _active: Active,
    }

    impl HttpBody for Counted {
        type Data = <Body as HttpBody>::Data;
        type Error = <Body as HttpBody>::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
            Pin::new(&mut self.body).poll_frame(context)
        }

        fn is_end_stream(&self) -> bool {
            self.body.is_end_stream()
        }

        fn size_hint(&self) -> http_body::SizeHint {
            self.body.size_hint()
        }
    }

    /// Middleware that keeps an upgrade from cutting a reply.
    pub async fn count_active(request: Request, next: Next) -> Response {
        ACTIVE.fetch_add(1, Ordering::AcqRel);
        let active = Active;
        next.run(request).await.map(|body| {
            Body::new(Counted {
                body,
                _active: active,
            })
        })
    }

    /// This release, as the report of a supervised server carries it.
    pub(super) fn version() -> Vec<u64> {
        env!("CARGO_PKG_VERSION")
            .split(['.', '-'])
            .take(3)
            .filter_map(|part| part.parse().ok())
            .collect()
    }

    /// Whether the supervisor that answers is of an earlier release than this command.
    fn outdated(paths: &Paths) -> io::Result<bool> {
        let mut socket = match BlockingStream::connect(&paths.socket) {
            Ok(socket) => socket,
            Err(_) => return Ok(false),
        };
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        socket.write_all(b"S")?;
        let mut report = Vec::new();
        if socket.take(4096).read_to_end(&mut report).is_err() {
            return Ok(false);
        }
        // A server without a supervisor closes without an answer.
        let Ok(report) = serde_json::from_slice::<serde_json::Value>(&report) else {
            return Ok(false);
        };
        let theirs = report["version"]
            .as_array()
            .map(|parts| parts.iter().filter_map(serde_json::Value::as_u64).collect());
        Ok(theirs.is_some_and(|theirs: Vec<u64>| theirs < version()))
    }

    /// Stop an idle server of an earlier release, so that `start` replaces it.
    fn retire_outdated(paths: &Paths) -> io::Result<()> {
        if !outdated(paths)? || query(paths, b'U')? != Some(b'Y') {
            return Ok(());
        }
        let owner = lock_file(&paths.owner)?;
        let deadline = Instant::now() + STOP_WAIT;
        while !try_lock(&owner)? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "Timed out waiting for the older rproxy to stop",
                ));
            }
            thread::sleep(POLL);
        }
        Ok(())
    }

    /// Fail with the reason when some other program holds the port. A server of this
    /// profile that outlived its supervisor still holds it, and leaves by itself.
    fn require_free_port(paths: &Paths) -> io::Result<()> {
        let address = std::env::var("PROXY_ADDR").unwrap_or_else(|_| "127.0.0.1:8788".into());
        let Ok(address) = address.parse::<std::net::SocketAddr>() else {
            return Ok(()); // The server reports the bad setting.
        };
        match std::net::TcpListener::bind(address) {
            Err(e)
                if e.kind() == ErrorKind::AddrInUse
                    && try_lock(&lock_file(&paths.clone().for_worker().owner)?)? =>
            {
                Err(io::Error::new(
                    ErrorKind::AddrInUse,
                    format!(
                        "Another program is using {address}. Stop it, or set PROXY_ADDR to a free port."
                    ),
                ))
            }
            _ => Ok(()),
        }
    }

    /// Where the background server runs: not in the folder of whichever project
    /// happened to start it, which may be deleted later.
    fn settled_folder() -> Option<PathBuf> {
        let absolute = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        // A relative override would name another profile from another folder.
        if std::env::var_os("XDG_CONFIG_HOME").is_some() && absolute("XDG_CONFIG_HOME").is_none() {
            return None;
        }
        absolute("HOME").filter(|home| home.is_dir())
    }

    fn start(paths: &Paths, explicit: bool) -> io::Result<()> {
        let mut child: Option<Child> = None;
        let mut retried = false;
        let deadline = Instant::now() + START_WAIT;
        loop {
            let state = query(paths, b'?')?;
            if state == Some(b'R') {
                if explicit {
                    say("rproxy is running");
                }
                // CLI exits after reaping is handed to init. In the persistent
                // settings UI, also reap the child when it eventually exits.
                if let Some(mut launched) = child {
                    thread::spawn(move || {
                        let _ = launched.wait();
                    });
                }
                return Ok(());
            }
            if state == Some(b'F') {
                if !explicit {
                    return Err(io::Error::other(
                        "rproxy stopped restarting after repeated crashes. Run rproxy start to retry.",
                    ));
                }
                if !retried {
                    // The supervisor answers this one by closing the connection.
                    let _ = query(paths, b'R');
                    retried = true;
                }
            }
            if let Some(launched) = &mut child {
                if let Some(status) = launched.try_wait()? {
                    return Err(io::Error::other(format!(
                        "rproxy exited before becoming ready ({status}). Run rproxy in the foreground for its diagnostic."
                    )));
                }
            } else if state.is_none() && try_lock(&lock_file(&paths.owner)?)? {
                require_free_port(paths)?;
                let mut command = Command::new(env::current_exe()?);
                if let Some(folder) = settled_folder() {
                    command.current_dir(folder);
                }
                command
                    .arg("__supervise")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // setsid is async-signal-safe and detaches the new server from
                // the terminal of the short-lived start command.
                unsafe {
                    command.pre_exec(|| {
                        if libc::setsid() < 0 {
                            Err(io::Error::last_os_error())
                        } else {
                            Ok(())
                        }
                    });
                }
                child = Some(command.spawn()?);
            }
            if Instant::now() >= deadline {
                if child.is_some() {
                    let _ = query(paths, b'Q');
                }
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "Timed out waiting for rproxy startup",
                ));
            }
            thread::sleep(POLL);
        }
    }

    fn stop(paths: &Paths) -> io::Result<()> {
        let deadline = Instant::now() + STOP_WAIT;
        let owner = lock_file(&paths.owner)?;
        let mut acknowledged = false;
        while !try_lock(&owner)? {
            if !acknowledged {
                acknowledged = query(paths, b'Q')? == Some(b'Q');
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "Timed out waiting for rproxy to stop",
                ));
            }
            thread::sleep(POLL);
        }
        say("rproxy is stopped");
        Ok(())
    }

    fn dispatch(action: &str) -> io::Result<()> {
        let paths = Paths::new()?;
        // Clients call `ensure` often. A ready server must not make them wait for a lock.
        if action == "ensure" && query(&paths, b'?')? == Some(b'R') && !outdated(&paths)? {
            return Ok(());
        }
        let operations = lock_file(&paths.operations)?;
        let deadline = Instant::now() + START_WAIT + STOP_WAIT;
        while !try_lock(&operations)? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "Another rproxy control command is still running",
                ));
            }
            thread::sleep(POLL);
        }
        match action {
            "ensure" if stopped_on_purpose(&paths) => Err(io::Error::other(
                "rproxy was stopped. Run rproxy start to use it again.",
            )),
            "ensure" => {
                retire_outdated(&paths)?;
                start(&paths, false)
            }
            "start" => {
                // A running server keeps what it learned, in memory and on disk.
                if query(&paths, b'?')? != Some(b'R') {
                    forget_paid(&paths);
                }
                forget_stop(&paths)?;
                start(&paths, true)
            }
            "stop" => {
                forget_paid(&paths);
                // Recorded first, so that no `ensure` starts it again in between.
                let remembered = remember_stop(&paths);
                stop(&paths)?;
                remembered.map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("Stopped, but a client may start it again: {e}"),
                    )
                })
            }
            "restart" => {
                forget_paid(&paths);
                forget_stop(&paths)?;
                stop(&paths)?;
                start(&paths, true)
            }
            _ => Err(io::Error::other("Unknown rproxy service command")),
        }
    }

    pub(crate) struct SettingsV2Guard {
        _operations: File,
        _owner: Option<File>,
        _worker: Option<File>,
    }

    /// Keep a lifecycle operation from racing the first v2 write. A worker
    /// that supports the new file acknowledges it on the private control socket.
    pub(crate) fn settings_v2_guard(stopped_only: bool) -> io::Result<SettingsV2Guard> {
        let paths = Paths::new()?;
        let operations = lock_file(&paths.operations)?;
        if !try_lock(&operations)? {
            return Err(io::Error::other(
                "Another rproxy control command is still running. Try again after it completes.",
            ));
        }
        let owner = lock_file(&paths.owner)?;
        let worker = lock_file(&paths.clone().for_worker().owner)?;
        let offline = try_lock(&owner)? && try_lock(&worker)?;
        if !offline && (stopped_only || query(&paths, b'2')? != Some(b'2')) {
            return Err(io::Error::other(
                "The running worker must be stopped before this settings upgrade. Finish active requests, run rproxy stop, then try again.",
            ));
        }
        Ok(SettingsV2Guard {
            _operations: operations,
            _owner: offline.then_some(owner),
            _worker: offline.then_some(worker),
        })
    }

    /// Whether a server of this profile runs, starts or stops, in the background
    /// or in a terminal.
    pub fn running() -> io::Result<bool> {
        Ok(!try_lock(&lock_file(&Paths::new()?.owner)?)?)
    }

    /// From now on this process ignores the signals that would end it. Tokio keeps
    /// its handlers for the life of the process, so there is nothing to release.
    /// They are handlers, not ignored signals, so a started server begins with
    /// the default actions.
    pub fn hold_signals() -> io::Result<()> {
        use tokio::signal::unix::{SignalKind, signal};
        for kind in [
            SignalKind::interrupt(),
            SignalKind::terminate(),
            SignalKind::hangup(),
        ] {
            let _ = signal(kind)?;
        }
        Ok(())
    }

    /// Have the server of this profile run with Meridian. False when it cannot,
    /// for example after `rproxy stop`. The error says why there is no server.
    pub async fn ensure_meridian() -> io::Result<bool> {
        tokio::task::spawn_blocking(|| {
            dispatch("ensure")?;
            let mut socket = BlockingStream::connect(&Paths::new()?.socket)?;
            socket.set_read_timeout(Some(START_WAIT))?;
            socket.write_all(b"M")?;
            let mut reply = [0];
            socket.read_exact(&mut reply).map_err(|e| {
                // A server from before this operation closes without an answer.
                if e.kind() == ErrorKind::UnexpectedEof {
                    io::Error::other(
                        "The running rproxy is from an earlier release. Run rproxy stop, then rproxy start.",
                    )
                } else {
                    e
                }
            })?;
            Ok(reply[0] == b'Y')
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn command(action: &str) -> Result<(), Box<dyn std::error::Error>> {
        if action == "status" {
            return super::show_status(false).await;
        }
        let action = action.to_owned();
        Ok(tokio::task::spawn_blocking(move || dispatch(&action)).await??)
    }
}

#[cfg(unix)]
pub use unix::{
    Control, command, count_active, ensure_meridian, hold_signals, paid_marker, running,
};

#[cfg(unix)]
pub(crate) use unix::settings_v2_guard;

#[cfg(not(unix))]
pub(crate) fn settings_v2_guard(_: bool) -> std::io::Result<()> {
    running().map(|_| ())
}

#[cfg(not(unix))]
pub fn paid_marker() -> Option<(std::path::PathBuf, String)> {
    None
}

#[cfg(not(unix))]
pub async fn count_active(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    next.run(request).await
}

#[cfg(not(unix))]
pub async fn ensure_meridian() -> std::io::Result<bool> {
    Ok(false)
}

#[cfg(not(unix))]
pub struct Control;

#[cfg(not(unix))]
impl Control {
    pub fn bind() -> std::io::Result<Self> {
        Ok(Self)
    }
    pub fn ready(&self) {}
    pub async fn serve(
        &self,
        _: &crate::status::StatusStore,
        _: &crate::EnsureMeridian,
    ) -> std::io::Result<()> {
        std::future::pending().await
    }
}

/// Without background control, a server that answers cannot be stopped from here.
#[cfg(not(unix))]
pub fn running() -> std::io::Result<bool> {
    let address = crate::address("PROXY_ADDR", "127.0.0.1:8788")
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let wait = std::time::Duration::from_secs(1);
    if std::net::TcpStream::connect_timeout(&address, wait).is_ok() {
        return Err(std::io::Error::other(format!(
            "A server answers on {address}. Stop rproxy, then try again. Nothing was changed."
        )));
    }
    Ok(false)
}

#[cfg(not(unix))]
pub fn hold_signals() -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
pub async fn command(_: &str) -> Result<(), Box<dyn std::error::Error>> {
    Err("Background service control is supported on macOS and Linux. Run rproxy in the foreground on this platform.".into())
}

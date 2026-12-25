use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rproxy_menu_bar::cli::{Action, Cli, ProcessError, ReadError};

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn install(&self, script: &str) {
        let path = self.dir.path().join("rproxy");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn cli(&self) -> Cli {
        Cli::resolve_with_fallbacks(Some(self.dir.path().as_os_str()), &[]).unwrap()
    }
}

#[test]
fn cli_resolves_only_absolute_executable_files() {
    let first = Fake::new();
    let fallback = Fake::new();
    let fallbacks = &[fallback.dir.path()];
    let path = env::join_paths([Path::new("relative"), first.dir.path()]).unwrap();
    assert!(Cli::resolve_with_fallbacks(Some(&path), fallbacks).is_none());
    fallback.install("exit 0");
    assert_eq!(
        Cli::resolve_with_fallbacks(Some(&path), fallbacks)
            .unwrap()
            .executable(),
        fallback.dir.path().join("rproxy")
    );
    first.install("exit 0");
    assert_eq!(
        Cli::resolve_with_fallbacks(Some(&path), fallbacks)
            .unwrap()
            .executable(),
        first.dir.path().join("rproxy")
    );
    fs::set_permissions(
        first.dir.path().join("rproxy"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(Cli::resolve_with_fallbacks(Some(&path), &[]).is_none());
    assert!(Cli::resolve_with_fallbacks(Some(OsStr::new("tests:.")), &[]).is_none());
}

#[tokio::test]
async fn cli_sends_exact_arguments_and_discards_stderr() {
    let fake = Fake::new();
    fake.install(
        r#"
case "$1" in
    status)
        test "$#" -eq 2 && test "$2" = "--json" || exit 3
        echo 'private output' >&2
        echo '{"schema_version":1,"observed_at_ms":1800000000000,"service":{"state":"running"}}'
        ;;
    start|stop|restart)
        test "$#" -eq 1 || exit 4
        test ! -t 0 || exit 5
        test ! -t 1 || exit 6
        test ! -t 2 || exit 7
        ;;
    *) exit 8 ;;
esac
"#,
    );
    let cli = fake.cli();
    assert!(cli.read_status().await.is_ok());
    for action in [Action::Start, Action::Stop, Action::Restart] {
        assert_eq!(cli.run_action(action), Ok(()));
    }
}

#[tokio::test]
async fn cli_passes_fallback_directories_to_children() {
    let first = Fake::new();
    let fallback = Fake::new();
    fallback.install("exit 0");
    fs::rename(
        fallback.dir.path().join("rproxy"),
        fallback.dir.path().join("fixture-provider"),
    )
    .unwrap();
    first.install(
        r#"
fixture-provider || exit 4
if test "$1" = status; then
    echo '{"schema_version":1,"observed_at_ms":1800000000000,"service":{"state":"running"}}'
fi
"#,
    );
    let cli =
        Cli::resolve_with_fallbacks(Some(first.dir.path().as_os_str()), &[fallback.dir.path()])
            .unwrap();
    assert!(cli.read_status().await.is_ok());
    assert_eq!(cli.run_action(Action::Start), Ok(()));
}

#[tokio::test]
async fn cli_bounds_runtime_and_output_and_sanitizes_failures() {
    let fake = Fake::new();
    fake.install(r#"echo 'private output' >&2; exit 9"#);
    let cli = fake.cli();
    assert_eq!(
        cli.read_status().await.unwrap_err(),
        ReadError::Exit(Some(9))
    );
    assert_eq!(
        cli.run_action(Action::Restart),
        Err(ProcessError::Exit(Some(9)))
    );

    fake.install("exec /usr/bin/yes");
    assert_eq!(
        cli.read_status().await.unwrap_err(),
        ReadError::OutputTooLarge
    );

    fake.install("exec /bin/sleep 15");
    let started = Instant::now();
    assert_eq!(cli.read_status().await.unwrap_err(), ReadError::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(3));

    // The status child's exit does not guarantee its stdout has reached EOF.
    fake.install("/bin/sleep 5 &");
    let started = Instant::now();
    assert_eq!(cli.read_status().await.unwrap_err(), ReadError::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn lifecycle_child_finishes_after_the_accessory_process_exits() {
    let fake = Fake::new();
    let sync_dir = tempfile::tempdir().unwrap();
    let started = sync_dir.path().join("started");
    let released = sync_dir.path().join("released");
    let completed = sync_dir.path().join("completed");
    fake.install(&format!(
        r#"
test "$#" -eq 1 && test "$1" = restart || exit 5
: > "{}"
for i in 1 2 3 4 5 6 7 8 9 10; do
    if test -f "{}"; then
        : > "{}"
        exit 0
    fi
    /bin/sleep 0.1
done
exit 6
"#,
        started.display(),
        released.display(),
        completed.display()
    ));
    let harness = Command::new(env::current_exe().unwrap())
        .args(["--exact", "lifecycle_harness"])
        .env("RPROXY_MENU_TEST_CLI_DIR", fake.dir.path())
        .env("RPROXY_MENU_TEST_STARTED", &started)
        .output()
        .unwrap();
    assert!(harness.status.success(), "temporary harness failed");
    assert!(!completed.exists());
    fs::write(&released, []).unwrap();
    wait_for_file(&completed);
}

#[test]
fn lifecycle_harness() {
    let Some(path) = env::var_os("RPROXY_MENU_TEST_CLI_DIR") else {
        return;
    };
    let cli = Cli::resolve_with_fallbacks(Some(&path), &[]).unwrap();
    std::thread::spawn(move || {
        let _ = cli.run_action(Action::Restart);
    });
    let started = PathBuf::from(env::var_os("RPROXY_MENU_TEST_STARTED").unwrap());
    wait_for_file(&started);
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for fixture");
        std::thread::sleep(Duration::from_millis(10));
    }
}

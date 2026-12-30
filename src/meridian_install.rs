use crate::{install, meridian};
use std::{error::Error, ffi::OsString, fs, io, path::PathBuf, process::Stdio};
use tokio::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const VERSION: &str = "1.101.0";
const MANIFEST: &str = include_str!("meridian-package/package.json");
const LOCKFILE: &str = include_str!("meridian-package/package-lock.json");
const MERIDIAN: &str = "node_modules/.bin/meridian";
const CLAUDE: &str = "node_modules/.bin/claude";

fn root() -> Result<PathBuf> {
    Ok(install::data_dir()?.join("meridian").join(VERSION))
}

pub(crate) fn installed() -> Option<PathBuf> {
    managed_executable(MERIDIAN)
}

fn managed_executable(relative: &str) -> Option<PathBuf> {
    let executable = root().ok()?.join(relative);
    meridian::runnable(&executable).then_some(executable)
}

async fn run(command: &mut Command, program: &str) -> Result<()> {
    let status = command
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !status.success() {
        return Err(format!("{program} exited with {status}").into());
    }
    Ok(())
}

async fn ensure_installed() -> Result<PathBuf> {
    if let Some(executable) = meridian::executable() {
        return Ok(executable);
    }
    let npm = meridian::package_executable("npm").ok_or(
        "Meridian setup requires Node.js 22.12 or later with npm. Homebrew installs it with Proxy.",
    )?;
    let node = meridian::package_executable("node").ok_or("Node.js is missing")?;
    let destination = root()?;
    if destination.symlink_metadata().is_ok() {
        return installed().ok_or_else(|| {
            format!(
                "Meridian setup found an incomplete installation at {}. Move it aside and retry.",
                destination.display()
            )
            .into()
        });
    }
    let parent = destination
        .parent()
        .expect("version directory has a parent");
    fs::create_dir_all(parent)?;
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(parent)?;
    fs::write(staged.path().join("package.json"), MANIFEST)?;
    fs::write(staged.path().join("package-lock.json"), LOCKFILE)?;

    eprintln!("Installing Meridian {VERSION} for Proxy…");
    let mut command = Command::new(&npm);
    meridian::with_package_path(&mut command, &npm);
    command
        .current_dir(staged.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .args([
            "ci",
            "--global=false",
            "--engine-strict",
            "--include=optional",
            "--bin-links",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--registry=https://registry.npmjs.org",
        ]);
    run(&mut command, "Meridian dependency installation").await?;

    // The pinned Claude wrapper needs its official installer to link the platform binary.
    // Run that one script explicitly after npm verifies the locked packages.
    let mut command = Command::new(node);
    command
        .current_dir(staged.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .arg("node_modules/@anthropic-ai/claude-code/install.cjs");
    run(&mut command, "Claude Code wrapper setup").await?;
    for (name, relative) in [("Meridian", MERIDIAN), ("Claude Code", CLAUDE)] {
        let executable = staged.path().join(relative);
        let mut command = Command::new(&executable);
        meridian::with_package_path(&mut command, &executable);
        command
            .current_dir(staged.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .arg("--version");
        run(&mut command, name).await?;
    }

    match install::publish_new(staged.path(), &destination) {
        Ok(()) => Ok(destination.join(MERIDIAN)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            installed().ok_or_else(|| error.into())
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn login() -> Result<()> {
    ensure_installed().await?;
    let claude = meridian::package_executable("claude")
        .or_else(|| managed_executable(CLAUDE))
        .ok_or("Claude Code is missing. Sign in with the Claude Code installation used by your Meridian gateway.")?;
    let mut command = Command::new(&claude);
    meridian::with_package_path(&mut command, &claude);
    meridian::drop_client_settings(&mut command);
    run(command.args(["auth", "login"]), "Claude Code sign-in").await
}

pub(crate) async fn login_chatgpt(profile: &str) -> Result<()> {
    if !crate::settings::safe_name(profile)
        || crate::settings_shape::looks_like_key(profile)
        || profile.starts_with('-')
        || matches!(profile, "." | "..")
    {
        return Err("Invalid Meridian profile name.".into());
    }
    command(["profile", "add", profile, "--chatgpt", "--headless"].map(OsString::from)).await
}

pub(crate) async fn command(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let executable = ensure_installed().await?;
    let mut command = Command::new(&executable);
    meridian::with_package_path(&mut command, &executable);
    meridian::drop_client_settings(&mut command);
    run(command.args(args), "Meridian").await
}

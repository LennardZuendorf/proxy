#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
mod tray;

#[cfg(target_os = "macos")]
fn main() {
    if let Err(error) = tray::run() {
        eprintln!("Could not start the rproxy menu bar app: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The rproxy menu bar app is available on macOS only");
}

#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
mod tray;

#[cfg(target_os = "macos")]
fn main() {
    if let Err(error) = tray::run() {
        eprintln!("rproxy Menu Bar could not start: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("rproxy Menu Bar is available on macOS only");
}

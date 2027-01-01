#[cfg(target_os = "macos")]
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "subscribe_status",
            "dismiss_status",
            "fit_status",
            "request_action",
            "quit_menu_bar",
        ]),
    ))
    .expect("build Tauri application");
}

#[cfg(not(target_os = "macos"))]
fn main() {}

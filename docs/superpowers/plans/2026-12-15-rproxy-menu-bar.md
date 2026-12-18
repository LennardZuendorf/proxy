# rproxy Menu Bar Implementation Plan

> **For agentic workers:** Follow the approved vibe execution flow with superpowers:subagent-driven-development or superpowers:executing-plans. Track steps using checkboxes.

**Goal:** Build an independent macOS menu bar app that displays rproxy service health, recent routing decisions and available quota freshness.

**Architecture:** A native AppKit status item toggles one Tauri WebView. A Rust controller owns CLI access, state and action gating. The WebView receives display data and invokes a fixed set of commands.

**Tech Stack:** Rust 1.97.1, Tauri 2.12.4, tauri-build 2.7.3, objc2, React, TypeScript, Vite, Tailwind CSS and shadcn/ui.

**Spec:** [rproxy menu bar for macOS](../specs/2026-12-15-rproxy-menu-bar-design.md)

## Global constraints

- Work in the linked menu bar checkout. All application files live under `crates/rproxy-menu-bar/`, with its own manifest, lockfile and target directory. The root build, release and daemon stay unchanged.
- Use the Mesh crate at e26ee4f as a read-only reference. Use rproxy's own brand from `assets/brand/`.
- Use isolated fixtures and fake executables. Keep the installed daemon and real config out of verification. Publish the implementation in a draft pull request. Release and installation stay outside scope.
- The routing thread owns production `rproxy status --json`. Keep the provisional version 1 field mapping in the Rust adapter and document the outstanding producer check.

## Review focus

- A status read launched before a lifecycle command exits cannot authorize another action.
- Stale, future, unknown and last-known service readings cannot authorize lifecycle actions. Unknown optional quota freshness cannot block a healthy service.
- A hung or noisy status command cannot stall the panel or leak raw output. Command failure cannot look like confirmed stopped.
- An accepted restart can finish after Quit. The panel cannot launch a duplicate action while the child is still running.
- Focus transfer to the status item cannot reopen the panel on a second click. An offset display or a narrow visible frame cannot clip the panel offscreen.

---

### Task 1 — Status contract and deterministic previews

**Files** — `.gitignore`, `Cargo.toml`, `Cargo.lock`, `src/lib.rs`, `src/status.rs`, `fixtures/running.json`, `fixtures/stale.json`, `fixtures/offline.json`.

**Interface** — `parse_status(bytes: &[u8]) -> Result<Snapshot, StatusError>` and `StatusState::view(&self, now_ms: u64) -> StatusView` in `status.rs`. `StatusView` is serializable and carries service state, observation age or freshness, current versus last-known state, routes and optional quota. The CLI/controller consume this typed boundary. Select one embedded preview using `RPROXY_MENU_BAR_PREVIEW=running|stale|offline` and an injected clock fixed at the fixture epoch.

- [ ] Create the independent Cargo manifest and library entry point. Generate the crate lockfile and ignore local build outputs.
- [ ] Add parser and projection tests for the design's version 1 example. Assert extra fields are ignored, malformed optional entries are skipped, order is preserved and absent routes and quota become empty and omitted respectively. Assert version 2 or invalid required data yields unavailable. Assert an unknown service or quota enum displays Unknown.
- [ ] Add boundary tests at 10,000 ms and 10,001 ms, for a future timestamp and for a failed read following a valid snapshot. Assert the latter shows unavailable health and last-known data, with quota never presented as current.
- [ ] Implement the adapter and fixtures. Model offline as a read failure. Exercise populated routes and quota in running and stale previews using timestamps relative to the fixture clock. Fixture selection bypasses CLI lookup. An invalid preview request exits with a usage error before executable lookup.
- [ ] Run `cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked status`. Expect parser, projection and fixture tests to pass.

### Task 2 — CLI adapter and action state

**Files** — `src/cli.rs`, `src/controller.rs`, `src/lib.rs`, `tests/cli.rs`.

**Interfaces** — `Cli::resolve(path: Option<&OsStr>) -> Option<Cli>`, `Cli::read_status(&self) -> Result<Snapshot, ReadError>` and `Action::{Start, Stop, Restart}` in `cli.rs`. The process runner uses the same resolved executable and inherited environment for all calls. The controller exposes current panel state, visibility changes and `request_action(Action)` to the native host. Panel state adds server-computed allowed actions, pending state and sanitized feedback to `StatusView`.

- [ ] Write fake-executable tests for absolute PATH precedence, ignored relative entries and missing executables. Assert status receives exactly `status --json` and each action receives its one verb. Exercise an old CLI that exits unsuccessfully for JSON status, read timeout, oversized output and nonzero action exit. Assert errors contain only app-owned text or exit status. Test with temporary search paths and child-process environment settings. Inject fallback paths into resolver tests so they never inspect or select the installed CLI.
- [ ] Implement absolute executable resolution using PATH followed by `/opt/homebrew/bin` and `/usr/local/bin`. Run commands off the UI thread, without a shell. Cap reads at 256 KiB and 3 seconds, including collecting output and waiting for exit. Discard status stderr and clean up timed-out read children. Display unsupported status as unavailable without retrying bare status.
- [ ] Implement a serialized action slot. At invoke time check a fresh compatible reading and a free slot in Rust. Permit Start only when stopped and Stop or Restart only when running. Reject all fixture mutations. Spawn lifecycle children with null stdin, stdout and stderr. Report pending immediately and wait in the worker until the child exits. Keep the slot occupied throughout. Allow for the lock wait and restart budget of 52 seconds each plus socket I/O. Report exit status using app-owned feedback.
- [ ] Refresh on open, every five seconds while visible and on action completion. Coalesce refresh requests while a read is in flight. Update the visible panel when a live observation expires, even while a refresh is pending. Advance the read generation at action dispatch and again when the child exits. Discard in-flight results from earlier generations. Keep controls disabled until a read launched after the child exits succeeds.
- [ ] Exercise the controller with a controlled clock and child completion. Assert that a second request or a stale, future, unknown or last-known service reading is rejected, and unknown quota alone has no effect. Delay a poll started during Restart until after the child exits. Assert that the controller ignores it, still issues a new read and enables controls only when that post-exit read succeeds. Use a short-lived harness plus a fake restart that writes completion after the harness exits to verify process lifetime independently of the real CLI.
- [ ] Run `cargo test --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked`. Expect contract, CLI, action and child-lifetime checks to pass without invoking the installed rproxy.

### Task 3 — Native accessory and WebView

**Files** — `Cargo.toml`, `Cargo.lock`, `build.rs`, `Info.plist`, `tauri.conf.json`, `capabilities/rproxy-status.json`, `src/main.rs`, `src/tray.rs`, `src/panel.rs`, `icons/glyph.png`, `icons/rproxy.png`, `icons/rproxy.icns`, the React and shadcn/ui source, manifest and lockfile under `ui/`.

**Interfaces** — The native host gives the panel Rust controller updates through `subscribe_status(channel)`. `dismiss_status()`, `request_action(action)` and `quit_menu_bar()` are the other panel commands. All handlers check for the `rproxy-status` WebView, and the same four commands are declared in the manifest and capability.

- [ ] Set up the standalone Tauri app target and app bundle with LSUIElement, accessory activation and no configured startup windows. Adapt Mesh's retained main-thread `NSStatusItem` and local WebView construction. Derive a monochrome template PNG from the rproxy glyph and use the rproxy icon for the bundle. Keep native features scoped to macOS.
- [ ] Anchor a single reusable panel below the status button with AppKit screen coordinates. Clamp to the button's display visible frame. Toggle on click, dismiss on Escape, focus loss and window close. Defer focus-loss handling so a click on the item can consume it. Refit on display changes while visible. Add a geometry unit test for negative screen coordinates, both horizontal edges and a short visible frame.
- [ ] Limit navigation to the bundled page, deny new windows and use a restrictive local CSP. Pass only display state through IPC. Wire the controller to native visibility and action events. Quit exits the accessory without issuing a lifecycle action or terminating a dispatched child.
- [ ] Render service state and observation age before the scrollable route list. Use text values for alias, provider, model and reason, with the reason below each decision. Keep quota freshness separate and omit it when absent. Use labels alongside color and preserve legibility in light and dark appearances. Render producer values through React text nodes. Keep Start, Stop and Restart apart from Quit rproxy Menu Bar.
- [ ] Run the locked crate tests and `cargo build --manifest-path crates/rproxy-menu-bar/Cargo.toml --locked`. Expect a successful macOS binary and green geometry, adapter and action checks.

### Task 4 — Bundle and end-to-end verification

**Files** — `README.md` in the crate.

- [ ] Document standalone build and preview commands, the supported bundle artifact, the CLI lookup order, how Finder's PATH, absolute XDG_CONFIG_HOME, HOME and PROXY_ADDR can select a different instance, and the provisional producer fields, ordering, units and exit code check. Note that 0.2.0 cannot supply JSON status.
- [ ] Use Tauri CLI 2.12.6. If it is unavailable on PATH, install that version in a temporary tool directory with the commands below. Record the version and commands in the crate README. [Tauri CLI 2.12.6](https://tauri.app/release/tauri-cli/v2.12.6/)

  ```sh
  rproxy_tool_dir="$(mktemp -d)"
  cargo install tauri-cli --version '=2.12.6' --locked --root "$rproxy_tool_dir"
  PATH="$rproxy_tool_dir/bin:$PATH" cargo tauri --version
  ```

- [ ] From the crate directory, run `cargo tauri build --bundles app -- --locked` with that CLI. If using the temporary tool, prefix the command with `PATH="$rproxy_tool_dir/bin:$PATH"`. Prefer the cached build when possible and record any missing offline prerequisite. Inspect the produced bundle with `plutil -lint` and `plutil -extract LSUIElement raw`. Check the configured executable and icon are present and launch the actual bundle executable. [Tauri macOS bundle instructions](https://v2.tauri.app/distribute/macos-application-bundle/)
- [ ] Launch running, stale and offline previews from this bundle with their named fixture env values. Inspect anchoring and screen edges, second-click toggle, Escape, click-away dismissal, absence of a Dock item, routes, quota freshness and labels in light and dark. Exercise a secondary screen when available. Confirm that quitting a preview exits only the accessory.
- [ ] Launch the bundle executable again with a verified executable fake `rproxy` first on PATH and an absolute temporary XDG_CONFIG_HOME. Verify exact action arguments, busy and failure feedback, post-action refresh and status polling behavior with the fake log. Quit during an accepted fake restart and verify the child completes and no extra action starts. Verify an old-CLI fake yields unavailable status and cannot receive lifecycle requests.
- [ ] Run `vibe-spec validate --strict` and `git diff --check` from the linked checkout. Review tracked and untracked paths against the planned crate, plan and design scope. Record the bundle path and the checks run, including any interactive check blocked by this Mac's environment.

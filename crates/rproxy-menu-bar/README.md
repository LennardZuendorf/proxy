# rproxy Menu Bar

A macOS accessory for rproxy. Click the rproxy glyph in the menu bar to see service health, the latest routing decisions and available quota freshness. Use Start, Stop and Restart to control the service. Quit rproxy Menu Bar closes the accessory. A lifecycle command already started can finish after the app exits.

The accessory uses a native AppKit status item and a Tauri WebView that bundles React and shadcn/ui. It builds independently from the rproxy CLI.

## Build locally

Use macOS, the repository’s Rust toolchain, Node.js and Tauri CLI 2.12.6. Run from this directory.

```sh
npm --prefix ui ci
cargo tauri build --bundles app -- --locked
```

Install the pinned bundler into a temporary directory if needed.

```sh
rproxy_tool_dir="$(mktemp -d)"
cargo install tauri-cli --version '=2.12.6' --locked --root "$rproxy_tool_dir"
PATH="$rproxy_tool_dir/bin:$PATH" cargo tauri build --bundles app -- --locked
```

The app is under `target/release/bundle/macos/rproxy Menu Bar.app`. Run the following to build the WebView assets and run the crate tests.

```sh
npm --prefix ui run build
cargo test --locked
```

## Preview with fixtures

Run the executable inside the bundle with one of `running`, `stale` or `offline`. Click the rproxy glyph to open the panel.

```sh
RPROXY_MENU_BAR_PREVIEW=running \
  "target/release/bundle/macos/rproxy Menu Bar.app/Contents/MacOS/rproxy-menu-bar"
```

Previews use a fixed clock for status age. The preview controller disables service actions and bypasses CLI lookup.

## CLI integration

The accessory resolves `rproxy` from absolute directories on its PATH, then searches `/opt/homebrew/bin` and `/usr/local/bin`. It uses the same executable and inherited environment for status and lifecycle calls. Finder and Terminal can provide different PATH, XDG_CONFIG_HOME, HOME and PROXY_ADDR values. Launch the bundle executable from the shell that selects the intended rproxy instance when you use a custom profile.

The live adapter expects a versioned `rproxy status --json` response. Version 1 is provisional until the routing CLI provides that command. rproxy 0.2.0 reports text status and the accessory shows status unavailable with service actions disabled.

```json
{
  "schema_version": 1,
  "observed_at_ms": 1800000000000,
  "service": { "state": "running" },
  "recent_routes": [
    { "alias": "genius", "provider": "meridian", "model": "example", "reason": "primary" }
  ],
  "quota": { "freshness": "fresh", "observed_at_ms": 1799999990000 }
}
```

The adapter expects Unix milliseconds and displays recent routes newest first in the order supplied. Routes and quota are optional. A successful response carries the observation. Command errors or unsupported versions make it unavailable. A failed refresh can show the last known routing decisions with their age. The accessory needs a fresh service reading to enable lifecycle controls.

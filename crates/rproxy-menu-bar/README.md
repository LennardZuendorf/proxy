# rproxy for macOS

A macOS accessory for rproxy that shows service health, routing decisions and remaining allowance in the menu bar. Read this if you use the app or work on this crate.

## Use

Click the rproxy glyph to see service health, provider quota and the expected targets for a new coding session. Quota shows Claude and ChatGPT under their provider names even though both use Meridian. A verified seat is counted once, and separate accounts retain separate readings. Expand a provider to see quota windows and reset times. Switch routing profiles to see each tier's preset, expected model and effort. Expand a tier to see its configured targets, forecast reason and reserve source. Edit policies with `rproxy policy setup`.

Use Start, Stop and Restart to control the service. Choose **Quit rproxy** to exit the accessory while leaving the service running. Escape dismisses the panel and keeps the menu bar icon. A lifecycle command already started can finish after the app exits.

### CLI integration

The accessory resolves `rproxy` from absolute directories on its PATH, then `/opt/homebrew/bin` and `/usr/local/bin`. Status and lifecycle calls use the same executable and pass those directories to the CLI so it can also find dependencies such as Meridian. Finder and Terminal can provide different PATH, XDG_CONFIG_HOME, HOME and PROXY_ADDR values. Launch the bundle executable from the shell that selects the intended rproxy instance when you use a custom profile.

Opening the panel runs `rproxy status --json`. It polls every five seconds while visible. A read never starts the service. One three-second budget covers process launch, reading at most 256 KiB, exit and decoding. Older CLIs without JSON status, invalid responses and timeouts show Unavailable and disable controls.

## Develop

The accessory uses a native AppKit status item and a Tauri WebView that bundles React and shadcn/ui components built on Base UI. Build the app from a full checkout. The adapter shares the CLI’s display labels and quota format without linking the server.

### Build locally

Use macOS 15 or later, the repository’s Rust toolchain and Node.js. The UI lockfile pins the Tauri CLI. Run from this directory.

```sh
npm --prefix ui ci
npm --prefix ui run build
cargo build --release --locked --features custom-protocol
ui/node_modules/.bin/tauri bundle --bundles app --features custom-protocol --ci
```

The app is under `target/release/bundle/macos/rproxy.app`. Run the crate tests after building the WebView assets.

```sh
cargo test --locked
```

### Preview with fixtures

Run the executable inside the bundle with one of `running`, `starting`, `recovering`, `failed`, `stale` or `offline`. Click the rproxy glyph to open the panel.

```sh
RPROXY_MENU_BAR_PREVIEW=running \
  "target/release/bundle/macos/rproxy.app/Contents/MacOS/rproxy-menu-bar"
```

Previews use a fixed clock for status age. The preview controller disables service actions and bypasses CLI lookup.

### Headless controller check

After building the CLI and the UI assets, run from this directory on a disposable Unix runner with Python 3. Supply the absolute path of the candidate executable named `rproxy`. The test uses a temporary profile, a synthetic Meridian on loopback and the normal service socket directory. It exercises Start, Restart and Stop without launching the accessory.

```sh
RPROXY_TEST_BIN="/absolute/path/to/rproxy" cargo test --locked controller_candidate_cycle -- --ignored
```

## Notes

### Version 1

A minimal stopped response looks like this.

```json
{"schema_version":1,"observed_at_ms":1800000000000,"service":{"state":"stopped"}}
```

All times use Unix milliseconds. [The running fixture](fixtures/running.json) includes a previous failure, a successful routing decision and two quota targets. Recovery and terminal failure previews simulate supervisor observations. The app only reports failures provided by the CLI.

- Quota is grouped by configured provider. Separate connections can have separate allowance windows. Older CLIs supply route targets, which the panel groups by provider.
- Routing profiles show the targets for each configured tier and the expected target for a new session. Existing sessions can keep their bindings. A missing forecast means that the panel cannot predict a target from the current status.
- Recent routing is expandable. Each entry records upstream acceptance along with the provider, model and selection reason. Missing history means the CLI could not report it.
- The adapter displays only known providers, reasons, window labels, built-in tiers, recognized profile groups and public model IDs. With a configured routing profile, private profile and route names appear as numbered labels. Older configurations infer groups from names such as `mixed-smart`. Unfamiliar model IDs appear as “Private model”. JSON pointers and CLI diagnostics stay outside the panel.
- Weekly limits distinguish the account (`weekly`) from the model family (`weekly_family`). Meridian `auto` uses the Opus family without a status-time catalog request.
- Allowance has its own sample time and expiry. A service poll cannot make old quota fresh. “Waiting for safe usage” applies to one target. Other targets can remain usable. Legacy v1 summaries and routes without timestamps are accepted.
- Service observations up to ten seconds old allow Start when stopped and Stop or Restart when running. After automatic recovery stops, a fresh failed state allows Start only when the CLI reports `service.can_start` as boolean `true`. Older failed responses keep controls disabled. Check `rproxy status` in Terminal for recovery steps.
- Stale, future, unknown, starting, recovering, unavailable and preview states disable actions. A failed read can retain labeled history.
- A command exit confirms only the command result. The app reads status again even when hidden and uses that observation for controls.

Back to the [rproxy README](../../README.md).

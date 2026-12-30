# Build from source

[Proxy](../README.md) · [Agents](agents.md) · [Providers](providers.md) · [Routing](routing.md) · [Upgrade](upgrade.md)

Use the [install commands](../README.md#install) for a packaged build. This page
covers running Proxy from a checkout.

## Build

Install [Rustup](https://rustup.rs/). Stop any running server with `rproxy stop`.
If your settings are in the 0.3.0 format, [back them up](upgrade.md#before-you-switch)
first. Build from the checkout and use the same shell for setup and agent launch.

```sh
cargo build --locked --target-dir target
export PATH="$PWD/target/debug:$PATH"
command -v rproxy
rproxy --help
```

For a lasting install use `cargo install --path . --locked` and put
`~/.cargo/bin` first on `PATH`. `command -v rproxy` shows which build runs.
Plugins record the executable path, so
[refresh registrations](upgrade.md#refresh-your-agents) if you move it.

See [verification](verification.md) for the checks in this checkout and the
[release process](spec/areas/release.md) for packaging.

## Example settings

This example uses Claude through Meridian and the built-in ChatGPT login.
Genius stays available to Claude Code. Smart uses Responses because of its
fallback. Both accounts need to be [connected](providers.md). Substitute
your own model IDs and check overage settings before use.

```json
{
  "version": 1,
  "mode": "default",
  "connections": {
    "claude": {"provider": "meridian"},
    "gpt": {"provider": "chatgpt"}
  },
  "routes": {
    "genius": {"targets": [{"connection": "claude", "model": "opus"}]},
    "smart": {
      "targets": [
        {"connection": "claude", "model": "sonnet"},
        {"connection": "gpt", "model": "gpt-6.2-sol"}
      ]
    },
    "responsive": {"targets": []},
    "efficient": {"targets": []}
  }
}
```

With no settings file, these commands create the same configuration.

```sh
rproxy connection add claude meridian
rproxy connection add gpt chatgpt
rproxy route set genius --target claude/opus
rproxy route set smart --target claude/sonnet --target gpt/gpt-6.2-sol
```

## Settings formats

Version 1 settings retain their existing policy and route behavior. Version 2
adds routing profiles, reserves by provider and connection, and per-route
selection rules for Intelligent mode. See the [version 2 JSON Schema](settings-v2.schema.json)
and [settings migration](upgrade.md#upgrade-to-settings-version-2). The settings
format and the status JSON contract have independent versions.

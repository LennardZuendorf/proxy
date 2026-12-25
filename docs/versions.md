# Release and development builds

[Proxy](../README.md) · [Agents](agents.md) · [Providers](providers.md) · [Routing](routing.md) · [Upgrade](upgrade.md)

Use the [Homebrew quick start](../README.md#quick-start) for the published
release. This page covers the differences you’ll see when building from source.

## Identify your build

All three builds can report `0.3.0`. Run `command -v rproxy` and `rproxy --help`.

- **Release** is [Homebrew v0.3.0](https://github.com/LennardZuendorf/homebrew-tap/blob/main/Formula/rproxy.rb).
- **Main** adds `aliases --catalog`, Pi and Codex CLI. It still uses release settings.
- **Preview** is the [Solid base build](#build-from-source) at `19d7406`.
  Only this build lists `settings migrate` and `connection`.

The preview is a separate revision. Building the default branch gives you
the main CLI. Commands marked **Preview** in the guides require the separate
build. [Back up your settings](upgrade.md#before-you-switch) before switching.

## Coding agents

| Agent | Release | Main | Preview |
| --- | --- | --- | --- |
| [Oh My Pi](agents.md#oh-my-pi) | Alias plugin or Connect | Plugin also lists named routes | Plugin or Connect for routes |
| [OpenCode v2](agents.md#opencode) | Alias plugin or Connect | Plugin also lists named routes | Plugin or Connect for routes |
| [Pi](agents.md#pi) | No installer | Plugin, text input | Plugin, text input |
| [Claude Code](agents.md#claude-code) | Connect for Meridian Claude aliases | Same as release | Connect for Messages routes |
| [Codex CLI](agents.md#codex-cli) | No installer | Profile for a built-in ChatGPT alias | Profile for one ChatGPT target |

See [protocols and sessions](agents.md#protocols-and-sessions) for the
identity each agent sends and when a route can keep its model.

## Model providers

| Account | Release and main | Preview |
| --- | --- | --- |
| [Claude via Meridian](providers.md#claude-via-meridian) | Claude login | Adds profile and allowance routing |
| [ChatGPT via Meridian](providers.md#chatgpt-via-meridian) | Use the built-in login instead | GPT model on a Meridian profile |
| [Built-in ChatGPT](providers.md#built-in-chatgpt-login) | Keychain or access token | Same, allowance unknown |
| [Ollama Cloud](providers.md#ollama-cloud-and-opencode-go) | Named routes with paid consent | Adds an included-only option |
| [OpenCode Go](providers.md#ollama-cloud-and-opencode-go) | Paid consent and session ID | Adds an included-only option |
| [OpenRouter](providers.md#openrouter) | Unavailable | Paid key with optional monthly budget |

Check [spending controls](providers.md#spending-controls) before adding a
paid target. Subscription usage can be unknown, especially after a restart.

## Tiers and fallback

Homebrew and main use `ultra`, `genius`, `responsive` and `efficient`.
Each alias has a primary and at most one fallback. The preview uses
`genius`, `smart`, `responsive` and `efficient` with ordered target lists
and [routing modes](routing.md#routing-modes). **Migration can change
which model answers to `genius`.** [Review the mapping](upgrade.md#solid-base-preview)
before running the migration.

### Preview example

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

## Build from source

Install [Rustup](https://rustup.rs/). For **main**, build from this checkout.
To try the **[Solid base preview](https://github.com/LennardZuendorf/proxy/tree/19d7406686a06e1519dc83a16045d117213a415a)**,
first [back up your settings](upgrade.md#before-you-switch) and open a
separate checkout at that revision.

```sh
# Preview only
git clone --no-checkout https://github.com/LennardZuendorf/proxy.git proxy-preview
cd proxy-preview
git checkout --detach 19d7406686a06e1519dc83a16045d117213a415a
```

Stop any running release before switching. In the chosen checkout, build
and use the same shell for setup and agent launch.

```sh
cargo build --locked --target-dir target
export PATH="$PWD/target/debug:$PATH"
command -v rproxy
rproxy --help
```

For a lasting install use `cargo install --path . --locked` and put
`~/.cargo/bin` first on `PATH`. Plugins record the executable path.
[Refresh registrations](upgrade.md#refresh-your-agents) if you move it.

All three builds use explicit `rproxy start`. Automatic startup, recovery
after crashes and live menu bar status are [planned](spec/plan.md).
[Agent checks](agents.md#verification-coverage) distinguish simulated
providers from live results. See [verification](verification.md) for
the checks in this checkout and the [release process](spec/areas/release.md)
for packaging.

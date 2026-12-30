# Proxy

<img src="assets/brand/icon.svg" alt="" width="96" align="right">

**Use the model subscriptions you already pay for across your coding agents.**

[![release](https://img.shields.io/github/v/release/LennardZuendorf/proxy?sort=semver&label=release&labelColor=2A2A30&color=FF7AC6)](https://github.com/LennardZuendorf/proxy/releases/latest)
[![ci](https://img.shields.io/github/actions/workflow/status/LennardZuendorf/proxy/ci.yml?branch=main&label=ci&labelColor=2A2A30)](https://github.com/LennardZuendorf/proxy/actions/workflows/ci.yml)
[![license: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-5C5C66?labelColor=2A2A30)](LICENSE)

[Install](#install) · [Quick start](#quick-start) · [Agents](#coding-agents) · [Providers](#model-providers) · [Routing](#tiers-and-routes)

Proxy gives every coding agent the same few model names and decides which provider
answers. Point `genius` at Claude Sonnet and select it in Oh My Pi and OpenCode. Switch
it to Opus in Proxy and both agents use Opus on the next request. The local `rproxy`
server forwards each request and streams the reply back.

```mermaid
%%{init: {"theme":"base","flowchart":{"curve":"basis","subGraphTitleMargin":{"top":6,"bottom":14},"nodeSpacing":40,"rankSpacing":40,"padding":14},"themeVariables":{"fontSize":"14px","primaryColor":"#52525B","primaryTextColor":"#FAFAFA","primaryBorderColor":"#71717A","lineColor":"#71717A","textColor":"#FAFAFA","edgeLabelBackground":"transparent","clusterBkg":"transparent","clusterBorder":"#71717A","titleColor":"#71717A"},"themeCSS":".node rect{rx:14px;ry:14px}.cluster rect{rx:18px;ry:18px}.edgeLabel,.edgeLabel p,.edgeLabel span{color:#8B8B93;background:transparent}.edgeLabel rect,.labelBkg{background:transparent;fill:transparent}.edgeLabel foreignObject{transform-box:fill-box;translate:calc(50% + 8px) 0}"}}%%
flowchart TB
    agent("Coding agent<br/>runs tools with your permission")
    rproxy("Local rproxy<br/>picks a target")
    provider("Model provider")
    fallback("Fallback targets")
    agent <-->|"prompt and tier / streamed reply"| rproxy
    rproxy <-->|"request / reply"| provider
    rproxy -.->|"unbound or first turn"| fallback
    classDef key fill:#E4E4E7,color:#18181B,stroke:#A1A1AA,stroke-width:2px
    class rproxy key
```

Your agent keeps control of tools and permissions. **Prompts, conversation history and
tool results reach the provider that answers**, including a fallback.

## Install

Packaged releases support macOS 15 or later on Apple Silicon and Linux with
glibc 2.39 or later on arm64 and x86_64.

Homebrew installs the `rproxy` command and Node.js for Meridian setup.

```sh
brew install LennardZuendorf/tap/rproxy
```

On Apple Silicon Macs, the cask adds the [menu bar app](#menu-bar-app) and installs `rproxy` with it:

```sh
brew install --cask LennardZuendorf/tap/rproxy-ui
```

Cargo builds the command from `main`:

```sh
cargo install --git https://github.com/LennardZuendorf/proxy --locked rproxy
```

Archives, disk images and `SHA256SUMS` are on the
[releases page](https://github.com/LennardZuendorf/proxy/releases/latest).

Packaged installs give you the latest release; this page describes `main`.

If `rproxy aliases` lists an `ultra` tier, read the [upgrade guide](docs/upgrade.md) before
you migrate your settings: migration changes which model answers to `genius`.

## Quick start

This example connects Claude to Oh My Pi (OMP). You need OMP and a Claude account.
For another account, [choose a provider](#model-providers).

**1. Sign in to Claude.** This command sets up Meridian and then opens Claude Code sign-in.

```sh
rproxy login meridian
```

Proxy reuses an existing Meridian installation when it finds one. Otherwise, it
downloads a pinned copy into your Proxy data directory. If you already signed in to Claude,
run `rproxy meridian profile list` to set up Meridian and keep your login.
Cargo and archive installs need Node.js 22.12 or later with npm for this step.

**2. Map a model.** List what your account offers.

```sh
rproxy models
```

Look for `meridian: available` and copy a Claude model ID. Replace `sonnet` below if your
list uses a different one.

```sh
rproxy alias set genius --primary meridian/sonnet
rproxy install omp --dry-run
rproxy install omp </dev/null
omp models list
```

`</dev/null` skips the setup wizard, because `genius` is already mapped. Expect
a `genius` row under `rproxy` in OMP. The plugin starts the server, so there is
nothing to start by hand. If it is missing, see
[troubleshooting](docs/agents.md#troubleshooting).

**3. Send a prompt.** This uses your allowance and **may cost money**. Check your
provider's overage settings first. An empty directory keeps project context out of the test.

```sh
omp -p --model rproxy/genius 'Reply with PROXY_OK'
```

`PROXY_OK` in the reply means the whole path works. Run `rproxy stop` to stop Proxy. It
stays stopped until you run `rproxy start` or restart your machine. A Meridian process
you started yourself keeps running.

## Coding agents

| Agent | Set up | Check that it lists your models |
| --- | --- | --- |
| [Oh My Pi](docs/agents.md#oh-my-pi) | `rproxy install omp` | `omp models list` |
| [OpenCode v2](docs/agents.md#opencode) | `rproxy install opencode` | `opencode --standalone models` |
| [Pi](docs/agents.md#pi) | `rproxy install pi` | `pi --list-models rproxy` |
| [Codex CLI](docs/agents.md#codex-cli) | `rproxy install codex` | `codex --profile rproxy` |
| [Claude Code](docs/agents.md#claude-code) | `rproxy settings`, then Connect | `/model` in Claude Code |

- Add `--dry-run` to any `install` command to see what it would change.
- The OMP, OpenCode and Pi plugins read your model names when the agent loads. Restart the
  agent after you map a new name.
- Claude Code needs a route without ChatGPT targets. Connect changes the default models
  for every session that uses that Claude configuration, so back up its settings first.
- Codex needs a route whose only target is a ChatGPT model.

## Model providers

Use Meridian for ChatGPT and Claude subscriptions. For other providers, rproxy uses
[Rust adapters built on Rig](docs/providers.md#other-providers), including OpenRouter
for models from multiple vendors.

| Account or service | Set up with |
| --- | --- |
| [ChatGPT via Meridian](docs/providers.md#chatgpt-via-meridian) | `rproxy login meridian --chatgpt` |
| [Claude via Meridian](docs/providers.md#claude-via-meridian) | `rproxy login meridian` |
| [Ollama Cloud](docs/providers.md#ollama-cloud-and-opencode-go) | `OLLAMA_API_KEY` |
| [OpenCode Go](docs/providers.md#ollama-cloud-and-opencode-go) | `OPENCODE_API_KEY` |
| [OpenRouter](docs/providers.md#openrouter) | `OPENROUTER_API_KEY` |

Existing ChatGPT connections can still use the [built-in login](docs/providers.md#built-in-chatgpt-login).

Set keys in the shell that starts Proxy, never in its settings. After you change a key, run
`rproxy restart` from that shell. OpenCode Go is a subscription, separate from the OpenCode
agent, and it needs an agent that sends a session ID with every request.

## Tiers and routes

Proxy starts with four empty names: `genius`, `smart`, `responsive` and `efficient`. Map the
ones you want, or add your own. Agents list only mapped names, and Proxy never reads a prompt
to pick a tier for you.

Give `genius` a fallback for when its first model is busy or unavailable:

```sh
rproxy alias set genius --fallback meridian/haiku
rproxy aliases
```

A fallback can step in only before the reply starts. A stream that breaks later is reported
to your agent as an error.

For more than two models, or several accounts, edit the full route. This one starts new
sessions on Claude while it has allowance left, then on ChatGPT:

```sh
rproxy connection add gpt chatgpt
rproxy route set smart --mode intelligent --target meridian/opus --target gpt/gpt-6.2-sol
rproxy route explain smart
```

`route explain` shows which target the next session would get and why, without sending a prompt.

| Mode | How a new session gets its model |
| --- | --- |
| `default` | The first usable target, in your order |
| `intelligent` | Targets with healthy allowance first |
| `spread` | Takes turns between targets, by weight |
| `saving` | The first healthy target on the saving list, or on the main list without one; refuses if none is healthy |
| `pinned` | One target, no fallback |

Modes other than `default` need an agent that sends a session identity. The
[routing guide](docs/routing.md) covers sessions, reserves and target edits.

## Menu bar app

The **rproxy** menu bar app shows service health, recent routing decisions and remaining quota, and
can start, stop and restart the server. If `rproxy` was installed before the app, upgrade it
first:

```sh
brew upgrade LennardZuendorf/tap/rproxy
```

The app has no Developer ID signature or Apple notarization. If macOS blocks the first launch,
use **System Settings → Privacy & Security → Open Anyway**.

## Good to know

- **Requests can cost money.** Ollama Cloud, OpenCode Go and OpenRouter need your consent on
  both the connection and the route before Proxy sends a request that can be billed.
- **Claude and ChatGPT overage is up to your account.** Proxy can send requests there while
  your remaining usage is unknown. Check overage settings with the provider.
- **Proxy cannot enforce a budget.** Its limits are local and can overshoot. Set the hard cap
  with your provider. See [spending controls](docs/providers.md#spending-controls).
- **The server is local only.** It refuses any address that is not loopback.
- **Changing protocol needs a new conversation.** Adding a ChatGPT model to a name switches it
  to the Responses API. Reload the agent and start a new conversation.

## Documentation

- [Agents](docs/agents.md): setup, protocols and troubleshooting
- [Providers](docs/providers.md): accounts, spending controls and allowance checks
- [Routing](docs/routing.md): modes, sessions and error codes
- [Upgrade](docs/upgrade.md): new releases, settings migration and rollback

## Contributing

[Build from source](docs/versions.md#build-from-source), then run `task check` before you open a
pull request. It runs the same checks as CI for the files you changed; see
[verification](docs/verification.md). Conventions are in [AGENTS.md](AGENTS.md) and the design
is in [docs/spec](docs/spec/README.md).

## License

[Apache-2.0](LICENSE). If you distribute builds, include the dependency notices that
[the notices script](scripts/third-party-notices.py) generates for each target.

<div align="center">

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img src="assets/brand/icon.svg" width="72" height="72" alt="">
</picture>

# Proxy

**Use the model subscriptions you already pay for across your coding agents.**

[![Latest GitHub release](https://img.shields.io/github/v/release/LennardZuendorf/proxy)](https://github.com/LennardZuendorf/proxy/releases/latest)

[Quick start](#quick-start) · [Agents](#coding-agents) · [Providers](#model-providers) · [Routing](#tiers-and-fallback) · [Upgrade](docs/upgrade.md#homebrew)

</div>

Map `rproxy/genius` to Claude once and select it in Oh My Pi and OpenCode.
Switch from Sonnet to Opus in Proxy and both agents use Opus on the next
request. The local `rproxy` server forwards the request and streams the reply back.

<p align="center">
  <img src="docs/routing.svg" width="520" alt="The agent runs tools locally and sends a prompt and tier to rproxy. Proxy tries the primary model and can try a fallback before the reply starts. The provider streams its answer back through Proxy.">
</p>

Your agent controls tool permissions and execution. **Prompts, conversation
history and tool results can reach the selected provider**, including a
fallback.

## Quick start

Proxy runs on macOS 15+ and Linux with glibc 2.39+ (arm64 or x86_64).

This example uses **Oh My Pi (OMP) and Claude** with a fresh Proxy
configuration. For existing settings, see the [upgrade guide](docs/upgrade.md).
You’ll need Homebrew, OMP, Claude Code, Node.js 22+ and
a Claude account.
[Meridian](https://github.com/rynfar/meridian#quick-start) connects Proxy
to your Claude login. Using a different account? [Choose a provider](#model-providers).

**1. Install Proxy and start Meridian.** Skip the login if Claude is already
signed in. Leave Meridian running in this terminal.

```sh
brew install LennardZuendorf/tap/rproxy
rproxy --version
npm install -g @rynfar/meridian
claude auth login
meridian
```

**2. Pick a model.** In another terminal, check the catalog.

```sh
rproxy models
```

Look for `meridian: available` and copy a Claude model ID. Replace
`sonnet` below if your list uses a different ID.

```sh
rproxy alias set genius --primary meridian/sonnet
rproxy install omp --dry-run
rproxy install omp </dev/null
rproxy start
rproxy status
omp models list
```

The input redirect skips the setup wizard because you already mapped Genius.
Expect `rproxy is running` and a `genius` row under `rproxy` in OMP.
[Missing a model?](docs/agents.md#troubleshooting)

**3. Send a prompt.** This uses your allowance and **may cost money**.
Check your provider’s [overage settings](docs/providers.md#spending-controls)
first. Run it in an empty directory to keep project context out of the test.

```sh
omp -p --model rproxy/genius 'Reply with PROXY_OK'
```

Look for `PROXY_OK` in the reply. You can now select `rproxy/genius` in OMP
for regular work. Run `rproxy stop` to stop Proxy. A Meridian process you
started separately stays running.

## macOS menu bar

```sh
brew install --cask LennardZuendorf/tap/rproxy-ui
```

Open **rproxy Menu Bar** from Applications to check service health, recent
routing decisions and quota. The app can start, stop and restart the local
service. Homebrew installs `rproxy` as a dependency on fresh installs.
If you already have `rproxy` 0.4.0 or earlier, run
`brew upgrade LennardZuendorf/tap/rproxy` before opening the app.

You can also download the Apple Silicon or Intel DMG from the [latest
release](https://github.com/LennardZuendorf/proxy/releases/latest) and install
`rproxy` 0.5.0 or later separately. The app uses ad-hoc signing. If macOS blocks
the first launch, use **System Settings → Privacy & Security → Open Anyway**.

## Coding agents

| Agent | Setup | Check for `rproxy/genius` |
| --- | --- | --- |
| [Oh My Pi](docs/agents.md#oh-my-pi) | `rproxy install omp` | `omp models list` |
| [OpenCode v2](docs/agents.md#opencode) | `rproxy install opencode` | `opencode --standalone models` |
| [Claude Code](docs/agents.md#claude-code) | `rproxy settings` → Connect → Claude Code | `/model` in Claude Code |

An alias is a name like `genius` that points to a model. The OMP and
OpenCode plugins load your aliases on startup. For a fixed model list
or a named route, use [static Connect](docs/agents.md#static-connect)
instead. Claude Code uses Connect and requires Claude through Meridian for
both the primary and any fallback.

## Model providers

| Provider | Sign in | Use it with |
| --- | --- | --- |
| [Claude via Meridian](docs/providers.md#claude-via-meridian) | `claude auth login`, then `meridian` | OMP, OpenCode or Claude Code |
| [ChatGPT](docs/providers.md#built-in-chatgpt-login) | `rproxy login chatgpt` on macOS, `CHATGPT_ACCESS_TOKEN` on Linux | OMP or OpenCode |
| [Ollama Cloud](docs/providers.md#ollama-cloud-and-opencode-go) | `OLLAMA_API_KEY` | OMP or OpenCode via Connect |
| [OpenCode Go](docs/providers.md#ollama-cloud-and-opencode-go) | `OPENCODE_API_KEY` | A client that sends a coding session ID |

OpenCode is a coding agent. OpenCode Go is a separate subscription.
For Ollama Cloud and Go, [configure a named route](docs/providers.md#ollama-cloud-and-opencode-go).
Go requires a session ID on every request. Connect alone cannot guarantee
that the agent sends one.

**Ollama Cloud and OpenCode Go can incur charges.** Both require explicit
paid consent on the connection and the route. [Check usage manually](docs/providers.md#ollama-cloud-and-opencode-go).
Proxy cannot enforce your subscription allowance. Set spending limits
with your provider.

## Tiers and fallback

Builds with version 1 settings start with four tiers. Map `genius`, `smart`,
`responsive` and `efficient` to the models you prefer. Only mapped names
appear in your agent. For the older `ultra` and `genius` tiers, see
[the upgrade mapping](docs/upgrade.md#solid-base-preview).

If you mapped `genius` to Sonnet above and `rproxy models` lists `haiku`,
give Genius a fallback and check the mapping.

```sh
rproxy alias set genius --fallback meridian/haiku
rproxy aliases
```

In the default mode, each request starts with the primary. If it is busy or
temporarily unavailable, Proxy can try the fallback before the reply starts.
Remove it with `rproxy alias set genius --no-fallback`.

Adding ChatGPT to either position switches the alias to the Responses API.
Reload OMP or OpenCode and start a new conversation. [Learn how fallback works](docs/routing.md#aliases).
The [routing guide](docs/routing.md#solid-base-preview) covers longer
target lists, modes and target edits.

## Help

[Fix a connection or missing model](docs/agents.md#troubleshooting) · [Upgrade Proxy](docs/upgrade.md#homebrew) · [Build from source](docs/versions.md)

## License

[MIT](LICENSE). Distributions also need the dependency notices generated by
[the notices script](scripts/third-party-notices.py) for each build target.

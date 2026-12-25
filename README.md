<div align="center">

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img src="assets/brand/icon.svg" width="72" height="72" alt="">
</picture>

# Proxy

**Use the model subscriptions you already pay for across your coding agents.**

[Start](#quick-start) · [Agents](#coding-agents) · [Providers](#model-providers) · [Routing](docs/routing.md) · [Upgrade](docs/upgrade.md)

</div>

Map `rproxy/genius` to Claude once and select it in both Oh My Pi and
OpenCode. When you change the model or add a fallback, the name stays the
same. The local `rproxy` server handles routing and streams the reply back.

<p align="center">
  <img src="docs/routing.svg" width="520" alt="The agent runs tools locally. It sends a prompt and tier to rproxy, which can use cached allowance to choose an eligible model. The provider streams its answer back through rproxy.">
</p>

Your agent controls tool permissions and execution. **Prompts, conversation
history and tool results can reach the selected provider**, including a
fallback. Allowance checks depend on the provider, route and version.

## Quick start

**Homebrew [v0.3.0](https://github.com/LennardZuendorf/proxy/releases/tag/v0.3.0) · Oh My Pi (OMP) · Claude through [Meridian](https://github.com/rynfar/meridian#quick-start)**

Start with a fresh configuration, OMP, Claude Code, Node.js 22+ and a Claude
account. The release supports macOS 15+ and Linux with glibc 2.39+ on arm64
and x86_64. Already have a different setup? [Choose your agent](#coding-agents)
or [connect ChatGPT](docs/providers.md#built-in-chatgpt-login).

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
Check your provider’s [overage settings](docs/providers.md#spending-controls) first. Run it in an empty directory
to keep project context out of the test.

```sh
omp -p --model rproxy/genius 'Reply with PROXY_OK'
```

Look for `PROXY_OK` in the reply. You can now select `rproxy/genius` in OMP
for regular work. Run `rproxy stop` to stop Proxy. A Meridian process you
started separately stays running.

## Coding agents

All three builds can report `0.3.0`. Run `command -v rproxy` and `rproxy --help`.

- **Release** is [Homebrew v0.3.0](https://github.com/LennardZuendorf/homebrew-tap/blob/main/Formula/rproxy.rb).
- **Main** adds `aliases --catalog`, Pi and Codex CLI. It still uses release settings.
- **Preview** is the [Solid base build](#build-from-source) at `19d7406`.
  Only this build lists `settings migrate` and `connection`.

| Agent | Release | Main | Preview |
| --- | --- | --- | --- |
| [Oh My Pi](docs/agents.md#oh-my-pi) | Alias plugin or Connect | Plugin also lists named routes | Plugin or Connect for routes |
| [OpenCode v2](docs/agents.md#opencode) | Alias plugin or Connect | Plugin also lists named routes | Plugin or Connect for routes |
| [Pi](docs/agents.md#pi) | No installer | Plugin, text input | Plugin, text input |
| [Claude Code](docs/agents.md#claude-code) | Connect for Meridian Claude aliases | Same as release | Connect for Messages routes |
| [Codex CLI](docs/agents.md#codex-cli) | No installer | Profile for a built-in ChatGPT alias | Profile for one ChatGPT target |

OMP, OpenCode and Pi can use Anthropic Messages or OpenAI Responses.
Claude Code needs Messages. ChatGPT requires Responses, even when it is
only a fallback. [See how the agent picks a protocol and keeps a session](docs/agents.md).

## Model providers

| Account | Release and main | Preview |
| --- | --- | --- |
| [Claude via Meridian](docs/providers.md#claude-via-meridian) | Claude login | Adds profile and allowance routing |
| [ChatGPT via Meridian](docs/providers.md#chatgpt-via-meridian) | Use the built-in login instead | GPT model on a Meridian profile |
| [Built-in ChatGPT](docs/providers.md#built-in-chatgpt-login) | Keychain or access token | Same, allowance unknown |
| [Ollama Cloud](docs/providers.md#ollama-cloud-and-opencode-go) | Named routes with paid consent | Adds an included-only option |
| [OpenCode Go](docs/providers.md#ollama-cloud-and-opencode-go) | Paid consent and session ID | Adds an included-only option |
| [OpenRouter](docs/providers.md#openrouter) | Unavailable | Paid key with optional monthly budget |

OpenCode is an agent. OpenCode Go is a model provider. You can use either
without the other. Check [spending controls](docs/providers.md#spending-controls)
before adding a paid target. Unknown usage can still allow a subscription
request, especially after a restart.

## Tiers and fallback

A tier is a name you map to a model. Only mapped names appear in agents.
On **Homebrew v0.3.0 and main** the tiers are `ultra`, `genius`, `responsive` and `efficient`.
Give Genius a second Claude model if your catalog lists `haiku`.

```sh
rproxy alias set genius --fallback meridian/haiku
rproxy aliases
```

If the primary is busy before a reply starts, Proxy can try the fallback
once. The next request starts with the primary again. Remove the fallback
with `rproxy alias set genius --no-fallback`.

**Preview** uses `genius`, `smart`, `responsive` and `efficient`. Each can
point to an ordered list of models. [Choose a routing mode](docs/routing.md#routing-modes)
to respect reserves, spread new sessions across targets or pin one model.
**Upgrading can change what `genius` means.** [Preview the migration](docs/upgrade.md)
before changing your settings or refreshing plugins.

<details>
<summary>Preview example · Keep Genius on Claude and give Smart a ChatGPT fallback</summary>

This example uses Claude through Meridian and the built-in ChatGPT login.
Genius stays available to Claude Code. Smart uses Responses because of its
fallback. Both accounts need to be [connected](docs/providers.md). Substitute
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

</details>

## Build from source

Install [Rustup](https://rustup.rs/). For **main**, build from this checkout.
To try the **[Solid base preview](https://github.com/LennardZuendorf/proxy/tree/19d7406686a06e1519dc83a16045d117213a415a)**,
first [back up your settings](docs/upgrade.md#before-you-switch) and open a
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
[Refresh registrations](docs/upgrade.md#refresh-your-agents) if you move it.

All three builds use explicit `rproxy start`. Automatic startup, recovery
after crashes and live menu bar status are [planned](docs/spec/plan.md).
[Agent checks](docs/agents.md#verification-coverage) distinguish simulated
providers from live results. See [verification](docs/verification.md) for
the checks in this checkout and the [release process](docs/spec/areas/release.md)
for packaging.

## License

[MIT](LICENSE). Distributions also need the dependency notices generated by
[the notices script](scripts/third-party-notices.py) for each build target.

# Connect a coding agent

[Proxy](../README.md) · [Providers](providers.md) · [Routing](routing.md) · [Upgrade](upgrade.md)

First [map a model](providers.md) and run `rproxy start`. Examples use
`genius` on Claude through Meridian unless noted. Substitute your mapped
name. **Release** is Homebrew v0.3.0. **Main** refers to the earlier build at
`cd90d19`. **Preview** is this checkout with version 1 settings.
[Check your build](../README.md#coding-agents).

| Agent | Setup | Session routing in the preview |
| --- | --- | --- |
| [Oh My Pi](#oh-my-pi) | Plugin or [Connect](#static-connect) | Plugin identifies primary sessions |
| [OpenCode v2](#opencode) | Plugin or [Connect](#static-connect) | Plugin identifies primary sessions |
| [Pi](#pi) | Main or preview plugin | Matching coding session ID |
| [Claude Code](#claude-code) | [Connect](#static-connect) | When Claude sends its session header |
| [Codex CLI](#codex-cli) | Main or preview profile | No routing identity, one target |

**Choose one registration per agent.** Plugins read the model list when
the agent loads. Connect writes a fixed list into the agent’s configuration.
The Codex profile selects one route. Preview changes before applying them.
The redirect `</dev/null` skips interactive provider setup on plugin installs.
Omit it to configure a provider during installation.

Listing models checks registration. **Sending any prompt uses allowance
and may cost money**, including the examples below. Use an empty directory
for the first prompt and check [spending controls](providers.md#spending-controls).

## Oh My Pi

```sh
rproxy install omp --dry-run
rproxy install omp </dev/null
omp models list
```

Look for `genius` under `rproxy`. Restart an open OMP session. To check a
full round trip, run this **potentially billable** prompt and look for `PROXY_OK`.

```sh
omp -p --model rproxy/genius 'Reply with PROXY_OK'
```

## OpenCode

Use OpenCode **v2**. No OpenCode Go subscription is required.

```sh
rproxy install opencode --dry-run
rproxy install opencode </dev/null
opencode --standalone models
```

Look for `rproxy/genius`. Verify in a new session with this **potentially
billable** prompt. Expect `PROXY_OK`.

```sh
opencode run --standalone --model rproxy/genius 'Reply with PROXY_OK'
```

If a model appears twice, check global, project, system and inline OpenCode
settings. OpenCode merges them. Resolve the specific overlapping
`providers.rproxy` or plugin entry named by the installer and preview again.

## Pi

**Main and preview.** Upstream Pi has its own plugin. Use `pi` even if OMP is
also installed. The plugin advertises text input.

```sh
rproxy install pi --dry-run
rproxy install pi </dev/null
pi --list-models rproxy
```

Check for `genius`, then try `pi --model rproxy/genius -p 'Reply with PROXY_OK'`
(**may cost money**). Expect `PROXY_OK`. A matching session ID lets Proxy remember the
choice for that route in the preview. On main, Pi sends a coding ID
without requesting a session binding.

## Claude Code

Run `rproxy settings`, choose **c** for Connect and **3** for Claude Code.
Review the file path, base URL, model picker and default model changes.
This affects **all sessions using that Claude configuration**, including
the Opus, Sonnet, Haiku and Fable defaults. Connect preserves an existing
auth token. Back up your settings before accepting.

Restart Claude Code and check that `/model` offers `rproxy/genius`. Use the
bare ID on the command line. `claude --model genius --print 'Reply with PROXY_OK'`
**may cost money**. Claude Code 2.1.355 can warn that it assumes a context
window for an unfamiliar alias. Check the real model limit before relying
on that estimate. The warning alone does not mean the request failed.

The release and main list aliases that use Meridian for every target.
Choose Claude models. The preview lists Messages routes. A ChatGPT target
anywhere on a preview route, even in its saving list, makes the route
Responses-only for discovery. Use a separate Claude route. Claude Code to ChatGPT translation is planned.

## Codex CLI

**Main.** Map a [built-in ChatGPT alias](providers.md#built-in-chatgpt-login)
with no fallback. A named route with the same ID hides that alias.

**Preview.** Create a [ChatGPT route](providers.md#chatgpt-via-meridian)
with exactly one target and no saving list. A built-in ChatGPT connection
also works. Codex replays encrypted reasoning that another provider cannot read.

```sh
rproxy install codex --dry-run
rproxy install codex
```

Check the alias or route and loopback URL in the dry run. The installer keeps the
previous qualifying route, then prefers `genius`, then the first eligible
route. It writes `rproxy.config.toml` in `$CODEX_HOME` (default `~/.codex`).
The profile uses Responses over HTTP and disables WebSockets, web search
and remote compaction.

Launch `codex --profile rproxy`. Check the selected model and ask for
`PROXY_OK` (**may cost money**). Run the installer again after changing
the route or gateway address. Start a new session when changing models.

## Static Connect

Run `rproxy settings` and choose **c**, then select **1** for OMP, **2**
for OpenCode or **3** for Claude Code. Review the proposed changes, press
**y** to apply and **q** to quit. Restart the agent and use its model list
above to verify.

| Agent | Usual file |
| --- | --- |
| OMP | `~/.omp/agent/models.yml` |
| OpenCode | `~/.config/opencode/opencode.jsonc` or `opencode.json` |
| Claude Code | `~/.claude/settings.json` |

Use the path in the preview if you have custom configuration directories.
Repeat Connect after a change to the model list, protocol or listener.
The [OMP example](../examples/omp/models.yml) shows how the two protocols
look in a static file. Map `genius` as in the [quick start](../README.md#quick-start)
and `chatgpt` as in [built-in login](providers.md#built-in-chatgpt-login).

## Protocols and sessions

- **Release.** OMP and OpenCode plugins list mapped aliases. A named route
  hides an alias with the same ID. Use Connect for named routes in these
  agents. Meridian-only aliases use Messages. Adding built-in ChatGPT
  switches the alias to Responses. Reload the agent after changing protocol.
- **Main and preview.** `rproxy aliases --catalog` shows the IDs and protocols
  used by plugins. On main, OMP and OpenCode bind primary sessions on
  named routes. Keep the model and protocol fixed for a bound session.
  Start a new session if a resumed request has lost its binding.
- **Preview.** All main and saving targets must support Messages
  for a route to advertise it. Model capabilities can still rule out an
  image, tool call or reasoning option.
- **Preview sessions.** The OMP and OpenCode plugins distinguish new
  primary sessions from continuations. Forks get separate identities.
  Static entries do not add those plugin signals. Pi and Claude Code can
  supply implicit identities. Without identity, [target order applies](routing.md#sessions-and-fallback)
  even in saving mode. OpenCode Go separately requires a coding session ID.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| Connection refused | Run `rproxy status`, then `rproxy start` if stopped. Keep `PROXY_ADDR` consistent across the agent, installer and server. |
| No models | Run `rproxy aliases`. Map an empty tier. Reload the plugin or repeat Connect. |
| Only some routes appear | Check the protocol, name collisions and [plugin version](upgrade.md#refresh-your-agents). |
| Plugin cannot run Proxy | Check `command -v rproxy`. Reinstall the plugin from the desired binary. It records an absolute path. |
| Missing provider or permission error | Check [authentication and model IDs](providers.md). A catalog entry alone does not establish access. |
| 400, 409, 429 or 503 | Check [routing errors](routing.md#troubleshooting) before retrying. |

<details>
<summary>For development · Load a plugin directly from this checkout</summary>

Use these alternatives only when testing local changes. Keep `rproxy` on
`PATH`. Avoid duplicate registrations and preserve unrelated providers.

- OMP uses `omp plugin link "$PWD/plugins/omp" --scope=user`.
- OpenCode v2 takes the absolute path of `plugins/opencode` as an entry
  in the top-level `plugins` array of `opencode.json` or `opencode.jsonc`.
- Pi uses `pi install "$PWD/plugins/pi"`.

Reload the agent and run its model listing command above.

</details>

## Verification coverage

- **Live.** The [recorded OMP 19.4.11 check](spec/tech/provider-routing.md)
  exercised Meridian Messages, a file read and conversation continuity.
  It does not verify the preview’s allowance or spending decisions.
- **Local fixtures.** OMP 19.8.9, OpenCode 2.6.7 and Claude Code 2.1.355
  returned `PROXY_OK` through a simulated Meridian endpoint on both the
  published macOS arm64 v0.3.0 binary and preview `19d7406`. Pi 1.10.0
  passed the same check on the preview. The [upgrade](upgrade.md) and rollback
  restored OMP and OpenCode model discovery in temporary homes.
- **Preview test versions.** Gateway tests target OMP 19.6.1, OpenCode
  2.5.1 and Pi 1.10.0. The Codex CLI 0.178.0-alpha.5 fixture covers a
  streamed reply, a shell tool and encrypted reasoning replay. The macOS
  Claude Code smoke test uses a local Messages endpoint and a Read tool.
  These tests use simulated accounts. Check other host versions separately.

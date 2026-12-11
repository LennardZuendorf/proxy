# rproxy

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img src="assets/brand/icon.svg" width="72" height="72" alt="rproxy">
</picture>

rproxy is a local Rust router for coding clients. Pick `rproxy/genius` in Oh My Pi (OMP) for Claude through Meridian, or `rproxy/chatgpt` for your ChatGPT subscription. OMP executes the tools.

## Install rproxy

From this checkout, install the binary with Cargo. [Rustup](https://rustup.rs/) selects the Rust version pinned in `rust-toolchain.toml`.

```sh
cargo install --path . --locked
rproxy --version
```

Cargo installs to `~/.cargo/bin` by default. Include that directory in your shell's `PATH`. To install directly from Git once this change is on the default branch, use `cargo install --git https://github.com/LennardZuendorf/proxy --locked rproxy`.

## Settings and background service

```sh
rproxy start
rproxy settings
```

On macOS and Linux, `start` launches a separate background process. Use `rproxy status`, `rproxy stop` and `rproxy restart` from any terminal. Running `rproxy` without arguments still serves in the foreground. An externally started Meridian instance remains running when rproxy stops.

**Add** or **Edit** gives an alias one primary provider/model and an optional fallback. Select a model from the catalog or enter its ID. **Test** sends a short live inference request, waits for a completed text reply, and displays the provider and model that served it.

**Connect** previews a change to OMP, OpenCode v2 or Claude Code and asks before applying. Re-run Connect after changing an alias or its protocol, then restart the client. OMP and OpenCode can use both providers. Claude Code uses Anthropic Messages and only receives aliases whose primary and optional fallback both use Meridian. Its preview includes the user-wide gateway URL and default model changes.

The menu and CLI share `~/.config/rproxy/settings.json` (or `$XDG_CONFIG_HOME/rproxy/settings.json`). Edits apply to the next request. Opening settings creates the file with the existing default aliases. `GENIUS_MODEL` and `CHATGPT_MODEL` seed these defaults until the file is saved. The configuration contains model names; credentials stay in their existing stores.

For example, set up and test a coding alias with a ChatGPT fallback:

```sh
rproxy settings set coding meridian/auto chatgpt/gpt-6.2-sol
rproxy settings list
rproxy settings test coding
```

`meridian/auto` picks the first advertised Opus. A fallback is attempted once for a capacity or temporary upstream error before a successful stream starts. Each new request tries the primary again. Mixed-provider aliases use the Responses API and require self-contained conversation history. Provider-specific checkpoints and encrypted reasoning can prevent a fallback. An interrupted stream is returned to the calling client.

## Start rproxy and connect OMP

1. Install Meridian on your PATH and sign in to Claude if needed. Meridian requires Node.js 22 or newer. [Meridian installation](https://github.com/rynfar/meridian#quick-start)

   ```sh
   npm install -g @rynfar/meridian
   claude login
   ```

2. Start the router from any directory.

   ```sh
   rproxy
   ```

   The router listens at `127.0.0.1:8788` and uses Meridian at `127.0.0.1:3456`. If Meridian is already running, the router attaches to it. Ctrl-C stops the router and any Meridian process it started. Use `rproxy settings` to select a specific model. Set `MERIDIAN_API_KEY` for a protected Meridian instance or `PROXY_ADDR` and `MERIDIAN_ADDR` for different loopback addresses.

3. In a second terminal at the repo root, try the [OMP provider configuration](examples/omp/models.yml) in a temporary profile. For everyday use, merge the `rproxy` entry under `providers` in `~/.omp/agent/models.yml`. If you change the listener port, update `baseUrl` as well.

   ```sh
   smoke_dir=$(mktemp -d)
   mkdir "$smoke_dir/agent" "$smoke_dir/work"
   cp examples/omp/models.yml "$smoke_dir/agent/models.yml"
   uuidgen > "$smoke_dir/work/marker.txt"
   PI_CODING_AGENT_DIR="$smoke_dir/agent" omp --cwd "$smoke_dir/work" --model rproxy/genius --offline --no-title --no-tools --tools read
   ```

4. Ask **Use the read tool on marker.txt and tell me the marker.** Verify that OMP shows a read tool call and that its answer matches the file. In the same conversation ask **What marker did you read earlier? Answer from this conversation.** In Meridian's request logs, verify that the main follow-up shows `lineage=continuation` without `replay=`. Start a fresh OMP session and check that Meridian creates a new lineage. Cache-read tokens alone cannot distinguish SDK continuation from history replay. [Meridian session diagnostics](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#reading-the-log)

### ChatGPT in OMP

The same local provider exposes `chatgpt` over the Responses API. On macOS, sign in once with `rproxy login chatgpt` (from a source checkout, `cargo run --locked -- login chatgpt`). Complete Rig's ChatGPT sign-in in your browser. The proxy uses macOS Keychain for this account.

Start the router normally, merge the [two-model provider example](examples/omp/models.yml) into your OMP profile and launch:

```sh
omp --model rproxy/chatgpt
```

Use **Edit** in `rproxy settings` to pin a model available on your ChatGPT plan.

### Show the rproxy icon in OMP

Copy [icon-512.png](assets/brand/icon-512.png) next to your active OMP `models.yml` as `rproxy.png`. Add the icon mapping at the top level, alongside `providers`:

```yaml
providerIcons:
  rproxy: rproxy.png
```

### Verify the Rust proxy locally

Run the contract test with Rust and Python 3. It starts an isolated proxy and a temporary HTTP server on loopback. It checks partial streams, tool results, session identity, error forwarding and the behavior when Meridian disconnects.

```sh
cargo build --locked
python3 tests/meridian_loopback.py target/debug/rproxy
python3 tests/meridian_lifecycle.py target/debug/rproxy
python3 tests/rig_chatgpt.py target/debug/rproxy
python3 tests/settings_routing.py target/debug/rproxy
python3 tests/background_control.py target/debug/rproxy
```

## TypeScript supervisor

A supervisor for running [OpenCode](https://opencode.ai) on top of
[Headroom](https://github.com/headroomlabs-ai/headroom) (context-compression proxy) and
[Meridian](https://github.com/rynfar/meridian) (Claude Max OAuth auth proxy) as one
coherent local setup.

Headroom and Meridian each do one job well but don't know about each other. Wiring them
together by hand means writing Meridian's `profiles.json` correctly, pointing
`opencode.json` at the right ports, starting Headroom, confirming it's actually healthy
before anything depends on it, and getting the startup order right (Meridian has to be
told to route through Headroom, and Headroom has to be up before that routing does
anything useful). `proxy` automates that sequencing.

It does not implement compression or auth itself, and it does not fork or patch either
tool — it consumes Headroom and Meridian as-is. `proxy` is orchestration only: process
lifecycle, config generation, and health diagnostics across both.

### Prerequisites

- `headroom` on `PATH` (provided by the context-compression package; install with
  `pipx install 'headroom-ai[proxy]'`, `uv tool install 'headroom-ai[proxy]'`, or
  `pip install 'headroom-ai[proxy]'` — the `[proxy]` extra is what provides
  `headroom proxy`. Without it `headroom proxy` exits immediately with
  `Proxy dependencies not installed`)
- `npm install -g opencode-with-claude` — the OpenCode plugin that owns Meridian's
  process lifecycle (spawns it, health-checks it, kills it on exit)
- [OpenCode](https://opencode.ai) itself installed
- Node.js >= 20

### Install the TypeScript supervisor

Not published to npm yet. Install from a clone:

```bash
npm install
npm run build
npm link --workspace packages/cli
```

This links the `proxy` command globally.

## Development

```bash
npm ci
npm run typecheck   # tsc over the three packages, then a no-emit pass over src + tests
npm test            # vitest — 20 files, 200+ tests
```

CI (`.github/workflows/ci.yml`) runs those gates on Node 20 and 22 for every PR and for
pushes to `main`. The test files are part of the typecheck program: vitest transpiles
without typechecking, so without that second pass nothing would verify them.

## Quickstart

```bash
cd your-opencode-project
proxy up
proxy doctor
opencode
proxy down
```

**Note:** the full path — a real Headroom instance, a real Meridian instance, OpenCode,
and a live Claude Max session, all running together — has not been exercised end to end
against this code. Each piece has been built and tested against the others' documented
behavior, but not run as a live stack. See Known limitations.

### What `proxy up` does

Run from your OpenCode project directory. In order:

1. Validates Meridian's `profiles.json` (`~/.config/meridian/profiles.json`) — and writes
   nothing yet. If the file exists it must parse as JSON and hold a list; anything else
   (malformed JSON, an object where the list should be) aborts `up` here with the
   actionable error, *before* Headroom is spawned and before either config file is
   touched. A missing file just means "no profiles yet".
2. Checks for a headroom recorded by a previous `up`: if that pid is alive and
   answering `/health` it is reused. If the pid is alive but not answering, `up`
   stops here and tells you to run `proxy down` first — it does not spawn a second
   one. Only with no live record does it spawn `headroom proxy`, then poll
   `/health` for up to 60 s (240 attempts, 250 ms apart), logging one
   `waiting up to 60s for headroom to answer … — a cold start loads its models`
   line after the first miss, and failing with a pointer to the log file if it
   never comes up. A `200` is not enough on its own: the listening socket must
   belong to the headroom this run started (or a process it spawned), because anything
   can answer on a port that is already taken — see
   [issue #16](https://github.com/LennardZuendorf/proxy/issues/16). A port held by
   something else is a failure.
3. Only once Headroom answers writes the two config files: Meridian's `profiles.json`
   with a `via-headroom` `api`-type profile first in the list, pointing at Headroom's
   base URL, then `opencode.json` (via the OpenCode hook) with the provider config
   needed to route through Headroom. Writing them after the health check is what keeps
   `opencode.json` from ever pointing at a dead port; if the start never becomes healthy,
   neither file is written.
4. Once both files are written, activates the `via-headroom` Meridian profile over HTTP.
   If Meridian isn't running yet, this is a no-op — the profile is already listed first,
   so Meridian picks it up automatically once it starts (it's normally started by the
   `opencode-with-claude` plugin, not by `proxy`).

A failed run leaves nothing behind. Both files are snapshotted before they are written
and restored byte for byte if either write fails, so `profiles.json` is never left
rewritten while `opencode.json` points somewhere else; and a headroom that never becomes
healthy is stopped together with its pidfile, so the next `proxy up` starts clean instead
of refusing with "run `proxy down` first".

`proxy doctor` re-checks Headroom's `/health` endpoint plus whatever checks the active
harness hook defines (currently the OpenCode hook), and prints an `ok`/`fail` line per
check. Its health check applies the same rule: when a pidfile records a live headroom,
a `200` from any other process on that port is a `fail`, not an `ok`.

### Ports

The stack listens on `127.0.0.1:8787` (Headroom) and `127.0.0.1:3456` (Meridian) by
default. The Headroom port is one `proxy` can move on its own; the Meridian variable
only tells `proxy` where to look for Meridian:

| Variable | Port it moves | Default |
| --- | --- | --- |
| `PROXY_HEADROOM_PORT` | Headroom proxy — passed to the process `up` starts, and written into the config as the Headroom URL | `8787` |
| `HEADROOM_PORT` | Headroom proxy (honoured, so Headroom's own variable works) | `8787` |
| `PROXY_MERIDIAN_PORT` | The Meridian URL `proxy` points at (activation and `doctor`) — **not** Meridian's own listen port | `3456` |

`PROXY_HEADROOM_PORT` wins over `HEADROOM_PORT` when both are set. `up` and `doctor`
resolve the same variables, so a moved Headroom port is written *and* checked at the new
port — `doctor` will not report a correctly-routed config as broken.

`PROXY_MERIDIAN_PORT` is not a Meridian setting: nothing in this repo writes Meridian's
listen port, and `proxy` never starts Meridian (`managesMeridianProcess: false` — the
`opencode-with-claude` plugin owns that process). It only changes where `proxy` *looks*
for Meridian: the URL its activation call posts to, and the URL `doctor`'s
`meridian-profile` check probes. Set it on its own and nothing moves — if Meridian's own
config still says `3456`, `proxy up` writes `profiles.json` and then activates a profile
over HTTP at a port nothing answers on (logged as "meridian is not running yet"), while
`doctor` reports `meridian-profile` unreachable even though Meridian is running. That is
the silent split-brain the `meridian-profile` section of
[`docs/troubleshooting.md`](docs/troubleshooting.md) describes: `proxy` and the plugin
each have their own idea of where Meridian lives. Move Meridian's listen port in
Meridian's own config first, then set `PROXY_MERIDIAN_PORT` to the same value.

```bash
PROXY_HEADROOM_PORT=9000 proxy up      # 8787 already taken? move it
```

A value that is not an integer between 1 and 65535 is an error, not a fallback to the
default: silently binding 8787 is exactly the collision the override exists to avoid. An
empty value (`PROXY_HEADROOM_PORT=`) counts as unset.

**Migration:** nothing to do. The defaults are unchanged, so an existing install on
8787/3456 behaves exactly as before; `proxy up` rewrites the same URLs it always wrote.
Only set an override if the default port is unavailable on your machine.

## Architecture in brief

The codebase is split into three packages:

- `@proxy/core` — process lifecycle and config management, with zero OpenCode-specific
  code. Knows how to spawn and health-check Headroom, write Meridian's profile, and
  expose a harness-agnostic `ConnectionInfo`.
- `@proxy/hook-opencode` — translates `ConnectionInfo` into OpenCode's own config
  (`opencode.json`) via a `HarnessHook` interface. This is the only package that knows
  OpenCode exists.
- `@proxy/cli` — a thin dispatcher (`up` / `down` / `doctor` / `savings`) over the two
  packages above.

See [`docs/architecture.md`](docs/architecture.md) for the full design; this section is
deliberately brief.

## Known limitations

- **No CLI flag for OpenRouter / other OpenAI-compatible provider routing yet.**
  Headroom's `x-headroom-base-url` header (`compatRoute`) is the documented mechanism
  for routing an arbitrary upstream through one Headroom instance, but `proxy up`
  doesn't wire it up automatically — you have to add the `baseURL` and
  `x-headroom-base-url` header to `opencode.json` by hand for now.
- **Meridian's HTTP response shapes are unverified against a running instance.** The
  `/profiles/list` and `/profiles/active` handling in this codebase was written by
  reading Meridian's source, not by exercising a live Meridian server. It may not match
  actual runtime behavior.
- **Never run end to end.** As noted above, the full stack (Headroom + Meridian +
  OpenCode + a live Claude Max session) has not actually been run together against this
  code.

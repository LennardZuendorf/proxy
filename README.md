# proxy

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

## Prerequisites

- `headroom` on `PATH` (provided by the context-compression package; install with
  `pipx install 'headroom-ai[proxy]'`, `uv tool install 'headroom-ai[proxy]'`, or
  `pip install 'headroom-ai[proxy]'` — the `[proxy]` extra is what provides
  `headroom proxy`. Without it `headroom proxy` exits immediately with
  `Proxy dependencies not installed`)
- `npm install -g opencode-with-claude` — the OpenCode plugin that owns Meridian's
  process lifecycle (spawns it, health-checks it, kills it on exit)
- [OpenCode](https://opencode.ai) itself installed
- Node.js >= 20

## Install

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
npm test            # vitest — 18 files, 125 tests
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

1. Writes Meridian's `profiles.json` (`~/.config/meridian/profiles.json`) with a
   `via-headroom` `api`-type profile first in the list, pointing at Headroom's base URL.
   Writing this before anything else means the profile is already in place if Meridian
   starts later on its own.
2. Applies the OpenCode hook, which writes `opencode.json` with the provider config
   needed to route through Headroom.
3. Checks for an already-running, healthy `headroom` process recorded from a previous
   `up`; if one is healthy, reuses it. Otherwise spawns `headroom proxy` and polls its
   `/health` endpoint (up to 8 attempts, 250ms apart) until it responds, and fails with
   a pointer to the log file if it never comes up. A `200` is not enough on its own: the
   listening socket must belong to the headroom this run started (or a process it
   spawned), because anything can answer on a port that is already taken — see
   [issue #16](https://github.com/LennardZuendorf/proxy/issues/16). A port held by
   something else is a failure, and neither config file is written.
4. Once Headroom is confirmed healthy, activates the `via-headroom` Meridian profile
   over HTTP. If Meridian isn't running yet, this is a no-op — the profile was already
   written first, so Meridian picks it up automatically once it starts (it's normally
   started by the `opencode-with-claude` plugin, not by `proxy`).

`proxy doctor` re-checks Headroom's `/health` endpoint plus whatever checks the active
harness hook defines (currently the OpenCode hook), and prints an `ok`/`fail` line per
check. Its health check applies the same rule: when a pidfile records a live headroom,
a `200` from any other process on that port is a `fail`, not an `ok`.

### Ports

The stack listens on `127.0.0.1:8787` (Headroom) and `127.0.0.1:3456` (Meridian) by
default. Override either when one of them is already taken:

| Variable | Port it moves | Default |
| --- | --- | --- |
| `PROXY_HEADROOM_PORT` | Headroom proxy | `8787` |
| `HEADROOM_PORT` | Headroom proxy (honoured, so Headroom's own variable works) | `8787` |
| `PROXY_MERIDIAN_PORT` | Meridian | `3456` |

`PROXY_HEADROOM_PORT` wins over `HEADROOM_PORT` when both are set. `up` and `doctor`
resolve the same variables, so a moved stack is written *and* checked at the new port —
`doctor` will not report a correctly-routed config as broken.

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

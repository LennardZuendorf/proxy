# OpenCode token-saving stack — design

Status: draft, pending review
Date: 2026-08-29

## 1. Goal

Run [OpenCode](https://opencode.ai) against Claude (via a Claude Max subscription),
OpenAI, OpenRouter, and other OpenAI-compatible providers, with
[Headroom](https://github.com/headroomlabs-ai/headroom)'s context-compression
applied to every provider's traffic, and Claude Max auth handled by
[Meridian](https://github.com/rynfar/meridian) (via the
[`opencode-with-claude`](https://github.com/ianjwhite99/opencode-with-claude) plugin).

**We consume both tools as-is. We do not fork, patch, or reimplement Headroom or
Meridian.** The deliverable is orchestration: process lifecycle, configuration
generation, health diagnostics, and savings accounting across both.

## 2. Non-goals

- **rtk** (`rtk-ai/rtk`) — deferred. Out of scope for this design; may return later
  as a separate, additive integration (it operates client-side on bash output,
  orthogonal to everything below).
- **Client-side compression** (an OpenCode plugin compressing tool output
  in-process via `headroom-core` as a Rust dependency) — considered and rejected.
  Superseded by proxy chaining once it became clear Headroom's proxy can serve
  every provider from one instance. No compression code of our own, anywhere.
- **CCR / reversible compression** (Headroom's compress-cache-retrieve) — phase 2.
  v1 ships one-way compression.
- **Forking `headroom-proxy` (Rust)** to raise the performance ceiling — rejected.
  See §7.4.

## 3. Architecture

Two request chains, chosen per OpenCode provider, both terminating at one
Headroom instance:

```
OpenCode
 ├─ provider "claude" ──────► Meridian :3456 ──[Agent SDK subprocess]──► Headroom :8787 ──► api.anthropic.com
 │                             (opencode-with-claude plugin owns Meridian's
 │                              process lifecycle; profile routes the SDK's
 │                              own ANTHROPIC_BASE_URL at Headroom)
 │
 ├─ provider "openai"     ──► Headroom :8787 ─────────────────────────────► api.openai.com
 ├─ provider "openrouter" ──► Headroom :8787 (x-headroom-base-url) ───────► openrouter.ai
 └─ provider "<compat>"   ──► Headroom :8787 (x-headroom-base-url) ───────► <base-url>
```

**Headroom is always the last hop before the real upstream, never the first.**
This is a specific, verified decision, not a default:

- Meridian strips `cache_control` from every request before invoking the Agent
  SDK (`src/proxy/messages.ts:6`, applied live at `src/proxy/server.ts:243`) and
  re-synthesizes the request through the SDK. Putting Headroom in front of
  Meridian would compress a request Meridian immediately restructures —
  Headroom's cache-preserving "frozen prefix" design would compress bytes that
  never reach Anthropic in that shape.
- Putting Headroom behind Meridian keeps Headroom last, seeing the Claude Code
  CLI subprocess's own outbound request — the shape Headroom is built for.
- It also avoids weakening Headroom's SSRF guard. Headroom's
  `x-headroom-base-url` override rejects loopback/private addresses by default
  (`headroom/proxy/upstream_guard.py:106-131`, added for CVE-2026-77775). Chaining
  Meridian → Headroom never asks Headroom to target a loopback address — Headroom
  only ever calls the public `api.anthropic.com`. The reverse order would require
  `HEADROOM_ALLOWED_BASE_URLS=127.0.0.1:3456`, deliberately punching a hole in a
  CVE fix, for no benefit.

### 3.1 The Claude leg, precisely

Meridian's `api`-type profile accepts `baseUrl` with no `apiKey`
(`src/proxy/profiles.ts:232-237`):

```ts
if (type === "api") {
  const env: Record<string, string> = {}
  if (profile.apiKey) env.ANTHROPIC_API_KEY = profile.apiKey
  if (profile.baseUrl) env.ANTHROPIC_BASE_URL = profile.baseUrl
  return { id: profile.id, type, env }
}
```

`profile.env` is spread last over the host environment when building the SDK's
env (`src/proxy/server.ts` — `profileEnv = { ...sdkModelDefaults, ...cleanEnv,
...profile.env }`), so `ANTHROPIC_BASE_URL` reaches the Agent SDK subprocess
even though Meridian strips that var from the *inherited* host env by design
(to stop the subprocess looping back through Meridian itself). No `apiKey` set
→ the CLI falls through Anthropic's normal auth precedence to the Claude Max
OAuth session. **Claude Max credentials, Headroom destination, no patch.**

```jsonc
// ~/.config/meridian/profiles.json
[{ "id": "via-headroom", "type": "api", "baseUrl": "http://127.0.0.1:8787" }]
```

Caveats, all verified against source, all accepted for v1:
- `api`-type profiles ignore `claudeConfigDir` — you get Headroom-chaining *or*
  Meridian's multi-account switching on a given profile, not both. Fine for a
  single-account setup; a real limitation if multi-account matters later.
- Headroom sees the CLI's own re-synthesized request (post `cache_control`
  strip, `<conversation_history>` flattening, tool_use-to-prose degradation on
  replay, multimodal consolidation) — not OpenCode's original bytes. Compression
  still applies; it operates one level removed from what OpenCode sent.
- `/v1/design/*` (Claude Design MCP) is hardcoded to `https://api.anthropic.com`
  in Meridian (`src/proxy/design.ts:31`) and bypasses this chain entirely,
  regardless of profile.
- Meridian invokes the SDK with `permissionMode: "bypassPermissions"` and
  `allowDangerouslySkipPermissions: true` — correct for passthrough mode (the
  client executes tools), but worth stating plainly to users of this stack.

### 3.2 The OpenAI / OpenRouter / compatible legs, precisely

Headroom's own OpenCode plugin already establishes `x-headroom-base-url` as the
first-party mechanism for routing arbitrary upstreams through one instance
(`plugins/opencode/src/transport.ts:245-248`). Every Headroom handler honors it,
it wins over static config, and inbound `Authorization`/`x-api-key` pass through
verbatim (`headroom/proxy/handlers/anthropic.py:1118-1152` strips only `host`,
`content-length`, `content-encoding`, and `x-headroom-*`). No provider API key
is ever configured on the proxy — callers bring their own.

OpenCode's provider config supports exactly the fields this needs
(`packages/opencode/src/provider/provider.ts:1775-1782`): per-provider
`options.baseURL` and `options.headers`, merged straight into the AI SDK client.

```jsonc
// opencode.json
{
  "provider": {
    "openai":     { "options": { "baseURL": "http://127.0.0.1:8787/v1" } },
    "openrouter": { "options": { "baseURL": "http://127.0.0.1:8787/v1",
                                  "headers": { "x-headroom-base-url": "https://openrouter.ai/api" } } }
  }
}
```

(OpenAI needs no header — it's Headroom's default target.
`ANTHROPIC_TARGET_API_URL`/`OPENAI_TARGET_API_URL` set the defaults;
`x-headroom-base-url` overrides per-request for anything else.)

Run `headroom proxy` directly (not `headroom wrap opencode`, which would fight
`opencode-with-claude` for ownership of the `anthropic` provider block).
`headroom proxy` is always the Python FastAPI/uvicorn server — `cli/proxy.py`
calls `headroom.proxy.server.run_server` unconditionally; there is no flag to
select the Rust implementation. `crates/headroom-proxy` is, per the repo's own
`RUST_DEV.md`, a single-upstream transparent front-end with no `/v1/messages`
route and none of this multi-provider logic — a Phase C/H roadmap item, not
available today.

## 4. Component separation: core vs. hooks

Requested explicitly: the supervisor must be usable with harnesses other than
OpenCode. The boundary:

```
packages/
  core/                    # process lifecycle + config; zero harness-specific code
    headroom/              # spawn `headroom proxy`, health-check, env (beacon off, allowlist)
    meridian/              # profiles.json writer; CAN spawn `meridian serve`, but see §4.1
    doctor/                # port checks, SSRF-allowlist checks, version-pin checks
    ledger/                # unified savings accounting across both engines
    → exposes ConnectionInfo:
        { claude:  { baseUrl: "http://127.0.0.1:3456", via: "meridian" },
          openai:  { baseUrl: "http://127.0.0.1:8787/v1" },
          compat:  (base) => { baseUrl: "http://127.0.0.1:8787/v1",
                                headers: { "x-headroom-base-url": base } } }

  hooks/
    opencode/              # ConnectionInfo → opencode.json + meridian profiles.json
    claude-code/           # (later) ConnectionInfo → ANTHROPIC_BASE_URL env
    codex/                 # (later) ConnectionInfo → OPENAI_BASE_URL env

  cli/                     # `<name> up --harness opencode`, `<name> doctor`, `<name> down`, `<name> savings`
```

A hook is a pure translator from `ConnectionInfo` to one harness's config
format. Core has no knowledge that OpenCode exists.

### 4.1 Meridian process ownership is a hook decision, not a core default

`opencode-with-claude` already owns Meridian's full lifecycle for OpenCode:
it spawns Meridian, health-checks it, and kills it on exit
(`opencode-with-claude/src/proxy.ts`, wrapping `@rynfar/meridian`'s
`startProxyServer()`), falling back to a random port on `EADDRINUSE`.

If core *also* started Meridian on `:3456` for the OpenCode hook, that fallback
would trigger, `opencode-with-claude` would spawn a second Meridian on a random
port, and OpenCode's `anthropic` provider would end up talking to the instance
*without* the Headroom-chaining profile — silent split-brain, hard to debug.

So: **the OpenCode hook tells core not to manage Meridian's process.** Core only
writes `profiles.json`; whichever Meridian instance `opencode-with-claude`
spawns picks the profile up from disk. `doctor` checks for a second Meridian
listener as a specific, named failure mode.

For a harness with no built-in Meridian manager (a future bare-Claude-Code-CLI
hook), nothing else owns that job — that hook tells core to spawn and manage
`meridian serve` itself, and its own job shrinks to setting one env var
(`ANTHROPIC_BASE_URL=http://127.0.0.1:3456`).

This is the concrete value of the split: the same core capability (manage
Meridian) is used by one hook and deliberately declined by another, and that
choice lives in the hook, not as a conditional inside core.

## 5. The Meridian tool-call bug — real, and doctor's job to catch

Observed symptom: intermittent tool-call failures and multi-second stalls,
specific to the Meridian-backed Claude leg. Root-caused against Meridian's own
source and changelog, not speculation:

OpenCode runs its internal one-shot agents (`title`, `summary`, `compaction`)
under the **same session id** as the user's real conversation. Meridian
serializes turns behind a per-session lease; before the fix, both conversations
shared one lease and one lineage. From Meridian's own comment
(`src/proxy/adapters/opencode.ts:20-45`):

> The title turn wins the race, commits its one-message lineage, and the user's
> real turn — after waiting 5-12s behind the lease — is measured against it as
> `unrelated-history`: refused with HTTP 400 `session_turn_conflict`.

And for a plugin-less client (`src/proxy/setup.ts:115-132`):

> Live, both attempts of a plugin-less run returned HTTP 400
> `session_turn_conflict` on the user's first turn after an ~8s wait.

The fix scopes the session key by the `x-opencode-agent-mode` header, sent only
by the `opencode-with-claude` plugin — landed as
[`#825`](https://github.com/rynfar/meridian/issues/825), refined as
[`#848`](https://github.com/rynfar/meridian/issues/848) ("give OpenCode's
internal agents their own session key"), both very recent. This is one instance
of a recurring bug class in Meridian's passthrough tool-call plumbing (also:
`#207`, `#620`, `#622`, `#745`/`#742`, `#494`) — actively maintained and fixed,
not abandoned, but not something to assume away.

**`doctor` must check, by name:**
- the `opencode-with-claude` plugin is present and active in `opencode.json`
- its resolved version (and Meridian's) is at or above the `#848` fix
- (from §4.1) no second Meridian instance is listening
- report elapsed time on the first probe turn as a canary for a lease stall

## 6. Language

**TypeScript**, for the core, hooks, and CLI. Reasoning:

- The supervisor does no hot-path work — no request touches it. It starts
  processes, writes JSON, and polls `/health` at startup. There is no
  performance case for Rust here; that framing was a holdover from the
  (rejected) client-side-compression design, which would have run per-tool-call.
- OpenCode's plugin API is TS/Bun-native. If a future in-TUI feature (a savings
  line, a doctor warning surfaced live) is wanted, that piece is forced to be
  TS regardless — one language avoids a two-language repo for glue code.
- Distributes via `npm install -g`, matching the exact install flow
  `opencode-with-claude` and `@anthropic-ai/claude-code` already use.
- Meridian's own config/health shapes are TS-native; easiest to mirror
  precisely by reading TS while writing TS.

Both Python (Headroom) and Node (Meridian, OpenCode) are required on the host
regardless of this choice — the supervisor's language doesn't add or remove
either runtime dependency; Headroom stays a subprocess either way.

## 7. Risks

1. **Meridian's tool-call/turn-serialization bug class** (§5) — mitigated by
   doctor checks and version pinning, not eliminated. Actively fixed upstream;
   expect more instances.
2. **`api`-profile vs. multi-account** (§3.1) — accepted for v1's single-account
   scope; revisit if multi-account is later required.
3. **Headroom's proxy is Python-only, always** (§3.2) — the performance ceiling
   of this entire stack is Headroom's FastAPI/uvicorn implementation. Not
   fixable without forking, which is out of scope. The honest pitch for this
   project is "one correctly-wired stack," not "high performance" — that
   framing belongs to Headroom's own unfinished Rust rewrite, not to this glue.
4. **Headroom's `[proxy]` extra pulls `onnxruntime` + `transformers`** (not
   torch) — a heavy install or supervisor to shell out to; document it.
5. **Headroom's anonymous beacon is opt-out, on by default**
   (`telemetry/beacon.py`, `BEACON_DEFAULT_ON = True`). Core sets
   `HEADROOM_BEACON=off` (or `HEADROOM_OFFLINE=1`) when it spawns the process,
   and says so in its own output — don't silently inherit an opt-out default on
   a user's behalf without telling them.
6. **`headroom-core` is not used in this design** (client-side compression was
   rejected in §2) — the earlier concerns about its `0.1.0`/unpublished status
   and the `ml`-feature-gating TODO no longer apply. Noted here only so a future
   reader doesn't wonder why they don't appear.
7. **OpenCode's plugin API is mid-migration** (v1 `Hooks` interface while the
   repo moves to an Effect-based v2 core, per `sst/opencode` at the version
   read, v1.18.23) — the OpenCode hook is deliberately thin (config generation,
   no runtime plugin logic) specifically to minimize surface exposed to that
   churn.

## 8. Testing / validation strategy

- **Core**: unit-test process lifecycle (spawn, health-check, graceful
  shutdown, port-in-use handling) and config writers (idempotent merge, marker
  regions, never clobber unrelated user config) against fixtures — no live
  network calls.
- **Doctor**: one integration test per named failure mode in §5 and §4.1,
  run against a real local Headroom + Meridian pair in CI.
- **End-to-end**: a smoke test per provider leg (claude, openai, openrouter)
  that sends one real or recorded request through the full chain and asserts
  compression occurred (`tokens_before > tokens_after` from Headroom's own
  response/metrics) and the response is well-formed.
- Manual: run OpenCode against all three provider legs, exercise a multi-turn
  tool-call conversation on the Claude leg specifically (the bug in §5 needs a
  `title`/`summary` agent to fire, which single-turn smoke tests won't trigger).

## 9. Open items

- **Project name.** The repo is currently `proxy`; under this design it's a
  supervisor for two proxies it doesn't own, not a proxy itself. Needs a real
  name before the first commit — deferred to the user.
- Additional harness hooks (bare Claude Code CLI, Codex CLI) — designed for
  (§4), not built in v1.
- CCR / reversible compression — phase 2 (§2).
- rtk integration — deferred indefinitely, revisit only if client-side output
  compression becomes a stated goal again (§2).

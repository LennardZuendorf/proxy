# Architecture

`proxy` is a supervisor, not a proxy. It does not compress requests or handle
Claude Max auth itself — it starts, configures, and health-checks two tools that
already do those jobs ([Headroom](https://github.com/headroomlabs-ai/headroom) for
context compression, [Meridian](https://github.com/rynfar/meridian) for Claude Max
OAuth passthrough) and wires OpenCode's traffic through them correctly. This
document explains the package split and the two request chains it produces.

## Package split: core, hooks, cli

```
packages/
  core/            process lifecycle + config, zero harness-specific code
  hooks/opencode/  ConnectionInfo -> opencode.json + Meridian profiles.json
  cli/             `proxy up|doctor|down|savings`
```

`@proxy/core` knows how to spawn and health-check Headroom, write Meridian's
`profiles.json`, and run doctor checks. It does not know OpenCode exists. Every
piece of harness-specific knowledge — what config file to write, what shape it
takes, which doctor checks are harness-specific — lives behind one interface,
`HarnessHook` (`packages/core/src/hook.ts`):

```ts
export interface HarnessHook {
  name: string
  managesMeridianProcess: boolean
  apply(info: ConnectionInfo, ctx: HarnessApplyContext): Promise<void>
  onDown?(ctx: HarnessApplyContext): Promise<void>
  checks(ctx: { cwd: string }): DoctorCheck[]
}
```

Core exposes one thing to a hook: `ConnectionInfo`, the resolved set of local
URLs traffic should be pointed at (Meridian's port for the Claude leg,
Headroom's `/v1` for everything else). A hook's entire job is translating that
into its harness's own config format. `@proxy/hook-opencode` is the only hook
that exists today; it writes `opencode.json`'s `openai` provider block and
contributes OpenCode-specific doctor checks (config presence, Meridian profile
activation, Meridian version). `@proxy/cli` just picks a hook and drives it
through `up`, `doctor`, `down`, and `savings`.

The reason for drawing the boundary this sharply, rather than letting the CLI
branch on `--harness`, is that harnesses disagree about who should own
Meridian's process — see [§ Meridian process ownership](#meridian-process-ownership-is-a-hook-decision)
below. That disagreement needs to live somewhere that isn't a conditional
buried in core, or a second harness (a bare Claude Code CLI hook, a Codex hook)
becomes an ever-growing pile of if-branches instead of a new file that
implements `HarnessHook`.

## Two request chains, one Headroom instance

OpenCode's providers split into two chains, both ending at the same Headroom
instance, both chosen by the provider's transport rather than by anything the
user configures per request:

```
provider "claude"           -> Meridian :3456 -> Headroom :8787 -> api.anthropic.com
provider "openai"           ->                   Headroom :8787 -> api.openai.com
provider "openrouter"/compat->                   Headroom :8787 -> <upstream>  (x-headroom-base-url)
```

`:8787` and `:3456` are the *defaults*, not constants: `resolvePorts()`
(`packages/core/src/types.ts`) reads `PROXY_HEADROOM_PORT` / `HEADROOM_PORT` /
`PROXY_MERIDIAN_PORT` and every caller — `up`, `doctor`, the harness hook —
resolves ports from that one function, so what `up` writes into the user's
config is exactly what `doctor` later checks (issue #4). The port is also what
`buildHeadroomEnv` gives the spawned Headroom, so a moved stack binds and is
advertised at the same place.

The OpenAI/OpenRouter/compat legs go straight to Headroom, using the same
mechanism Headroom's own OpenCode plugin already established:
`options.baseURL` pointed at Headroom, plus an `x-headroom-base-url` header
when the real upstream isn't Headroom's configured default. No provider API
key ever touches the proxy configuration — the caller's own `Authorization` /
`x-api-key` header passes through untouched.

The Claude leg is the one with an actual design decision behind it: it goes
through Meridian *first*, and only reaches Headroom as Meridian's own
configured upstream. Headroom is never the first hop on this leg. That
ordering is deliberate, not incidental, for two independent reasons.

### Why Headroom has to be the last hop, not the first

Meridian doesn't proxy Claude requests verbatim — it strips `cache_control`
from the request it receives and re-synthesizes a new one through the Claude
Agent SDK before it goes anywhere. If Headroom sat in front of Meridian, it
would be compressing the bytes OpenCode originally sent — bytes Meridian is
about to throw away and rebuild. Headroom's compression is built around
preserving a stable "frozen prefix" so the upstream's own prompt cache keeps
hitting; that only means anything against the request shape that actually
reaches Anthropic, which is the one the Agent SDK subprocess produces *after*
Meridian's rewrite, not the one OpenCode sent. Putting Headroom after Meridian
means Headroom sees exactly that final shape — the CLI subprocess's own
outbound request — because that's the shape it was built to compress.
Reversing the order wouldn't just compress less well; it would be compressing
a request that gets discarded before it ever leaves the machine.

### Why chaining this order also matters for Headroom's SSRF guard

Headroom's `x-headroom-base-url` override exists so one Headroom instance can
front arbitrary upstreams, but it rejects loopback and private addresses by
default — that guard is a CVE fix, not an oversight. Meridian → Headroom never
needs to fight that guard: Headroom only ever ends up calling the public
`api.anthropic.com`, because Meridian is the one holding the loopback address
(`127.0.0.1:3456`), and Meridian is upstream of Headroom in this chain, not a
target Headroom is asked to reach. Flipping the order — Headroom first, then
somehow forwarding into Meridian — would require explicitly allow-listing
Meridian's loopback address in Headroom's SSRF guard just to get the chain
working, deliberately reopening a hole that guard was added to close, for no
compression benefit (see the point above: that ordering also compresses the
wrong bytes). Two independent reasons point at the same conclusion, which is
part of why the design treats it as settled rather than configurable.

Concretely, on the Claude leg, Meridian's `api`-type profile is configured
with a `baseUrl` and no `apiKey`:

```jsonc
// ~/.config/meridian/profiles.json
[{ "id": "via-headroom", "type": "api", "baseUrl": "http://127.0.0.1:8787" }]
```

With no `apiKey` set, the Agent SDK subprocess falls through Anthropic's
normal auth precedence to the existing Claude Max OAuth session — so this
chain gets Headroom compression on Claude Max traffic without a patch to
either tool and without ever handling a Claude API key.

## Meridian process ownership is a hook decision

Core *can* spawn and manage a `meridian serve` process — that capability
lives in `@proxy/core`. Whether a given harness should let it do so is a
different question, and the answer differs by harness, which is exactly why
the answer isn't hardcoded into core.

For OpenCode specifically, the answer is no. The `opencode-with-claude`
plugin already spawns Meridian, health-checks it, and kills it on exit as
part of its own lifecycle — it owns `:3456`. If core *also* tried to start
Meridian on that port, the second `startProxyServer()` call would hit
`EADDRINUSE`, Meridian's own fallback would silently move it to a random
port, and OpenCode's `anthropic` provider would end up talking to *that*
instance — one core never wrote a `via-headroom` profile into. The Claude leg
would then bypass Headroom entirely, silently, with nothing in the logs that
says so outright. That's the split-brain failure mode this design exists to
avoid: two Meridian processes, one of them configured correctly and unused,
the other used and unconfigured.

So `hook-opencode` sets `managesMeridianProcess: false` and does exactly one
thing to Meridian: it writes `profiles.json`. Whichever Meridian instance
`opencode-with-claude` ends up spawning reads that file from disk and picks
the profile up regardless of which process wrote it. Doctor's
`meridian-profile` check exists specifically to catch the case where this
goes wrong — see `docs/troubleshooting.md`.

This is also the concrete argument for the hook boundary existing at all,
rather than as a flag: the same core capability (spawn and manage Meridian)
is *used* by one hook and *declined* by another, and the decision itself
belongs to the hook that has the harness-specific knowledge to make it. A
future hook for a bare Claude Code CLI — one with no built-in Meridian
manager of its own — would set `managesMeridianProcess: true` and let core do
the job nothing else is doing.

## Rejected alternatives, briefly

- **Client-side compression** (an OpenCode plugin compressing tool output
  in-process): rejected once it was clear Headroom's own proxy can already
  serve every provider from one instance — no reason to duplicate that logic.
- **Forking Headroom's Rust proxy** to raise the performance ceiling:
  rejected. `headroom proxy` is always the Python FastAPI/uvicorn
  implementation — the Rust crate is a single-upstream transparent front-end
  with no `/v1/messages` route and none of the multi-provider logic this
  stack depends on. The honest framing for this project is "one correctly
  wired stack," not "high performance."

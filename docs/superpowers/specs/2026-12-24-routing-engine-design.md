---
updated: 2026-12-24
---

# Routing engine

## Context

- Serves: milestone 1 "Solid base" (issue #37), requirements R1, R2, R5, R7 and R8 in [Product](../../spec/product.md).
- Constrained-by: [one routing engine](../../spec/decisions/one-routing-engine.md), [tier names](../../spec/decisions/tier-names.md), [session switching](../../spec/decisions/session-switching.md), [Meridian gateway](../../spec/decisions/meridian-subscription-gateway.md), and all six principles in [Tech](../../spec/tech.md).
- Tension: [the user widened the scope](../../spec/questions/tension-routing-engine-scope.md) beyond what the spec records.

## Intent

A developer with several subscriptions picks a tier and stops watching limits. Today the tiers run on a two-target path without usage logic, and the usage logic lives in named routes that need hand-written JSON and test flags. After this work there is one kind of route, with any number of targets, and it can follow an order, follow remaining usage, or spread load.

**Goals:** one engine; n targets; `intelligent` and `spread` as options, set globally or per route; live usage or budget checks for Claude, ChatGPT, Ollama Cloud, OpenCode Go and OpenRouter; the same JSON whether written by hand or by the CLI; a safe migration from 0.3.0.

**Non-goals:** choosing a tier by reading the prompt; Messages-to-Responses translation (#54); moving a running session on exhaustion (#51); project overrides (#57); the self-starting server (#40); `status --json` (#42); retiring the built-in ChatGPT login (rest of #46).

**Failure even if it works:** money spent without consent, a saved setup that silently changes models, or unknown usage shown as available.

## Approaches

1. **Rig for provider calls, own routing and usage checks. Chosen by the user on 2026-12-24.** Rig is already a dependency and has wires for all five providers. It has no balancing or subscription usage tracking, so that stays here.
2. **A gateway such as LiteLLM.** Balancing and budgets are built in, but it adds a Python service and may not preserve encrypted reasoning or subscription limits.
3. **Hand-written HTTP per provider.** Full control, but not the SDK the user asked for.

## Settings file, version 1

```json
{
  "version": 1,
  "mode": "default",
  "connections": {
    "claude": {"provider": "meridian", "profile": "work"},
    "gpt": {"provider": "meridian", "profile": "chatgpt-seat"},
    "router": {"provider": "openrouter", "allow_paid": true, "monthly_budget_usd": 20}
  },
  "routes": {
    "genius": {
      "mode": "spread",
      "allow_paid": true,
      "targets": [
        {"connection": "claude", "model": "opus", "weight": 3},
        {"connection": "router", "model": "vendor/model", "weight": 1, "reserve": 20}
      ]
    },
    "smart": {"targets": []}
  }
}
```

- `targets` replaces `preferred`. `saving`, `policy`, `allow_paid` and `effort` keep their meaning.
- `weight` is an integer from 1 to 100, default 1, and is used only by `spread`. `reserve` is a percentage that overrides the route's reserve for that target.
- `mode` on a route overrides the global `mode`. A mode decides between targets, so it cannot be set on one target.
- An empty `targets` list means unmapped and is valid only for the four tier names. Unmapped tiers stay hidden in clients.
- `monthly_budget_usd` is a positive number, valid only for `openrouter`.
- Validation errors name the JSON path, for example `routes.genius.targets[1].connection: unknown connection "router"`.

## Modes

| Mode | Choice for a new session |
|---|---|
| `default` | First target that is not known to be exhausted, in the user's order |
| `intelligent` | First healthy target in order, then tight, then unknown |
| `spread` | Weighted turns between healthy and unknown targets. Tight targets are used only when no other is left |
| `saving` | First healthy target from the saving list, unchanged |
| `pinned` | The only target, unchanged |

Exhausted and excluded targets are never chosen. A target whose included allowance is gone, but which may spend money on both levels, is not exhausted. It has its own class, `paid`: `default` keeps it in the user's order, and `intelligent` and `spread` use it only when nothing else is left. A used-up budget or a provider's hard block still means exhausted.

A target that cannot carry the request is skipped before the choice, with a reason. Today the hosted providers refuse images, reasoning items and custom tools only after they were chosen.

`spread` uses smooth weighted round robin, counted in memory per route and reset on restart. `route explain` shows the next pick without advancing it.

**Setting a mode.** Migrated tiers carry an explicit `default`, so changing the global mode alone does not affect them. `rproxy mode intelligent` therefore lists the routes with their own mode and offers to switch them. `route set NAME --mode inherit` removes a route's mode.

**Sessions.** `default` routes stay unbound, as the user decided, until #51. The other modes bind identified sessions as they do today, and a bound session that runs out returns the limit error. A request without a session identity follows the target order in every mode, because switching provider between turns would lose the prompt cache.

**Changing a mode mid-session.** The daemon remembers the last target of an identified session on a `default` route without holding the session to it. If the route later gets another mode, the running session binds to that target. Without this, released OMP and OpenCode plugins would get a 409.

**Claude Code and Pi.** Claude Code sends `x-claude-code-session-id`, and Pi sends its session without a state. Both are bound on first use, keyed by session and route name, so a subagent on another tier gets its own binding. A missing binding is created and never returns 409. Once a binding is saved, parallel requests in that session do not wait for each other. This moves two items forward from #51, because otherwise usage routing would do nothing in either client.

## Falling back

One rule set replaces the two existing ones. It applies to unbound requests and to the first request of a bound session, before any output.

- Try again on 429, 500, 502, 503, 504, 529 and connection failure. Never on a credential or configuration error that rproxy detected itself, or on any other 4xx.
- Walk the remaining eligible targets in the mode's order, each at most once. `pinned` never falls back.
- Move only if the history allows it. Responses history is portable when it is self-contained: no stored-item references, no encrypted reasoning, and every tool result has its call. Messages history moves freely between targets on the same provider, as aliases do today, and to another provider only without tool or thinking blocks.
- History is checked only when a move is considered. A request that stays on its target is never rejected for its history, so encrypted reasoning works on routes that include ChatGPT.
- On an unbound request, skipping an exhausted first target counts as a move. If the history is not portable, the request goes to the first target and its limit error is returned.
- The bound target is saved before success is returned.

## Usage and budget checks

Background tasks read usage, and inference reads the cache. Readings older than 120 seconds are stale and count as unknown.

| Provider | Read | Windows |
|---|---|---|
| Claude, ChatGPT | Meridian `GET /v1/usage/quota/all`, every 60 s, one read for all profiles | `five_hour`, `seven_day`, and `seven_day_<family>` limiting only models of that family. `utilization` is a used fraction from 0 to 1 and times are epoch milliseconds |
| Ollama Cloud | `GET /api/balance`, every 60 s | session, weekly, or the included balance |
| OpenCode Go | `GET /inference/go/v1/usage`, every 30 s | rolling, weekly, monthly |
| OpenRouter | `GET /api/v1/key`, every 30 s | key limit, and the user's monthly budget against `usage_monthly` |

- Live reads no longer need test flags. Fixtures keep their loopback guard.
- **Meridian profiles:** a connection with a `profile` sends `x-meridian-profile` in every mode. Without one, the only profile of that provider is used for usage. With several, `default` sends no header and treats usage as unknown, so existing setups keep working, and the other modes exclude the target with the reason `profile_required`. An entry with `stale`, `error` or no windows is unknown. A window with no reset time has not started and counts as reported. An unknown window type is ignored.
- **ChatGPT** usage needs a Meridian seat, served since 1.83.0. An older Meridian gives an upgrade message. The built-in login keeps working with unknown usage.
- **Budgets** have no time allowance, so a new window kind `budget` uses a default allowance of 1 percentage point. A key without a limit and without a monthly budget has unknown usage, with the reason `no_budget`.

## Paid usage

- OpenRouter always spends money. It needs `allow_paid` on the connection and on the route, as hosted providers do today.
- With `monthly_budget_usd` set, a target is excluded when the budget is used up, and also when the reading is missing or stale. The check is a soft cap: requests already running can overshoot it. Setting a limit on the OpenRouter key is the hard cap, and the CLI says so.
- Ollama Cloud and OpenCode Go run without `allow_paid` only if the user confirmed `included_only_confirmed` and a fresh reading shows included allowance left.
- A ChatGPT seat that Meridian reports as `servingOnCredits` counts as exhausted unless paid usage is allowed on both levels.

## Provider calls through Rig

Rig encodes and sends inference for Meridian Messages, ChatGPT, Ollama Cloud, OpenCode Go and OpenRouter. Usage and catalog reads use the HTTP client Rig already brings, because Rig has no API for them. Nothing the client sent may be changed or dropped, apart from `model` and a configured `effort`. That includes tool IDs, cache markers and encrypted reasoning. The ChatGPT login keeps its existing differences: Rig adds `strict: false` to tools and default instructions, and rproxy turns string input into a list. If Rig cannot keep a provider's body intact, that provider keeps direct pass-through and the code says why.

`effort` sets only `reasoning.effort` on Responses and `output_config.effort` on Messages. Today it replaces the whole `reasoning` object and is sent on Messages too.

Each target knows the APIs it speaks: Meridian Claude models both, Meridian GPT models and the built-in ChatGPT login Responses only, Ollama, Go and OpenRouter both. `aliases --catalog` stays offline and uses this rule. OpenRouter also lists endpoints per model: the daemon excludes a target its catalog rules out, and `route target add` warns.

A route offers Messages if every target speaks it. In 0.3.0 mixed providers always meant Responses, so Claude Code could not use a Claude and OpenRouter mix. The old rule stays in force until the file is migrated, and the preview lists routes whose API changes.

## Migration

- A file without `version` is the 0.3.0 format. It loads into the same engine in memory with its old names, so a background server keeps serving it and logs that a migration is pending. Loading never writes.
- `rproxy settings migrate [--dry-run] [--yes]` shows the before and after per route, then asks. Commands that write settings stop on an old file and name this command.
- Aliases become routes with explicit `default` mode. `ultra` becomes `genius` and `genius` becomes `smart` in one step. If `ultra` was unmapped, `genius` keeps its target and `smart` gets a copy. A named route wins over an alias with the same name, and the preview shows the alias it drops. Generated connections are `meridian` and `chatgpt`, or `meridian-2` and so on if taken.
- An existing `smart`, or named routes that conflict with the rename, stop the migration with instructions.
- The backup is `settings.v0.<timestamp>.json` beside the file. The write is atomic and refuses if the file changed since it was read.
- **Running servers.** 0.3.0 rereads settings on every request and rejects unknown fields, so a running server would fail after the write. The migration stops a running server before the write and starts it again after, or starts it on the old file if the write fails. The preview warns that active streams end and that the new server runs in the background with this shell's environment. If a provider key the settings need is missing from this shell, the migration refuses before changing anything. Where background control is unsupported, it refuses while the port answers.
- **Client setups.** `install codex` and Connect for Claude Code read routes instead of aliases. The migration lists what a client pinned to `genius` or `ultra` will now get, and asks the user to run the installers again.
- **Older binaries.** 0.3.0 reports `unknown field "version"`. Only later releases can say "written by a newer rproxy, upgrade to read it".
- `ultra` resolves to `genius` as a hidden alias for one minor release, unless a route named `ultra` exists.
- A session bound under a renamed route must be restarted. The preview says so.

## Commands

```text
rproxy settings migrate [--dry-run] [--yes]
rproxy settings validate [FILE]
rproxy mode [default|intelligent|spread]
rproxy connection list | add NAME PROVIDER [flags] | set NAME [flags] | remove NAME
rproxy route list | show NAME | set NAME [flags] | remove NAME
rproxy route target add ROUTE CONNECTION/MODEL [--weight N] [--reserve P] [--effort E] [--at N]
rproxy route target remove ROUTE N | move ROUTE N POSITION
rproxy quota
```

- Writes accept `--dry-run`, and reads accept `--json`. Every write goes through the same validation as a hand-written file and takes effect for the next new session without a restart.
- Turning on `allow_paid` asks separately, or needs `--confirm-paid` in scripts.
- `CONNECTION/MODEL` splits at the first slash, because OpenRouter IDs contain slashes.
- `rproxy alias set` stays as a shortcut for the first two targets. It refuses a route with more than two instead of dropping any.
- `rproxy quota` shows remaining percent, window, reset time and age per connection, with unknown and stale written in words.
- Released OMP, OpenCode and Pi plugins read `aliases --catalog`, which keeps its format. `aliases --json` lists only routes that its version 1 format can express.

## Proof

- Fixtures cover every rule above with loopback servers.
- Nobody can prove live accounts from CI. `rproxy quota verify CONNECTION` does one read-only live check, for all five providers. The README marks a provider as not yet live-checked until its result is recorded.

## Left to the builder

Module layout, internal names, message wording, log format and table layout.

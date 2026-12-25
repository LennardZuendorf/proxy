# Choose where a request goes

[Proxy](../README.md) · [Agents](agents.md) · [Providers](providers.md) · [Upgrade](upgrade.md)

## Aliases

Homebrew v0.3.0 and [earlier main](versions.md#identify-your-build) use aliases for Claude via Meridian and the
built-in ChatGPT login. The four default names are `ultra`, `genius`,
`responsive` and `efficient`. You choose the name in your agent. Proxy
does not inspect the prompt to decide how difficult the task is.

Map an alias to one primary and optionally one fallback. Substitute model
IDs from `rproxy models`. Preview before changing an existing mapping.

```sh
rproxy alias set genius --primary meridian/opus --fallback meridian/sonnet --dry-run
rproxy alias set genius --primary meridian/opus --fallback meridian/sonnet
rproxy aliases
```

Each request starts with the primary. For a capacity or temporary service
error, Proxy can try the fallback once before the reply starts. If a
stream breaks after that, your agent receives the interruption.

Adding ChatGPT changes the alias to Responses. Reload OMP or OpenCode
and start a new conversation. For fallback across providers, the agent
must include the full history. Stored references or encrypted reasoning
can prevent a retry. Claude Code needs Claude via Meridian for both models.

## Named routes

A **route** has a name and a list of **targets**. Each target pairs a
connection with a model ID. For example, `office/sonnet` means model
`sonnet` on the `office` connection.

On Homebrew v0.3.0 and [earlier main](versions.md#identify-your-build), [named routes](providers.md#ollama-cloud-and-opencode-go) are a
separate JSON feature with `preferred` targets and modes `default`,
`intelligent`, `saving` and `pinned`. Those modes do not control aliases.
Use `rproxy route explain cloud-code --json` with the server running for
a named route. Live included-only routing is unavailable on either build.

## Solid base preview

The rest of this guide uses the **[preview build](versions.md#build-from-source)
with version 1 settings**. [Migrate an existing file](upgrade.md) before
editing. See the [two-tier example](versions.md#preview-example) for a Claude and ChatGPT setup.
A fresh version 1 configuration starts with four empty routes. Custom names
need at least one target.

| Tier | Example use | Meridian suggestion if available |
| --- | --- | --- |
| `genius` | Plan a difficult change | Fable |
| `smart` | Implement a feature | Opus |
| `responsive` | Iterate on a failing test | Sonnet |
| `efficient` | Summarize a diff | Haiku |

The suggestions are optional. Assign any supported model to any tier.
Clients only list mapped names. Use `rproxy aliases` to see empty tiers
and `rproxy aliases --catalog` to see what the plugins can load.

### Try two targets

Suppose you have two Claude profiles called `personal` and `work` in
Meridian. Only combine accounts that may receive the same project data.
Use model IDs available on those profiles. Start with an unmapped Smart tier.

```sh
rproxy connection add home meridian --profile personal
rproxy connection add office meridian --profile work
rproxy route set smart --mode intelligent --target home/opus --target office/sonnet
rproxy settings validate
rproxy route show smart
```

With the server running, inspect what would happen without sending a prompt.

```sh
rproxy quota
rproxy route explain smart --protocol messages --tools
rproxy route sessions --json
```

Read the **Next session** line and the reason beside each candidate.
For example, with 12% of the home profile’s five-hour window left, a session
estimated at 10% would leave 2%. That falls below the 5% reserve. If
the office target is healthy, `intelligent` picks it. With both healthy,
the first target wins. A preview uses cached data and does not reserve
allowance or predict the next turn of an already bound session.

### Edit a route

Use `--target` to populate a new or empty route. For existing mappings,
edit the numbered list shown by `route show`. Positions start at 1.
Here the first command previews a reorder. The second adds an alternative
list for saving mode. The third previews using that list.

```sh
rproxy route target move smart 2 1 --dry-run
rproxy route target add smart office/haiku --saving --reserve 20
rproxy route explain smart --mode saving
```

Use `target set` to change only the fields you specify, even on a route
with one target. Add `--saving` to number targets from the saving list.

```sh
rproxy route target set smart 1 --reserve 20 --weight 3 --effort high --dry-run
rproxy route target set smart 1 --saving --reserve 25 --dry-run
```

Use `--reserve none` to inherit the route reserve and `--effort none` to
clear the effort override. Weights range from 1 to 100 and apply in
`spread`. Use `--weight 1` to restore the default.

Dry runs preview the effect on sessions without writing settings. Omit
`--dry-run` to apply the edit without restarting the server. An unbound
`default` session can use the new order on its next request. Changing
effort can require a new session for clients bound to that target.

The `alias set` shortcut edits at most two main targets. The full route
commands handle longer lists.

## Routing modes

For a **new session with an identity**, Proxy excludes incompatible
models and hosted targets missing an API key
or required permissions. The built-in ChatGPT login is checked at send
time. A missing login can return a 401 without fallback.

| Mode | Selection |
| --- | --- |
| `default` | First eligible target in order. A target allowed to use credits keeps its place. |
| `intelligent` | Healthy first, then tight, unknown, then depleted plans allowed to spend. Keep order within each group. |
| `spread` | Weighted turns among healthy and unknown targets. Use tight targets next, then depleted plans allowed to spend. |
| `saving` | First healthy target on the saving list, or the main list if no saving list exists. Refuse when none qualifies. |
| `pinned` | One target, no fallback. |

`rproxy mode` shows where each route gets its mode. The global options
are `default`, `intelligent` and `spread`. Set `saving` and `pinned` per route.
An explicit route mode wins. Review overrides before using `--all`, which
makes routes follow the global mode.

```sh
rproxy mode
rproxy mode intelligent --dry-run
rproxy route set smart --mode saving --dry-run
rproxy route set smart --mode inherit --dry-run
```

Remove `--dry-run` to apply one change. Migrated aliases have an explicit
`default`. Changing the global mode alone can leave those routes untouched.

**Reserves.** Proxy subtracts current reservations and the expected usage
of one session from each applicable window. Defaults are 10 percentage
points for five hours, 5 for a week or month and 1 for a budget. A target
is tight if that leaves less than the reserve, normally 5 points or 15 in
`saving`. A target’s `--reserve` overrides the route reserve. Use
`--weight 3` when adding a target to give it three turns for each turn of
a weight-1 peer in the same `spread` group.

**Saving can spend money.** A paid OpenRouter target can qualify as healthy.
Read the [spending rules](providers.md#spending-controls) before enabling
paid use or mixing subscriptions and metered keys.

## Sessions and fallback

A binding records which target answered a session. Check [which agents
send an identity](agents.md#protocols-and-sessions) before relying on one.

| Situation | What to expect in the preview |
| --- | --- |
| No identity, including `settings test` | Use the main list in order on every request. No rotation or separate saving list, even in `saving`. |
| Unbound `default` | Start at the first target each turn. An edit can affect the next request of an open conversation. |
| Identified session outside `default` | Once a target answers, stay with it. An exhausted target can return a limit error. A temporary outage can leave the session waiting. |
| Change modes | A previous binding can survive a return to `default`. Leaving `default` can keep the last answering target. Start a new session for a fresh choice. |

Before output, an unbound request or first turn can try remaining eligible
targets once each in policy order. Retryable failures include connection
failures, HTTP 429, 500, 502, 503, 504 and 529, and depleted OpenRouter
credits. Invalid credentials and local configuration errors need a fix.
A pinned route never falls back. Proxy never replays a started stream.

History must travel with the request. Stored response references, encrypted
reasoning and unpaired tool results can prevent a move. Messages tool or
thinking history can prevent a provider change. In `default` the last
answering target may still serve that history if the first target cannot
and the previous target remains eligible. Start a fresh session if history
cannot be reused. Automatic moves of bound sessions on exhaustion are planned.

## Troubleshooting

| Result | Next step |
| --- | --- |
| 400, no compatible target | Check the route protocol, model capabilities, tools, images and stored history. Try a new conversation with plain text. |
| 409, session conflict | Retry after a temporary lookup failure. If the route, protocol, account or target changed, start a new session. |
| 429, all targets exhausted | Check `rproxy quota`, reset times and paid permissions. Wait for a reset or choose a different eligible route. |
| 503, no eligible target | Wait for catalog and usage refreshes, then run `rproxy route explain smart` with your route name. A bound session may be waiting for its own target. |
| `profile_required` | Select the serving Meridian account with `rproxy connection set home --profile personal`, substituting your names. |
| `allowance_unverified` or `budget_unverified` | Check the server’s key environment and [verify the connection](providers.md#verify-allowance-and-model-access). A fresh reading may be needed. |
| Unknown command or old server | Check `command -v rproxy` and `rproxy --help`. After active streams finish, stop the old server and start the desired build. |

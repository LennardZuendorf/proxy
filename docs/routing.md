# Choose where a request goes

[Proxy](../README.md) · [Agents](agents.md) · [Providers](providers.md) · [Upgrade](upgrade.md)

## Tiers and routes

A **route** has a name and an ordered list of **targets**. Each target pairs a
connection with a model ID. For example, `office/sonnet` means model
`sonnet` on the `office` connection. You choose the name in your agent. Proxy
does not inspect the prompt to decide how difficult the task is.

A fresh configuration starts with four empty routes. Custom names
need at least one target. See [example settings](versions.md#example-settings)
for a Claude and ChatGPT setup. If your file is in the 0.3.0 format,
[migrate it](upgrade.md) first: every command that edits routes, including
`rproxy alias set` and its `--dry-run`, refuses such a file.

| Tier | Example use | Meridian suggestion if available |
| --- | --- | --- |
| `genius` | Plan a difficult change | Fable |
| `smart` | Implement a feature | Opus |
| `responsive` | Iterate on a failing test | Sonnet |
| `efficient` | Summarize a diff | Haiku |

The suggestions are optional. Assign any supported model to any tier.
Clients only list mapped names. Use `rproxy aliases` to see empty tiers
and `rproxy aliases --catalog` to see what the plugins can load.

### Set a primary and fallback

`rproxy alias set` is a shortcut for the first two targets of a route.
Substitute model IDs from `rproxy models`, and preview with `--dry-run`
before changing an existing mapping.

```sh
rproxy alias set genius --primary meridian/opus --fallback meridian/sonnet --dry-run
rproxy alias set genius --primary meridian/opus --fallback meridian/sonnet
rproxy aliases
```

Adding a ChatGPT target changes the route to Responses. Reload OMP or OpenCode
and start a new conversation. Claude Code needs a route whose targets all
speak Messages.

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

The full route commands handle lists longer than the two targets that
`alias set` edits.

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

Remove `--dry-run` to apply one change. Migrated tiers have an explicit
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

## Intelligent presets

Run `rproxy policy setup --dry-run` to preview a profile and its tier routes.
Version 2 settings support the following presets on Intelligent routes:

| Preset | Selection for a new identified session |
| --- | --- |
| Balanced | Prefer healthy allowance, then tight or unknown allowance. Keep target order within each class. |
| Pace allowance | Skip a target when the next session would cross a protected reserve. |
| Exhaust in order | Use the first eligible target. Try another after the provider confirms exhaustion. |

A preset supplies selection defaults for a profile. Individual routes can
choose a different preset or override its selection and first-turn retry
rules. Confirmed exhaustion, temporary rate limits, and retryable outages are
separate retry triggers. Paid permissions, account checks, and existing session
bindings still apply.

Set allowance rules by model provider or connection. Profile overrides apply
after global rules, and route overrides apply after profile rules. Within
each of those scopes, a connection override wins over its provider override.
A reserve can be fixed or change with time until reset. With 2½ days left
and 10 percentage points reserved per day, the weekly reserve is 25%.
The router compares that amount with the projected balance after existing
reservations and the expected usage of the new session.

```sh
rproxy route explain smart --protocol responses --tools
rproxy route explain smart --protocol responses --tools --json
```

For a configured policy, explain reads the running daemon's cached usage.
It shows each effective rule's origin, the quota and reservations used in
the decision, and the next target for a new identified session. It neither
uses provider allowance nor changes the selected target of a bound session.

See the [version 2 settings schema](settings-v2.schema.json) for the JSON
controls and [provider setup](providers.md) for Meridian account pins.

## Sessions and fallback

A binding records which target answered a session. Check [which agents
send an identity](agents.md#protocols-and-sessions) before relying on one.

| Situation | What to expect |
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
cannot be reused. A bound session does not move when its target is exhausted.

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

---
type: hub
updated: 2026-12-23
---

# Plan

Milestones run in this order unless "Starts when" allows overlap. Tasks and their status live in the GitHub issues under the milestone of the same name.

## Milestones

| # | Milestone | Serves | Done when | Starts when |
|---:|---|---|---|---|
| 1 | One routing model | R1, R7 | The four tiers use the policy engine, 0.3.0 settings migrate without changing what each saved target serves, and all routing is editable from the CLI | now |
| 2 | Always-on server | R5 | After a reboot the first use of each supported client succeeds with no manual start, and a killed daemon recovers | now |
| 3 | Live quota | R2, R8 | `route explain` shows recorded live Claude and ChatGPT allowance, and a new session avoids a nearly exhausted provider | 1 done |
| 4 | Session-aware routing | R3 | Sessions in every supported client stay bound across turns and restarts, and move only on exhaustion with portable history | 3 done |
| 5 | Claude Code on any provider | R4 | Claude Code completes a multi-turn tool loop on a ChatGPT model through a tier | 1 done |
| 6 | Project routing | R6 | One tier resolves differently in two local projects, and explain names the scope that decided | 4 done |
| 7 | Menu bar controls | R7, R8 | Tiers, modes, reserves and project overrides are editable in the released app | 2 and 6 done |

## Spec versus code

| Decision | Code at 0.3.0 | Closed by |
|---|---|---|
| [Tier names](decisions/tier-names.md) | Ships Ultra, Genius, Responsive, Efficient | 1 |
| [One routing engine](decisions/one-routing-engine.md) | Aliases and named routes are separate paths | 1 |
| [Self-starting server](decisions/self-starting-server.md) | Manual start only, no `status --json` | 2 |
| [Meridian gateway](decisions/meridian-subscription-gateway.md) | Subscription quota is fixture-only and ChatGPT uses its own login | 3 |
| [Session switching](decisions/session-switching.md) | Mixed routes reject reasoning history, and Claude Code sessions are not bound | 4 |
| [Any provider](decisions/claude-code-any-provider.md) | Messages is limited to single-provider routes without ChatGPT | 5 |
| [Project settings](decisions/project-settings.md) | None | 6 |

## Current focus

Milestones 1 and 2. Each starts with a feature design under `docs/superpowers/specs/`. The tier migration is the first gate because it changes what a saved `genius` means.

See [product](product.md) for requirements and [tech](tech.md) for principles.

---
type: hub
updated: 2026-12-27
---

# Plan

Four milestones, in order. Tasks and their status live in the GitHub issues under the milestone of the same name.

## Milestones

| # | Milestone | Serves | Done when | Starts when |
|---:|---|---|---|---|
| 1 | Solid base | R1, R2, R5, R7 | The four tiers use one policy engine with migrated 0.3.0 settings and preserved reasoning history. Quota-aware modes use live allowance for new sessions. The CLI edits routing, and the server starts on first use and recovers from a crash | now |
| 2 | Smart routing | R3, R8 | All modes bind identified sessions. Bound sessions can switch on exhaustion when their history is portable, and users can see the reason and allowance | 1 done |
| 3 | Every client, every project | R4, R6 | Claude Code completes a multi-turn tool loop on a ChatGPT model, and one tier resolves differently in two local projects | bridge: 1 done; projects: 2 done |
| 4 | Menu bar app | R7, R8 | Global and project routing is editable in a released app | 3 done |

## Spec versus code

| Decision | Code at 0.3.0 | Closed by |
|---|---|---|
| [Tier names](decisions/tier-names.md) | Ships Ultra, Genius, Responsive, Efficient | 1 |
| [One routing engine](decisions/one-routing-engine.md) | Aliases and named routes are separate paths | 1 |
| [Self-starting server](decisions/self-starting-server.md) | Self-starts and is supervised; provider keys still come from the caller's environment ([#40](https://github.com/LennardZuendorf/proxy/issues/40); removal is [#82](https://github.com/LennardZuendorf/proxy/issues/82)) | 1 |
| [Meridian gateway](decisions/meridian-subscription-gateway.md) | Subscription quota is fixture-only and ChatGPT uses its own login | Live quota in 1. Login retirement follows live acceptance |
| [Session switching](decisions/session-switching.md): requests | Routes with any ChatGPT target, or with mixed providers, reject reasoning history up front. Named routes do not fall back on a first-request outage, while aliases can fall back on any request | 1 |
| [Session switching](decisions/session-switching.md): sessions | Sessions in `default` mode are not bound, a bound session never moves on exhaustion, a failed first turn keeps its provisional target, and Claude Code sessions are not bound | First-turn recovery and implicit binding in quota-aware modes in 1. Binding in every mode and exhaustion moves in 2 |
| [Any provider](decisions/claude-code-any-provider.md) | Messages is limited to single-provider routes without ChatGPT | 3 |
| [Project settings](decisions/project-settings.md) | None | 3 |

## Current focus

Milestone 1. The routing engine and the self-starting server are independent and can run in parallel. Each issue starts with a feature design under `docs/superpowers/specs/`. The tier migration needs the most care because it changes what a saved `genius` means.

See [product](product.md) for requirements and [tech](tech.md) for principles.

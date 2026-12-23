---
type: hub
updated: 2026-12-23
---

# Plan

Four milestones, in order. Tasks and their status live in the GitHub issues under the milestone of the same name.

## Milestones

| # | Milestone | Serves | Done when | Starts when |
|---:|---|---|---|---|
| 1 | Solid base | R1, R5, R7 | The four tiers run on one policy engine with 0.3.0 settings migrated and reasoning history still working, all routing is editable from the CLI, and the server starts itself on first use and recovers from a crash | now |
| 2 | Smart routing | R2, R3, R8 | New sessions avoid a nearly exhausted Claude or ChatGPT account using live usage, and running sessions stay put until exhaustion | 1 done |
| 3 | Every client, every project | R4, R6 | Claude Code completes a multi-turn tool loop on a ChatGPT model, and one tier resolves differently in two local projects | bridge: 1 done; projects: 2 done |
| 4 | Menu bar app | R7, R8 | Global and project routing is editable in a released app | 3 done |

## Spec versus code

| Decision | Code at 0.3.0 | Closed by |
|---|---|---|
| [Tier names](decisions/tier-names.md) | Ships Ultra, Genius, Responsive, Efficient | 1 |
| [One routing engine](decisions/one-routing-engine.md) | Aliases and named routes are separate paths | 1 |
| [Self-starting server](decisions/self-starting-server.md) | Manual start only, no `status --json` | 1 |
| [Meridian gateway](decisions/meridian-subscription-gateway.md) | Subscription quota is fixture-only and ChatGPT uses its own login | 2 |
| [Session switching](decisions/session-switching.md): requests | Routes with any ChatGPT target, or with mixed providers, reject reasoning history up front. Named routes do not fall back on a first-request outage, while aliases can fall back on any request | 1 |
| [Session switching](decisions/session-switching.md): sessions | Sessions in `default` mode are not bound, a bound session never moves on exhaustion, a failed first turn keeps its provisional target, and Claude Code sessions are not bound | 2 |
| [Any provider](decisions/claude-code-any-provider.md) | Messages is limited to single-provider routes without ChatGPT | 3 |
| [Project settings](decisions/project-settings.md) | None | 3 |

## Current focus

Milestone 1. The routing engine and the self-starting server are independent and can run in parallel. Each issue starts with a feature design under `docs/superpowers/specs/`. The tier migration needs the most care because it changes what a saved `genius` means.

See [product](product.md) for requirements and [tech](tech.md) for principles.

---
type: hub
updated: 2026-12-28
---

# Plan

Keep [one routing core with its API and two controls](tech/architecture.md). Deliver refactoring within the four milestones below. The [technical plan](tech/refactoring.md) lists the code changes, behaviour to preserve and checks for each.

## Milestones

| # | Milestone | Serves | Done when | Starts when |
|---:|---|---|---|---|
| 1 | Solid base | R1, R2, R5, R7 | The four tiers use one policy engine with migrated 0.3.0 settings and preserved reasoning history. Quota-aware modes use live allowance for new sessions. The CLI edits routing, and the server starts on first use and recovers from a crash | now |
| 2 | Smart routing | R3, R8 | All modes bind identified sessions. Bound sessions can switch on exhaustion when their history is portable, and users can see the reason and allowance | 1 done |
| 3 | Every client, every project | R4, R6 | Claude Code completes a multi-turn tool loop on a ChatGPT model, and one tier resolves differently in two local projects | 2 done, then bridge before projects |
| 4 | Menu bar app | R7, R8 | Global and project routing is editable in a released app | 3 done |

## Current focus · Solid base

The unified router, CLI edits, supervised server and passive status JSON already exist. Verify the following on the release candidate.

- [Routing and migration #37](https://github.com/LennardZuendorf/proxy/issues/37) and [CLI edits #39](https://github.com/LennardZuendorf/proxy/issues/39) cover the [tier migration](decisions/tier-names.md), paid consent, fallback, reasoning history and offline edits. Move the existing spending check into route policy alongside this work. Keep behaviour unchanged. This cleanup can wait if the candidate is already frozen.
- In parallel, [service #40](https://github.com/LennardZuendorf/proxy/issues/40) and [status #42](https://github.com/LennardZuendorf/proxy/issues/42) cover reliable startup with credentials, crash recovery and passive status through the existing controls. Provider keys still depend on the starting environment. [Client removal #82](https://github.com/LennardZuendorf/proxy/issues/82) stays separate.

## Where later changes belong

| Work | Refactoring within the feature | New behaviour to prove |
|---|---|---|
| 2 · [Accounts #46](https://github.com/LennardZuendorf/proxy/issues/46) | Keep interpretation of account usage with the provider runtime. | Live quota and inference use the same pinned profile. Retire the built-in login only after verification. |
| 2 · [Sessions #51](https://github.com/LennardZuendorf/proxy/issues/51) | Keep the decision to stay or move with session state. | Bind all identified modes. Only confirmed exhaustion permits a move with portable history and spending permission. |
| 3 · [Claude Code #54](https://github.com/LennardZuendorf/proxy/issues/54) | Reuse the same selection and session rules inside the API. | Translate between Messages and Responses across a live multi-turn tool loop. |
| 3 · [Projects #57](https://github.com/LennardZuendorf/proxy/issues/57) | Share settings resolution, validation and scoped consent across global and project CLI edits. | Inference and explanations agree for each root. Reset restores inheritance. |
| 4 · [Editor #61](https://github.com/LennardZuendorf/proxy/issues/61) | Share preview and apply with the CLI. Keep prompts and drafts local to each surface. | Reorder one global route first. Then verify full global and project edits, stale conflicts and paid consent in the released app. |

**Delivery order.** Follow the linked issues. Verify account identity before switching sessions. Schedule the bridge before projects and the editor after both. That order reflects product priorities. A global reorder needs the CLI edit rules. Only project editing needs project inheritance.

**Scope.** Keep the current menu bar status and service controls. Add the versioned editing commands when the app consumes them. No separate architecture milestone, command framework or management service.

Each issue starts with a feature design under `docs/superpowers/specs/`. Use [the repository checks](../verification.md) for each change. Record live provider and packaged app checks separately from fixture results.

See [product](product.md) for requirements and [tech](tech.md) for principles.

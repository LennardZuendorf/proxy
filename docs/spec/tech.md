---
type: hub
updated: 2026-12-28
---

# Tech

One routing core serves LLM calls through its local Messages and Responses API. The CLI and macOS menu bar app are its two controls. Coding clients consume the API.

- [Architecture](tech/architecture.md) shows where routing rules live and how requests reach them.
- [CLI and menu bar](tech/surfaces.md) covers status, service controls and a planned project edit.
- The [roadmap](plan.md) sets delivery order. The [refactoring plan](tech/refactoring.md) lists the code changes and checks for each milestone.

## Principles

1. One routing engine. Every model name resolves through the same policy.
2. Quota and inference must refer to the same account, or the quota counts as unknown.
3. The daemon owns live routing decisions. Surfaces present its reasons and own their interaction state.
4. Inference reads cached quota and catalogs. It never waits for a refresh.
5. Settings writes are validated, atomic and versioned, with a tested migration.
6. Keep the API with the router. Write policy as Rust functions that can be tested without an HTTP request, terminal or UI.
7. Extract a rule when callers need to share it or the next feature needs to change it. Keep behaviour changes separate from code moves.
8. Fixtures prove the contract. A provider counts as supported only after a recorded live check.

## Decisions

- [One routing engine](decisions/one-routing-engine.md)
- [Meridian as subscription gateway](decisions/meridian-subscription-gateway.md)
- [Session switching](decisions/session-switching.md)
- [Self-starting server](decisions/self-starting-server.md)
- [Claude Code on any provider](decisions/claude-code-any-provider.md)
- [Project settings](decisions/project-settings.md)
- [Tier names](decisions/tier-names.md)

## Current shape

- [Provider routing](tech/provider-routing.md): runtime catalogs, quota diagnostics and session bindings.
- [Model aliases and client integration](areas/model-aliases.md): settings, model pins, provider lifecycle and transports.
- [Release](areas/release.md): CLI archives, macOS app images and release checks.
- [CI](tech/ci.md): checks, change rules and where tests go.

The gaps between these decisions and the code are listed in the [plan](plan.md).

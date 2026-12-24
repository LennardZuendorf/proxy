---
type: hub
updated: 2026-12-24
---

# Tech

One Rust daemon on loopback serves Anthropic Messages and OpenAI Responses. It resolves a tier to a target, binds the session, and forwards the request. CLI, client plugins and the menu bar app are thin callers of the same binary. A per-instance Unix socket controls the process on macOS and Linux.

## Principles

1. One routing engine. Every model name resolves through the same policy.
2. Quota and inference must refer to the same account, or the quota counts as unknown.
3. The daemon owns decisions. Callers never recompute a route or a reason.
4. Inference reads cached quota and catalogs. It never waits for a refresh.
5. Settings writes are validated, atomic and versioned, with a tested migration.
6. Fixtures prove the contract. A provider counts as supported only after a recorded live check.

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
- [Release](areas/release.md): three artifacts and one human gate.
- [CI](tech/ci.md): checks, change rules and where tests go.

The gaps between these decisions and the code are listed in the [plan](plan.md).

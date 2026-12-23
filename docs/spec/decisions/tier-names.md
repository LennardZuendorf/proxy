---
type: decision
updated: 2026-12-23
---

# Tier names

**Decision:** the default tiers, strongest first, are `genius`, `smart`, `responsive` and `efficient`. They replace `ultra`, `genius`, `responsive` and `efficient`.

**Migration:** a saved `ultra` becomes `genius` and a saved `genius` becomes `smart`, in one step, with targets, fallbacks and matching named routes intact. The user sees the change before it is saved. If a user already has a custom `smart`, or named routes conflict, the migration stops and asks. It runs once, recorded by the settings version. `ultra` stays as a hidden alias of `genius` for one minor release.

**Why:** the names say what the user wants, and `genius` reads as the top tier.

**Consequence:** a client pinned to `genius` moves up one tier, so installers and the changelog say so.

See [product](../product.md) and [one routing engine](one-routing-engine.md).

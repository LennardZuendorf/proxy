---
type: decision
updated: 2026-12-23
---

# Tier names

**Decision:** the default tiers, strongest first, are `genius`, `smart`, `responsive` and `efficient`. They replace `ultra`, `genius`, `responsive` and `efficient`.

**Migration:** a saved `ultra` becomes `genius` and a saved `genius` becomes `smart`, in one step, with targets, fallbacks and matching named routes intact. The user sees the change before it is saved. If a user already has a custom `smart`, or named routes conflict, the migration stops and asks. It runs once, recorded by the settings version.

If `ultra` was never mapped, the new `genius` also keeps the old `genius` target, so a client pinned to `genius` still works.

The CLI or menu bar app asks for confirmation. A server started in the background never migrates by itself. It serves the old settings unchanged and reports the pending migration until the user confirms. `ultra` stays as a hidden alias of `genius` for one minor release.

**Why:** the names say what the user wants, and `genius` reads as the top tier.

**Consequence:** after migration a client pinned to `genius` gets the former `ultra` model where one was mapped, so installers and the changelog say so.

See [product](../product.md) and [one routing engine](one-routing-engine.md).

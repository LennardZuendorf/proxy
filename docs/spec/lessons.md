---
updated: 2026-12-25
---

# Lessons

Rules learned from failures. Add one entry per lesson.

<!-- Format, one block per lesson: `### Title`, then `**Pattern:** what happened`, `**Rule:** what to do`, `**Tags:** one, two`, `**Date:** YYYY-MM-DD`. Add `**Pinned-by:** reason` to pin one. -->

### OpenCode merges static and runtime provider configuration

**Pattern:** A stale rproxy model in a sibling OpenCode config remained visible after runtime plugin registration.
**Rule:** When migrating an OpenCode provider to a plugin, check the merged file and inline configuration layers for overlapping entries before writing the registration.
**Tags:** opencode, clients, install
**Date:** 2026-12-11

### A bad catalog row can hide unrelated models

**Pattern:** A malformed or repeated model ID made a hosted provider catalog unavailable even when other rows were valid.
**Rule:** Validate the catalog container, skip invalid rows, and omit ambiguous IDs while retaining unrelated models.
**Tags:** routing, catalogs, hosted providers
**Date:** 2026-12-16

### A lookup error is different from a missing binding

**Pattern:** A transient lookup failure could send a continued smart session through default routing. OpenCode also retried the gateway conflict when a binding was missing.
**Rule:** Keep continuation intent while lookup is unavailable, let the daemon verify the binding, and treat its conflict as terminal. Check recovery in the same client session.
**Tags:** routing, sessions, opencode, omp
**Date:** 2026-12-16

### A missing control socket can be temporary

**Pattern:** A service can hold its owner lock before its control socket accepts connections. A poll during that gap could offer Start while the service was already starting.
**Rule:** Check for an active owner without waiting or starting the service. When the evidence is inconclusive, show status as unavailable and disable controls.
**Tags:** status, lifecycle, menu bar
**Date:** 2026-12-25
